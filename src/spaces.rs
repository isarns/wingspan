//! The `spaces` contract: each screen's own ordered list of spaces, shown and hidden with the shell's cloak.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICE_ACTIVE, DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors,
    GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW,
    MonitorFromPoint, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, IsWindowEnabled, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    EDD_GET_DEVICE_INTERFACE_NAME, EnumWindows, FindWindowW, GA_ROOT, GA_ROOTOWNER, GW_HWNDNEXT,
    GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetCursorPos, GetForegroundWindow,
    GetLastActivePopup, GetShellWindow, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, SW_RESTORE,
    SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindowAsync,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_THICKFRAME,
};
use windows::core::{GUID, HSTRING, PCWSTR, w};

pub use crate::layout::{
    Arrival, Entry, How, Hwnd, Kind, Screen, ScreenId, Space, SpaceId, SpacesError, SpacesEvent,
};

use crate::anim;
use crate::cloak::{Failed, Shell, is_shell_cloaked};
use crate::decide::{
    Bounds, FocusStep, Fold, LateCloaks, STORE_FRAME_CLASS, after_moved_off, ask_steps,
    at_maximized_rect, at_old_size, away_after, carried, covers, doubt_since, fold_step,
    frame_to_window, is_console, may_request_focus, minimized_by_change, no_answer, shell_gone,
    view_late, within_a_pixel,
};
use crate::desktops;
use crate::explorer;
use crate::expose;
use crate::fill;
use crate::hooks::Registry;
use crate::keys;
use crate::layout::{
    Aim, By, Causes, Change, FocusRule, Gone, Hidden, KeyDo, Layout, Member, OnScreen, Place, Step,
    Strip, Traits, aim, armed, can_step, classify, disconnected, front_of, holds_focus,
    journal_entries, journal_text, key_do, migrate as fold, parse_journal, place, renamed,
    slide_step,
};
use crate::log;
use crate::triggers::{Chord, word};

static REGISTRY: Mutex<Registry> = Mutex::new(Registry::new());

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// A copy of the registry, so the lock is free while its pointers are called.
fn copy() -> Registry {
    registry().clone()
}

/// Debounce of `WM_DISPLAYCHANGE` (timer ids: orchestration/ids.md, M8's range).
pub(crate) const DISPLAY_TIMER: usize = 30;
/// Hides the shell refused because a new window's view came late, tried again.
pub(crate) const RETRY_TIMER: usize = 31;
/// Uncloaks wingspan made, forgotten when their event never came.
pub(crate) const EXPECTED_TIMER: usize = 32;
/// The show-all after Explorer restarted, tried again till the new shell answers.
pub(crate) const SHELL_TIMER: usize = 33;
/// A look at the Windows desktop shortly after a cloak wingspan did not make (a desktop switch cloaks many).
pub(crate) const DESKTOP_TIMER: usize = 35;
/// A look at the full screens wingspan asked back from minimized ([`wake`]).
pub(crate) const WAKE_TIMER: usize = 39;
/// A window the shell shows with its owner is hidden again, at most this often in this time; then it is followed.
const FAMILY_FOR: Duration = Duration::from_secs(5);
const FAMILY_TRIES: u32 = 5;

const DISPLAY_DEBOUNCE: Duration = Duration::from_millis(500);
/// Measured on the VM: a new window's view comes up to ~350 ms late (m8-gates G1).
const RETRY_EVERY: Duration = Duration::from_millis(250);
const RETRY_FOR: Duration = Duration::from_secs(1);
const EXPECTED_FOR: Duration = Duration::from_secs(1);
/// Explorer's late answer came 10 to 60 ms after the hide (measured), later on a busy PC.
const LATE_SHOW: Duration = Duration::from_secs(1);
/// m8-gates G6: a fresh Explorer's cloak answers 2 to 3 s after it is back; tried each second for 30 s, then every 30 s.
pub(crate) const SHELL_RETRY_EVERY: Duration = Duration::from_secs(1);
pub(crate) const SHELL_RETRY_FOR: Duration = Duration::from_secs(30);
const SHELL_RETRY_LATER: Duration = Duration::from_secs(30);
const DESKTOP_DEBOUNCE: Duration = Duration::from_millis(100);
/// How long the start waits for the covers of folded-in full screens to land.
const COVER_LANDS: Duration = Duration::from_secs(1);
/// A maximize wingspan made ([`maximized_by_wingspan`]) is no maximize by hand for this long.
const MAXIMIZED_FOR: Duration = Duration::from_secs(2);
/// How long show-all and the replay wait for the maximizes they posted.
const MAXIMIZE_LANDS: Duration = Duration::from_millis(300);
/// How long a full screen has to come back from minimized before its space is left again.
const WAKES: Duration = Duration::from_secs(1);
/// The pause between two focus requests.
const FOCUS_GAP: Duration = Duration::from_millis(20);

/// A window on a full-screen space of its own.
#[derive(Debug, Clone, Copy)]
struct Full {
    hwnd: Hwnd,
    /// Its old place (`rcNormalPosition`, workspace coordinates); `None`: it made itself full screen, so wingspan never places it.
    back: Option<Bounds>,
    entered: Instant,
    /// When the enter was done, or its cover placed again: what may still land counts from here.
    done: Instant,
    /// Its frame was seen covering its monitor and wingspan stopped placing it.
    settled: bool,
    /// Seen covering while its enter's animation still ran: nothing settles till that is over.
    landed: bool,
    /// Placed once more after its app undid the cover ([`placed_again`]).
    again: bool,
    /// The one correcting move after the cover was made.
    corrected: bool,
    /// Its screen changed while it was minimized ([`awake`]).
    unfit: bool,
}

/// A window as last seen on the screen it is listed on ([`note_stood`]).
#[derive(Debug, Clone, Copy, Default)]
struct Stood {
    /// Its visible frame, neither minimized, maximized nor full screen.
    frame: Option<Bounds>,
    /// Since when it is minimized.
    minimized: Option<Instant>,
}

/// A screen that went, kept till it is back ([`bring_back`]).
struct Went {
    /// [`devices`]' name for it.
    device: String,
    /// The screen it is back as.
    back: Option<ScreenId>,
    gone: Gone,
    work: Bounds,
    /// Where its windows stood on it.
    stood: Vec<(Hwnd, Bounds)>,
    /// Full screen by themselves ([`enter_own`]): wingspan never covers a screen with them.
    own: Vec<Hwnd>,
}

struct State {
    window: HWND,
    layout: Layout,
    shell: Option<Shell>,
    /// Left to right.
    screens: Vec<Screen>,
    /// [`places`] of `screens`.
    places: Vec<(ScreenId, Bounds, u32)>,
    /// [`devices`] of `screens`.
    devices: Vec<(ScreenId, String)>,
    /// Screens that went and are not back.
    went: Vec<Went>,
    stood: HashMap<Hwnd, Stood>,
    /// When the change of the screens still to be read was first told.
    changing: Option<Instant>,
    /// The screens changed since they were last read, even if they are now as they were.
    refit: bool,
    primary: ScreenId,
    full: Vec<Full>,
    /// Hidden by wingspan and not shown since: the only windows it ever uncloaks.
    cloaked: Vec<Hwnd>,
    /// Hides refused for a late view, with when the first was refused.
    retry: Vec<(Hwnd, Instant)>,
    /// Hides and shows Explorer did not answer, and since when: in `cloaked` too, as it may still make either.
    doubtful: Vec<(Hwnd, Instant)>,
    /// Windows an old cloak may still hide: in the journal till they are known to stay shown.
    late: LateCloaks,
    /// Hides given up on: they stay shown on their hidden space till it is shown.
    given_up: Vec<Hwnd>,
    /// What the last change hid, and when.
    just_hidden: (Vec<Hwnd>, Option<Instant>),
    /// Uncloaks wingspan is making.
    expected: Vec<(Hwnd, Instant)>,
    /// Full screens asked back from minimized and not seen back yet ([`wake`]).
    waking: Vec<Hwnd>,
    /// The windows on a space as they were last in front, the latest first ([`top_window`]).
    used: Vec<Hwnd>,
    /// Owned windows and their root owners: they go where the owner goes.
    owners: Vec<(Hwnd, Hwnd)>,
    /// Windows the shell showed with their owner: since when, and how often they were hidden again ([`State::shown_with_owner`]).
    family: Vec<(Hwnd, Instant, u32)>,
    /// Put back at a leave, with its old place and when: looked at once more ([`put_back_again`]).
    left: Vec<(Hwnd, Bounds, Instant)>,
    /// When wingspan maximized each window back ([`maximized_by_wingspan`]).
    maximized: Vec<(Hwnd, Instant)>,
    hides: u32,
    /// The counts the journal had when last logged.
    journaled: (usize, usize),
    /// `WINGSPAN_TEST_DIE_AFTER_CLOAK`: abort right after this many hides (the crash tests).
    die_after: Option<u32>,
    /// Hides tried, and `WINGSPAN_TEST_NO_ANSWER`: the one of them that is not made, as if Explorer hung.
    asked: u32,
    no_answer_at: Option<u32>,
    timers: Vec<usize>,
    /// The taskbar (`Shell_TrayWnd`) and its process when last looked at: a new one is a new Explorer.
    taskbar: Option<(Hwnd, u32)>,
    /// Since when the show-all after a shell restart is tried again.
    restart: Option<Instant>,
    /// Since when an uncloak has been refused.
    refused: Option<Instant>,
    /// Its 30 s are over: tried every 30 s, and maximizes enter again.
    gave_up: bool,
    /// wingspan's Windows desktop (ruling 8); `None` if winvd did not answer at the start (no away check).
    desktop: Option<GUID>,
    /// The user is on another Windows desktop.
    away: bool,
}

/// The chords spaces arms (P17).
const SPACES_CHORDS: &[Chord] = &[
    Chord::SpaceLeft,
    Chord::SpaceRight,
    Chord::LeaveFullScreen,
    Chord::KeepFullScreen,
];

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    /// [`hold_focus`]: no change moves the foreground.
    static HELD: Cell<bool> = const { Cell::new(false) };
}

/// `f` on the state while ready; never call a hook, a listener or `apply` inside.
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with_borrow_mut(|s| s.as_mut().map(f))
}

fn raw(hwnd: HWND) -> Hwnd {
    hwnd.0 as Hwnd
}

fn handle(h: Hwnd) -> HWND {
    HWND(h as *mut _)
}

fn is_minimized(h: Hwnd) -> bool {
    // SAFETY: plain query; a stale handle just answers no.
    unsafe { IsIconic(handle(h)) }.as_bool()
}

/// How a log line names a window.
fn id(h: Hwnd) -> String {
    format!("hwnd={:#x}", h as usize)
}

/// Connects to the shell and reads the screens; `Err` keeps wingspan idle (ruling 17).
pub(crate) fn start(window: HWND) -> Result<(), String> {
    let shell = Shell::connect()?;
    let (screens, primary) = enumerate();
    let ids: Vec<ScreenId> = screens.iter().map(|x| x.id.clone()).collect();
    let primary = primary
        .or_else(|| ids.first().cloned())
        .ok_or("no screen")?;
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
    let die_after = number("WINGSPAN_TEST_DIE_AFTER_CLOAK");
    let no_answer_at = number("WINGSPAN_TEST_NO_ANSWER");
    STATE.set(Some(State {
        window,
        layout: Layout::new(&ids),
        shell: Some(shell),
        places: places(&screens),
        devices: devices(&screens),
        went: Vec::new(),
        stood: HashMap::new(),
        changing: None,
        refit: false,
        screens,
        primary,
        full: Vec::new(),
        cloaked: Vec::new(),
        retry: Vec::new(),
        doubtful: Vec::new(),
        late: LateCloaks::default(),
        given_up: Vec::new(),
        left: Vec::new(),
        just_hidden: (Vec::new(), None),
        expected: Vec::new(),
        waking: Vec::new(),
        used: Vec::new(),
        owners: Vec::new(),
        family: Vec::new(),
        maximized: Vec::new(),
        hides: 0,
        journaled: (0, 0),
        die_after,
        asked: 0,
        no_answer_at,
        timers: Vec::new(),
        taskbar: taskbar(),
        restart: None,
        refused: None,
        gave_up: false,
        desktop: None,
        away: false,
    }));
    Ok(())
}

/// Forgets everything without touching a window (after `show_all`, or at the session's end).
pub(crate) fn stop() {
    keys::arm(SPACES_CHORDS, false);
    if let Some((window, timers)) = with(|s| (s.window, std::mem::take(&mut s.timers))) {
        for timer in timers {
            // SAFETY: a timer this thread set on its own window.
            let _ = unsafe { KillTimer(window, timer) };
        }
    }
    // Never released: that asks Explorer too, and waits for it with no time limit.
    std::mem::forget(with(|s| s.shell.take()));
    STATE.set(None);
}

fn ready() -> Result<(), SpacesError> {
    with(|_| ()).ok_or(SpacesError::NotReady)
}

/// Left to right (by `monitor.left`, then `top`).
pub fn screens() -> Vec<Screen> {
    with(|s| s.screens.clone()).unwrap_or_default()
}

/// Left to right; the first is always `Kind::Normal`.
pub fn list(screen: &ScreenId) -> Vec<Space> {
    with(|s| s.layout.strip(screen).map(|x| x.spaces.clone()))
        .flatten()
        .unwrap_or_default()
}

/// The space the screen shows.
pub fn shown(screen: &ScreenId) -> Option<SpaceId> {
    with(|s| s.layout.strip(screen).map(|x| x.shown)).flatten()
}

/// The window of the full-screen space the screen shows, if it shows one.
pub fn fullscreen_shown(screen: &ScreenId) -> Option<Hwnd> {
    with(|s| {
        let strip = s.layout.strip(screen)?;
        match strip.spaces.iter().find(|x| x.id == strip.shown)?.kind {
            Kind::FullScreen(h) => Some(h),
            Kind::Normal => None,
        }
    })
    .flatten()
}

/// The screen and space a window is on.
pub fn space_of(hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
    with(|s| s.layout.space_of(hwnd)).flatten()
}

/// The screen containing the point, else the nearest.
pub fn screen_at(x: i32, y: i32) -> Option<ScreenId> {
    // SAFETY: plain query.
    known(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) })
}

/// On another Windows desktop: nothing switches.
pub fn is_away() -> bool {
    with(|s| s.away).unwrap_or(false)
}

/// While on, no change moves the foreground (M10's overview, S17); show-all and quit turn it off.
pub fn hold_focus(on: bool) {
    if HELD.replace(on) != on {
        log!("focus: {}", if on { "held" } else { "released" });
    }
}

/// Focuses the top window of the space the screen shows, unless the foreground is on it already.
pub fn focus_shown(screen: &ScreenId) {
    let Some(space) = shown(screen) else {
        return;
    };
    // SAFETY: plain query.
    let foreground = unsafe { GetForegroundWindow() };
    if space_of(raw(foreground)) != Some((screen.clone(), space)) {
        let _ = focus(top_window(screen, space), Instant::now());
        // Still minimized, its full screen was asked back without the focus it has now.
        wake(screen);
    }
}

/// Shows a space on its screen; `How::Instant` moves the foreground only if its window would be hidden, `How::Slide` focuses the space's top window.
pub fn show(screen: &ScreenId, space: SpaceId, how: How) -> Result<(), SpacesError> {
    if is_away() {
        return Err(SpacesError::Away);
    }
    let (before, change) = change(|l| l.show(screen, space))?;
    let rule = match how {
        How::Slide => FocusRule::Top,
        How::Instant => FocusRule::Keep,
    };
    apply(before, change, rule, how)?;
    wake(screen);
    Ok(())
}

/// The screen was asked to its space: a full screen minimized there comes back, active only if it is in front: not over a window picked there, nor under Mission Control.
fn wake(screen: &ScreenId) {
    let Some(h) = fullscreen_shown(screen).filter(|&h| is_minimized(h)) else {
        return;
    };
    with(|s| {
        s.waking.push(h);
        s.set_timer(WAKE_TIMER, WAKES);
    });
    // SAFETY: plain query.
    let how = if raw(unsafe { GetForegroundWindow() }) == h {
        SW_RESTORE
    } else {
        SW_SHOWNOACTIVATE
    };
    // Either way to its normal place, which is the whole screen ([`fill::cover_monitor`]).
    // SAFETY: plain call, posted to the window's own thread.
    let _ = unsafe { ShowWindowAsync(handle(h), how) };
}

/// To a normal space; across screens the window is moved by the work areas' offset, kept inside and cut to the new one if larger.
pub fn move_window(hwnd: Hwnd, screen: &ScreenId, space: SpaceId) -> Result<(), SpacesError> {
    move_to(hwnd, screen, space).map(|_| ())
}

fn move_to(hwnd: Hwnd, screen: &ScreenId, space: SpaceId) -> Result<Applied, SpacesError> {
    let from = space_of(hwnd).ok_or(SpacesError::NoWindow)?.0;
    let (before, change) = change(|l| l.move_window(hwnd, screen, space))?;
    if &from != screen {
        move_across(handle(hwnd), &from, screen);
    }
    apply(before, change, FocusRule::Keep, How::Instant)
}

/// A normal space at the end of the screen's list; not shown.
pub fn new_space(screen: &ScreenId) -> Result<SpaceId, SpacesError> {
    let mut made = None;
    let (before, change) = change(|l| {
        made = Some(l.new_space(screen)?);
        Ok(listed(screen))
    })?;
    apply(before, change, FocusRule::Keep, How::Instant)?;
    made.ok_or(SpacesError::NoScreen)
}

/// A normal space that is not the first; its windows go to `to` (normal, same screen).
pub fn remove_space(screen: &ScreenId, space: SpaceId, to: SpaceId) -> Result<(), SpacesError> {
    let (before, change) = change(|l| l.remove_space(screen, space, to))?;
    apply(before, change, FocusRule::Keep, How::Instant).map(|_| ())
}

/// The first slot stays normal.
pub fn move_space(screen: &ScreenId, space: SpaceId, to_index: usize) -> Result<(), SpacesError> {
    let (before, change) = change(|l| {
        l.move_space(screen, space, to_index)?;
        Ok(listed(screen))
    })?;
    apply(before, change, FocusRule::Keep, How::Instant).map(|_| ())
}

/// Full screen on its own space right of the one shown, maximized or not (old place: its restore rect, else its rect).
pub fn enter_full_screen(hwnd: Hwnd, how: How) -> Result<SpaceId, SpacesError> {
    enter(handle(hwnd), how, Instant::now())
}

/// Old place, back to the space it came from (M11's title bar button, `Win+↓`).
pub fn leave_full_screen(hwnd: Hwnd, how: How) -> Result<(), SpacesError> {
    end_full_screen(handle(hwnd), Why::Toggle, how).map(|_| ())
}

/// Uncloaks everything, full-screen windows maximized with their old place, one space per screen; `why`: `"quit"`, `"menu"`, `"session end"`, `"shell restart"` or `"update"`.
pub fn show_all(why: &str) {
    // Before the hooks and the focus given back.
    hold_focus(false);
    if ready().is_err() {
        return;
    }
    run_before_show_all(why);
    // SAFETY: plain query.
    let foreground = unsafe { GetForegroundWindow() };
    let Some((before, change, ended)) = with(|s| {
        let before = s.layout.clone();
        let (change, ended) = s.layout.show_all();
        let ended: Vec<(Hwnd, Option<Bounds>)> = ended
            .into_iter()
            .filter_map(|h| s.full.iter().find(|f| f.hwnd == h).map(|f| (h, f.back)))
            .collect();
        (before, change, ended)
    }) else {
        return;
    };
    for &(h, _) in &ended {
        run_before_leave(h);
    }
    let shown = match apply(before, change, FocusRule::Keep, How::Instant) {
        Ok(applied) => applied.shown,
        Err(e) => {
            log!("show all: {why}: {e:?}");
            return;
        }
    };
    let now = Instant::now();
    let mut maximized: Vec<Hwnd> = Vec::new();
    for &(h, back) in &ended {
        let Some(back) = back else {
            log!("leave {} reason=show-all", id(h));
            continue;
        };
        // Shown first, then sized: a window resized while hidden repaints late (m8-gates G3).
        match fill::maximize_back(handle(h), back) {
            Ok(done) => {
                maximized.extend(done.then_some(h));
                log!("leave {} reason=show-all", id(h));
            }
            Err(e) => log!("leave {} reason=show-all: {e}", id(h)),
        }
    }
    with(|s| {
        s.full.clear();
        // One space per screen now: nothing to bring back.
        s.went.clear();
        s.maximized.extend(maximized.iter().map(|&h| (h, now)));
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"));
    });
    put_foreground_back(foreground, &maximized);
    arm_keys();
    log!(
        "show all: {why}: {shown} shown, {} maximized",
        maximized.len()
    );
}

/// Called on the main thread after the state is consistent, in subscription order.
pub fn subscribe(listener: fn(&SpacesEvent)) {
    registry().listeners.push(listener);
}

/// First sight of a window, before it joins a space; the first hook that answers other than `Join` wins.
pub fn on_new_window(hook: fn(Hwnd, &ScreenId) -> Arrival) {
    registry().new_window.push(hook);
}

/// Every leave, before wingspan puts the old place back (or keeps where Windows put it).
pub fn before_leave(hook: fn(Hwnd)) {
    registry().before_leave.push(hook);
}

/// First thing in every `show_all` (quit, menu, session end, shell restart), before anything is uncloaked or maximized.
pub fn before_show_all(hook: fn(&str)) {
    registry().before_show_all.push(hook);
}

/// After the start-up replay and the keeper (its own process) have shown the journal's windows.
pub fn after_replay(hook: fn(&[Entry])) {
    registry().after_replay.push(hook);
}

/// True while another module (M11's title bar) places the window: its frame then never ends full screen.
pub fn set_geometry_owner(hook: fn(Hwnd) -> bool) {
    registry().geometry_owner.push(hook);
}

/// Calls every listener of an event, in subscription order.
pub(crate) fn raise(event: &SpacesEvent) {
    copy().raise(event);
}

/// The first non-`Join` answer of the new-window hooks, else `Join`.
pub(crate) fn arrival(hwnd: Hwnd, screen: &ScreenId) -> Arrival {
    copy().arrival(hwnd, screen)
}

/// Calls the before-leave hooks.
pub(crate) fn run_before_leave(hwnd: Hwnd) {
    copy().run_before_leave(hwnd);
}

/// Calls the before-show-all hooks.
pub(crate) fn run_before_show_all(why: &str) {
    copy().run_before_show_all(why);
}

/// Calls the after-replay hooks.
pub(crate) fn run_after_replay(entries: &[Entry]) {
    copy().run_after_replay(entries);
}

/// True if any geometry-owner hook says the window is placed by another module.
pub(crate) fn geometry_owned(hwnd: Hwnd) -> bool {
    copy().geometry_owned(hwnd)
}

/// A change that only lists a screen as changed.
fn listed(screen: &ScreenId) -> Change {
    Change {
        changed: vec![screen.clone()],
        ..Change::default()
    }
}

/// A layout change, with the layout before it for `apply` to roll back to.
fn change(
    f: impl FnOnce(&mut Layout) -> Result<Change, SpacesError>,
) -> Result<(Layout, Change), SpacesError> {
    with(|s| {
        s.layout.note_minimized(is_minimized);
        let before = s.layout.clone();
        f(&mut s.layout).map(|change| (before, change))
    })
    .ok_or(SpacesError::NotReady)?
}

/// What `apply` did.
struct Applied {
    focused: Option<Result<Focused, String>>,
    /// Windows uncloaked.
    shown: usize,
}

/// Makes the cloaks match the layout: journal, uncloak, focus, cloak, journal; then the log and events.
fn apply(
    before: Layout,
    change: Change,
    rule: FocusRule,
    how: How,
) -> Result<Applied, SpacesError> {
    apply_then(before, change, rule, how, |_| {}, Slid::Here)
}

/// A change's slide: one to put up here (`How::Slide`), or one put up before the change began.
#[derive(Debug, Clone, Copy)]
enum Slid {
    Here,
    Made(Option<u64>),
}

/// As `apply`, with `first` logged before the `space shown` lines; a slide runs once the cloaks are made.
fn apply_then(
    before: Layout,
    change: Change,
    rule: FocusRule,
    how: How,
    first: impl FnOnce(&Option<Result<Focused, String>>),
    slid: Slid,
) -> Result<Applied, SpacesError> {
    let slide = match slid {
        Slid::Made(slide) => slide,
        Slid::Here if how == How::Slide && anim::slides() => {
            // No window in it changes size: it need not wait for the switch.
            slide_up(
                with(|s| planned(&before, &s.layout, &change)).flatten(),
                true,
            )
        }
        Slid::Here => None,
    };
    let plan = with(|s| {
        s.carry_owned();
        let plan = s.plan();
        match s.write_journal() {
            Ok(()) => Ok(plan),
            // P20: a change that hides nothing still runs (quit's show-all among them).
            Err(e) if plan.0.is_empty() => {
                log!("spaces: journal: {e}; it hides nothing, so done anyway");
                Ok(plan)
            }
            Err(e) => {
                s.layout = before;
                Err(e)
            }
        }
    })
    .ok_or(SpacesError::NotReady)
    .inspect_err(|_| cancel(slide))?;
    let (hide, show) = match plan {
        Ok(plan) => plan,
        Err(e) => {
            cancel(slide);
            log!("spaces: journal: {e}; nothing changed");
            return Err(SpacesError::Refused(format!("journal: {e}")));
        }
    };
    // Before anything is shown: a key pressed as soon as the switch is seen already counts from there.
    arm_keys();
    let mut hide = hide;
    by_z_order(&mut hide);
    let shown = show.iter().filter(|&&h| uncloak(h)).count();
    let focused = move_focus(rule, &change, &hide);
    if !hide.is_empty() {
        with(|s| s.just_hidden = (hide.clone(), Some(Instant::now())));
    }
    keep_behind();
    for &h in &hide {
        cloak(h);
    }
    if let Some(seq) = slide {
        anim::run_slide(seq);
    } else {
        for (screen, _) in &change.shown {
            if let Some(monitor) = with(|s| s.screen(screen).map(|x| x.monitor)).flatten() {
                anim::end_slide_on(anim::rect_of(monitor));
            }
        }
    }
    with(|s| {
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"))
    });
    first(&focused);
    report(&change, how);
    arm_keys();
    Ok(Applied { focused, shown })
}

/// One screen's change of shown space as a slide's two spaces: windows (unplaced), black if full screen.
struct Planned {
    screen: ScreenId,
    from: (Vec<Hwnd>, bool),
    to: (Vec<Hwnd>, bool),
    step: Step,
}

impl Planned {
    /// `h` left out of the space that goes: resized under the overlay, it shows only where it lands.
    fn without(mut self, h: Hwnd) -> Planned {
        self.from.0.retain(|&x| x != h);
        self
    }
}

/// `None` unless exactly one screen shows another space.
fn planned(before: &Layout, after: &Layout, change: &Change) -> Option<Planned> {
    let [(screen, to)] = change.shown.as_slice() else {
        return None;
    };
    let (was, now) = (before.strip(screen)?, after.strip(screen)?);
    if was.shown == *to {
        return None;
    }
    let side = |strip: &Strip, id: SpaceId| {
        let x = strip.spaces.iter().find(|x| x.id == id)?;
        Some((x.windows.clone(), x.kind != Kind::Normal))
    };
    Some(Planned {
        screen: screen.clone(),
        from: side(was, was.shown)?,
        to: side(now, *to)?,
        step: slide_step(was, now, was.shown, *to)?,
    })
}

/// What `op` would do to the layout, as a slide's spaces; the layout itself is left as it is.
fn preview(op: impl FnOnce(&mut Layout) -> Result<Change, SpacesError>) -> Option<Planned> {
    with(|s| {
        let mut after = s.layout.clone();
        after.note_minimized(is_minimized);
        let change = op(&mut after).ok()?;
        planned(&s.layout, &after, &change)
    })
    .flatten()
}

/// A space as a slide shows it: its windows on screen, back to front, at their frames now, which is what a thumbnail shows.
fn layer(windows: &[Hwnd], black: bool) -> anim::Layer {
    let mut shown: Vec<Hwnd> = windows
        .iter()
        .copied()
        .filter(|&h| {
            let w = handle(h);
            // SAFETY: plain queries.
            unsafe {
                IsWindow(w).as_bool() && IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool()
            }
        })
        .collect();
    by_z_order(&mut shown);
    let windows = shown
        .into_iter()
        .rev()
        .filter_map(|h| Some((handle(h), fill::bounds(anim::frame_bounds(handle(h))?))))
        .collect();
    let backdrop = if black {
        anim::Backdrop::Black
    } else {
        anim::Backdrop::Desktop
    };
    anim::Layer { windows, backdrop }
}

fn slide_of(planned: Planned, curve: anim::Curve) -> Option<anim::Slide> {
    let screen = with(|s| s.screen(&planned.screen).map(|x| x.monitor)).flatten()?;
    Some(anim::Slide {
        screen,
        from: layer(&planned.from.0, planned.from.1),
        to: layer(&planned.to.0, planned.to.1),
        step: planned.step,
        curve,
    })
}

/// Up over its screen now (`None`: instant); the change is made beneath it, as it runs (`at_once`) or before.
fn slide_up(planned: Option<Planned>, at_once: bool) -> Option<u64> {
    anim::slide(slide_of(planned?, anim::Curve::Out)?, at_once).ok()
}

/// A slide put up for a change that was not made goes unseen.
fn cancel(slide: Option<u64>) {
    if let Some(seq) = slide {
        anim::cancel_slide(seq);
    }
}

/// `mac`'s enter: the window's space, without it, slides away over black (the grow shows it).
pub(crate) fn enter_slide(hwnd: HWND) -> Option<anim::Slide> {
    if !anim::slides() {
        return None;
    }
    let h = raw(hwnd);
    let screen = screen_of(hwnd);
    let planned = preview(|l| {
        if let Some(screen) = &screen {
            l.list_on(h, screen);
        }
        l.enter_full_screen(h).map(|(_, change)| change)
    })?;
    slide_of(
        Planned {
            to: (Vec::new(), true),
            ..planned.without(h)
        },
        anim::Curve::Out,
    )
}

/// `mac`'s leave: black slides away for the window's home space, without it (it shrinks above).
pub(crate) fn leave_slide(hwnd: HWND) -> Option<anim::Slide> {
    if !anim::slides() {
        return None;
    }
    let mut planned = preview(|l| l.end_full_screen(raw(hwnd), false))?;
    planned.to.0.retain(|&x| x != raw(hwnd));
    slide_of(
        Planned {
            from: (Vec::new(), true),
            ..planned
        },
        anim::Curve::In,
    )
}

impl State {
    /// Owned windows join their root owner's space, wherever it went, or that of a full screen among their owners.
    fn carry_owned(&mut self) {
        let full = self.layout.full_screens();
        let owners = |h: Hwnd| {
            let listed = owner_chain(handle(h)).filter(|&o| self.layout.space_of(o).is_some());
            listed.collect::<Vec<Hwnd>>()
        };
        let families = full.iter().map(|&h| (h, owners(h)));
        let families = families.filter(|x| !x.1.is_empty()).collect();
        self.layout.set_owners(families);
        for (owned, root) in self.owners.clone() {
            let root = self.full_over(owned).unwrap_or(root);
            let (now, owner) = (self.layout.space_of(owned), self.layout.space_of(root));
            if owner.is_some() && now.is_some() && now != owner && !full.contains(&owned) {
                self.layout.remove_window(owned);
                self.layout.add_owned(owned, root);
            }
        }
        // An app's second window is no dialog: it goes with its owner only while both are on one screen.
        let mut beside = Vec::new();
        for strip in self.layout.strips() {
            for &h in strip.spaces.iter().flat_map(|x| &x.windows) {
                let on = self.stands_on(h);
                let mut owners: Vec<Hwnd> = owner_chain(handle(h)).collect();
                owners.retain(|&o| self.layout.space_of(o).is_some() && self.stands_on(o) == on);
                // Not the nearest: an owner in between goes to that one's space too.
                beside.extend(self.layout.goes_with(&owners).map(|o| (h, o)));
            }
        }
        self.layout.join_owners(&beside);
    }

    /// The nearest full screen that owns it: its dialogs go with that one, not on to its own owner.
    fn full_over(&self, h: Hwnd) -> Option<Hwnd> {
        let full = self.layout.full_screens();
        owner_chain(handle(h)).find(|o| full.contains(o))
    }

    /// In front now: the latest used, if it is on a space.
    fn note_used(&mut self, h: Hwnd) {
        let listed = |h: Hwnd| self.layout.space_of(h).is_some();
        if listed(h) && self.used.first() != Some(&h) {
            self.used.retain(|&x| x != h && listed(x));
            self.used.insert(0, h);
        }
    }

    /// The screen the window really is on, wherever it is listed.
    fn stands_on(&self, h: Hwnd) -> Option<ScreenId> {
        // SAFETY: plain query.
        let monitor = unsafe { MonitorFromWindow(handle(h), MONITOR_DEFAULTTONEAREST) };
        let device = screen_info(monitor)?.0.id;
        self.screens
            .iter()
            .any(|x| x.id == device)
            .then_some(device)
    }

    /// What to hide (on a hidden space, not hidden yet) and to show (hidden by wingspan or perhaps still to be, shown now), an owner before the full screen the shell would hide with it.
    fn plan(&mut self) -> (Vec<Hwnd>, Vec<Hwnd>) {
        let hidden = self.layout.hidden();
        let (may_hide, needed) = (self.layout.may_hide(), self.layout.needed());
        self.given_up.retain(|h| hidden.contains(h));
        self.retry.retain(|(h, _)| hidden.contains(h));
        let hide = hidden
            .iter()
            .copied()
            .filter(|h| !self.cloaked.contains(h) && !self.given_up.contains(h))
            .collect();
        let late = self.late.unshown().filter(|h| !self.cloaked.contains(h));
        let mut show: Vec<Hwnd> = self
            .cloaked
            .iter()
            .copied()
            .chain(late)
            .filter(|h| !may_hide.contains(h))
            .collect();
        show.sort_by_key(|h| !needed.iter().any(|x| x.0 == *h));
        (hide, show)
    }

    /// Explorer did not answer: whether it hid or showed the window is seen later.
    fn doubt(&mut self, h: Hwnd) {
        self.doubtful.retain(|&(x, _)| x != h);
        self.doubtful.push((h, Instant::now()));
    }

    /// One to hide that shows is hidden again: its hide was not made, or an old show was; one to show now is shown by its uncloak.
    fn settle_doubts(&mut self) {
        let hidden = self.layout.hidden();
        let (now, late) = (Instant::now(), explorer::late());
        for (h, since) in std::mem::take(&mut self.doubtful) {
            if hidden.contains(&h) && !is_shell_cloaked(handle(h)) {
                self.cloaked.retain(|&x| x != h);
                self.retry.push((h, now));
            } else if let Some(since) = doubt_since(since, now, late) {
                self.doubtful.push((h, since));
            }
        }
    }

    /// An old cloak that landed on a window shown since: hidden by wingspan again, so shown again, at once or with its space.
    fn settle_late(&mut self) {
        let hidden = self.layout.hidden();
        let listed = self.late.windows().count();
        for h in self.late.look(Instant::now(), |h| {
            is_shell_cloaked(handle(h)) && !closed_frame(handle(h))
        }) {
            if self.cloaked.contains(&h) {
                continue;
            }
            if !hidden.contains(&h) {
                log!("hidden late {}; shown again", id(h));
            }
            self.cloaked.push(h);
        }
        if self.late.windows().count() < listed {
            self.write_journal()
                .unwrap_or_else(|e| log!("spaces: journal: {e}"));
        }
    }

    /// Every window hidden by wingspan, about to be or perhaps still to be, and every full screen wingspan made with its old place.
    fn entries(&self) -> Vec<Entry> {
        let old_place = |f: &Full| Some((f.hwnd, f.back?));
        let full: Vec<(Hwnd, Bounds)> = self.full.iter().filter_map(old_place).collect();
        let mut hidden = self.cloaked.clone();
        hidden.extend(self.late.windows().filter(|h| !self.cloaked.contains(h)));
        journal_entries(&self.layout, &hidden, &full, |h| pid_of(handle(h)))
    }

    /// Logs `journal: <n> hidden, <m> full` when the counts change.
    fn write_journal(&mut self) -> Result<(), String> {
        let entries = self.entries();
        write_journal(&entries)?;
        let hidden = entries.iter().filter(|e| e.hidden.is_some()).count();
        let counts = (hidden, entries.iter().filter(|e| e.full.is_some()).count());
        if counts != self.journaled {
            self.journaled = counts;
            log!("journal: {} hidden, {} full", counts.0, counts.1);
        }
        Ok(())
    }

    /// Keeps each screen of `were` that is gone by its device, as it was; the windows of all that went. `old` and `devices`: the screens till now.
    fn note_went(
        &mut self,
        were: &Layout,
        old: &[Screen],
        devices: &[(ScreenId, String)],
    ) -> Vec<Hwnd> {
        for x in &mut self.went {
            x.gone.follow(were, &self.layout);
        }
        for gone in Gone::all(were, &self.layout) {
            let id = gone.strip.screen.clone();
            let device = devices.iter().find(|x| x.0 == id);
            let screen = old.iter().find(|x| x.id == id);
            let (Some((_, device)), Some(screen)) = (device, screen) else {
                log!(
                    "spaces: {} went; without a device name its spaces are not kept",
                    id.0
                );
                continue;
            };
            let windows = gone.strip.spaces.iter().flat_map(|x| x.windows.iter());
            let stood = windows.filter_map(|h| Some((*h, self.stood.get(h)?.frame?)));
            let went = Went {
                device: device.clone(),
                back: None,
                work: screen.work,
                stood: stood.collect(),
                own: (self.full.iter().filter(|f| f.back.is_none()))
                    .map(|f| f.hwnd)
                    .collect(),
                gone,
            };
            log!(
                "spaces: {} went; its {} spaces are kept",
                id.0,
                went.gone.strip.spaces.len()
            );
            self.went.retain(|x| x.device != went.device);
            self.went.push(went);
        }
        for x in &mut self.went {
            let at = self.devices.iter().find(|d| d.1 == x.device).map(|d| &d.0);
            // Duplicated, the screen that stays can have this device's name: only one that was not there is it.
            let new = |id: &&ScreenId| old.iter().all(|o| o.id != **id);
            x.back = at
                .filter(|id| new(id) || x.back.as_ref() == Some(*id))
                .cloned();
        }
        let strips = were.strips().iter();
        strips
            .filter(|x| self.layout.strip(&x.screen).is_none())
            .flat_map(|x| x.spaces.iter().flat_map(|y| y.windows.iter().copied()))
            .collect()
    }

    fn screen(&self, id: &ScreenId) -> Option<&Screen> {
        self.screens.iter().find(|x| &x.id == id)
    }

    fn set_timer(&mut self, timer: usize, after: Duration) {
        // SAFETY: a window of this thread; its `WM_TIMER` comes through the message loop.
        if unsafe { SetTimer(self.window, timer, after.as_millis() as u32, None) } != 0
            && !self.timers.contains(&timer)
        {
            self.timers.push(timer);
        }
    }

    fn kill_timer(&mut self, timer: usize) {
        if self.timers.contains(&timer) {
            self.timers.retain(|&t| t != timer);
            // SAFETY: a timer this thread set on its own window.
            let _ = unsafe { KillTimer(self.window, timer) };
        }
    }
}

/// Connects on need, and again once if the shell went away (Explorer restarted).
fn set_cloak(shell: &mut Option<Shell>, hwnd: HWND, hidden: bool) -> Result<(), Failed> {
    let current = match shell.take() {
        Some(current) => current,
        None => Shell::try_connect()?,
    };
    let mut done = current.set_cloak(hwnd, hidden);
    let current = match &done {
        Err(e) if shell_gone(e.code) => {
            let again = Shell::try_connect()?;
            done = again.set_cloak(hwnd, hidden);
            again
        }
        _ => current,
    };
    *shell = Some(current);
    done
}

/// The shell's cloak call with no borrow held (P9): the state's connection lent out, then put back.
fn shell_call(h: Hwnd, hidden: bool) -> Option<Result<(), Failed>> {
    let mut shell = with(|s| s.shell.take())?;
    let done = set_cloak(&mut shell, handle(h), hidden);
    let mut spare = Some(shell);
    with(|s| {
        if s.shell.is_none() {
            s.shell = spare.take().flatten();
        }
    });
    // A connection not kept is released here, with no borrow held.
    drop(spare);
    Some(done)
}

/// True if shown; a window gone meanwhile is forgotten.
fn uncloak(h: Hwnd) -> bool {
    // SAFETY: plain query.
    if !unsafe { IsWindow(handle(h)) }.as_bool() {
        with(|s| {
            s.cloaked.retain(|&x| x != h);
            s.late.gone(h);
        });
        return false;
    }
    match shell_call(h, false) {
        Some(Ok(())) => {
            with(|s| {
                s.cloaked.retain(|&x| x != h);
                s.expected.push((h, Instant::now()));
                s.set_timer(EXPECTED_TIMER, EXPECTED_FOR);
                if s.late.shown(h, Instant::now()) {
                    s.set_timer(RETRY_TIMER, RETRY_EVERY);
                }
            });
            true
        }
        Some(Err(e)) => {
            with(|s| {
                // Logged once, not at every try.
                if !s.timers.contains(&RETRY_TIMER) {
                    log!(
                        "uncloak failed {}: {}; tried again if visible",
                        id(h),
                        e.text
                    );
                }
                // Its app may never show it: after 30 s only now and then. A silent Explorer will.
                if no_answer(e.code) {
                    s.refused = None;
                    s.doubt(h);
                }
                let since = *s.refused.get_or_insert_with(Instant::now);
                let every = if s.retry.is_empty() && since.elapsed() >= SHELL_RETRY_FOR {
                    SHELL_RETRY_LATER
                } else {
                    RETRY_EVERY
                };
                s.set_timer(RETRY_TIMER, every);
            });
            false
        }
        None => false,
    }
}

/// Windows wingspan hid that are visible and on no hidden space: an uncloak failed (no view while its app had it hidden).
fn left_hidden() -> Vec<Hwnd> {
    let (_, show) = with(State::plan).unwrap_or_default();
    // SAFETY: plain query; a stale handle just answers no.
    let visible = |&h: &Hwnd| unsafe { IsWindowVisible(handle(h)) }.as_bool();
    show.into_iter().filter(visible).collect()
}

/// A late view is tried again for a second; any other refusal leaves it shown, logged.
fn cloak(h: Hwnd) {
    // SAFETY: plain query; a window gone meanwhile leaves its space with its destroy event.
    if !unsafe { IsWindow(handle(h)) }.as_bool() {
        return;
    }
    let unanswered = with(|s| {
        s.asked += 1;
        s.no_answer_at == Some(s.asked)
    });
    let done = if unanswered == Some(true) {
        explorer::ran_late();
        Some(Err(Failed::unasked()))
    } else {
        shell_call(h, true)
    };
    let Some(done) = done else {
        return;
    };
    let die = with(|s| match &done {
        Ok(()) => {
            s.cloaked.push(h);
            s.retry.retain(|&(x, _)| x != h);
            s.hides += 1;
            s.die_after == Some(s.hides)
        }
        Err(e) if view_late(e.code) => {
            if !s.retry.iter().any(|&(x, _)| x == h) {
                s.retry.push((h, Instant::now()));
            }
            s.set_timer(RETRY_TIMER, RETRY_EVERY);
            false
        }
        Err(e) if no_answer(e.code) => {
            s.cloaked.push(h);
            s.doubt(h);
            s.late.unanswered(h);
            s.retry.retain(|&(x, _)| x != h);
            s.set_timer(RETRY_TIMER, RETRY_EVERY);
            false
        }
        Err(_) => {
            s.given_up.push(h);
            false
        }
    });
    if die == Some(true) {
        // The crash tests: the journal must already list what this hid.
        std::process::abort();
    }
    if let Err(e) = done
        && !view_late(e.code)
    {
        let then = if no_answer(e.code) {
            "tried again"
        } else {
            "left shown"
        };
        log!("cloak failed {}: {}; {then}", id(h), e.text);
    }
}

/// The focus as [`aim`] says, after the uncloaks and before the cloaks.
fn move_focus(rule: FocusRule, change: &Change, hide: &[Hwnd]) -> Option<Result<Focused, String>> {
    // SAFETY: plain query.
    let foreground = unsafe { GetForegroundWindow() };
    let behind = with(|s| s.layout.behind()).unwrap_or_default();
    // A dialog's full screen, not that one's own owner behind it.
    let root = with(|s| s.family_of(foreground)).unwrap_or(raw(foreground));
    let goes = |h: Hwnd| hide.contains(&h) || behind.iter().any(|x| x.0 == h);
    let hidden = goes(raw(foreground)) || goes(root);
    let target = match rule {
        FocusRule::Top => change.shown.first().cloned(),
        FocusRule::Keep => space_of(root).and_then(|(screen, _)| {
            let space = shown(&screen)?;
            Some((screen, space))
        }),
        FocusRule::Window(_) => None,
    };
    let on_target = target.is_some() && space_of(raw(foreground)) == target;
    match aim(rule, holds_focus(HELD.get(), is_away()), hidden, on_target)? {
        Aim::Window(h) => Some(focus(handle(h), Instant::now())),
        Aim::Top => {
            let (screen, space) = target?;
            Some(focus(top_window(&screen, space), Instant::now()))
        }
    }
}

/// Every top-level window, the one in front first.
fn z_order() -> Vec<Hwnd> {
    let mut order = Vec::new();
    // SAFETY: plain queries; the walk ends at the bottom of the z-order.
    unsafe {
        let mut at = GetTopWindow(None).ok();
        while let Some(h) = at {
            order.push(raw(h));
            at = GetWindow(h, GW_HWNDNEXT).ok();
        }
    }
    order
}

/// An owner not hidden behind a full screen lies under it, also when that one could not come in front.
fn keep_behind() {
    let behind = with(|s| s.layout.behind()).unwrap_or_default();
    if behind.is_empty() {
        return;
    }
    let order = z_order();
    let at = |h: Hwnd| order.iter().position(|&x| x == h);
    for (h, over) in behind {
        // SAFETY: plain query.
        let ex = unsafe { GetWindowLongPtrW(handle(h), GWL_EXSTYLE) } as u32;
        // Always on top, it would lose that.
        if at(h).is_some_and(|h| Some(h) < at(over)) && ex & WS_EX_TOPMOST.0 == 0 {
            let flags =
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
            // SAFETY: plain call, posted to the window's thread; its place and size stay.
            let _ = unsafe { SetWindowPos(handle(h), handle(over), 0, 0, 0, 0, flags) };
        }
    }
}

/// Top first: the windows in front go first.
fn by_z_order(windows: &mut [Hwnd]) {
    let order = z_order();
    windows.sort_by_key(|h| order.iter().position(|x| x == h).unwrap_or(usize::MAX));
}

/// Its window as [`front_of`] says, else the shell's desktop.
fn top_window(screen: &ScreenId, space: SpaceId) -> HWND {
    let front = list(screen)
        .into_iter()
        .find(|x| x.id == space)
        .and_then(|x| {
            let full = match x.kind {
                Kind::FullScreen(h) => Some(h),
                Kind::Normal => None,
            };
            let on_screen = |hwnd: Hwnd| {
                let h = handle(hwnd);
                // SAFETY: plain queries; a stale handle just answers no.
                let (visible, enabled) =
                    unsafe { (IsWindowVisible(h).as_bool(), IsWindowEnabled(h).as_bool()) };
                visible.then(|| OnScreen {
                    hwnd,
                    minimized: is_minimized(hwnd),
                    disabled: !enabled,
                    of_full: owner_chain(h).any(|o| Some(o) == full),
                })
            };
            let mut order = z_order();
            order.retain(|h| x.windows.contains(h));
            let order: Vec<OnScreen> = order.into_iter().filter_map(on_screen).collect();
            let used = with(|s| s.used.clone()).unwrap_or_default();
            // SAFETY: plain query.
            let popup = full.map(|h| raw(unsafe { GetLastActivePopup(handle(h)) }));
            front_of(&x, &order, &used, popup)
        });
    // SAFETY: plain query.
    front.map_or_else(|| unsafe { GetShellWindow() }, handle)
}

/// `space shown` and dump lines, then the events (no state borrowed).
fn report(change: &Change, how: How) {
    let how = match how {
        How::Slide => "slide",
        How::Instant => "instant",
    };
    let mut screens = change.changed.clone();
    for (screen, space) in &change.shown {
        let full = list(screen)
            .iter()
            .any(|x| x.id == *space && x.kind != Kind::Normal);
        let kind = if full { "full" } else { "normal" };
        log!(
            "space shown screen={} space={} kind={kind} how={how}",
            screen.0,
            space.0
        );
        if !screens.contains(screen) {
            screens.push(screen.clone());
        }
    }
    for screen in &screens {
        log!("{}", dump(screen));
    }
    for (screen, space) in &change.shown {
        raise(&SpacesEvent::SpaceShown {
            screen: screen.clone(),
            space: *space,
        });
    }
    for screen in &change.changed {
        raise(&SpacesEvent::SpacesChanged {
            screen: screen.clone(),
        });
    }
}

/// `spaces: <dev> [<id>n, <id>f, …] shown=<id>`.
fn dump(screen: &ScreenId) -> String {
    let spaces: Vec<String> = list(screen)
        .iter()
        .map(|x| {
            let kind = if x.kind == Kind::Normal { 'n' } else { 'f' };
            format!("{}{kind}", x.id.0)
        })
        .collect();
    let at = shown(screen).map_or(0, |x| x.0);
    format!("spaces: {} [{}] shown={at}", screen.0, spaces.join(", "))
}

/// Why a full screen ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// Maximized again: its button, a title double-click, a program.
    Toggle,
    /// `Win+↓` on it, which wingspan takes (P17).
    WinDown,
    /// Closed or hidden.
    Closed,
    /// No longer covers its monitor: to this frame (a move at full size), else where it is.
    Moved(Option<Bounds>),
    /// On another screen now.
    Screen,
    /// Its own full screen is over: its app has sized it already.
    Own,
}

impl Why {
    fn word(self) -> &'static str {
        match self {
            Why::Toggle => "toggle",
            Why::WinDown => "win-down",
            Why::Closed => "closed",
            Why::Moved(_) => "moved",
            Why::Screen => "screen",
            Why::Own => "own",
        }
    }
}

/// Full screen, logged `enter <id> screen=<dev> space=<n>`; `asked`: when its maximize was seen.
pub(crate) fn enter(hwnd: HWND, how: How, asked: Instant) -> Result<SpaceId, SpacesError> {
    enter_as(hwnd, how, asked, false)
}

/// A space for a window that covers its screen by itself: wingspan never sizes it; logged as [`enter`] with `back=own`.
pub(crate) fn enter_own(hwnd: HWND) -> Result<SpaceId, SpacesError> {
    enter_as(hwnd, How::Instant, Instant::now(), true)
}

fn enter_as(hwnd: HWND, how: How, asked: Instant, own: bool) -> Result<SpaceId, SpacesError> {
    let h = raw(hwnd);
    ready()?;
    if is_away() {
        return Err(SpacesError::Away);
    }
    if is_full(h) {
        return Err(SpacesError::FullScreenSpace);
    }
    if let Some(screen) = screen_of(hwnd) {
        with(|s| s.layout.list_on(h, &screen));
    }
    // Up before the cover: the window grows to its monitor under it.
    let slide = (how == How::Slide && anim::slides())
        .then(|| {
            let planned = preview(|l| l.enter_full_screen(h).map(|(_, change)| change));
            slide_up(planned.map(|p| p.without(h)), false)
        })
        .flatten();
    let covered = (!own)
        .then(|| fill::cover_monitor(hwnd))
        .transpose()
        .map_err(|e| {
            cancel(slide);
            log!("enter failed {} at cover: {e}", id(h));
            SpacesError::Refused(e)
        })?;
    let undo = || {
        if let Some(covered) = &covered {
            uncover(hwnd, covered);
        }
    };
    let mut made = None;
    let (before, change) = change(|l| {
        let (space, change) = l.enter_full_screen(h)?;
        made = Some(space);
        Ok(change)
    })
    .inspect_err(|e| {
        cancel(slide);
        undo();
        log!("enter failed {} at layout: {e:?}", id(h));
    })?;
    let Some(space) = made else {
        cancel(slide);
        return Err(SpacesError::NoSpace);
    };
    with(|s| {
        s.full.push(Full {
            hwnd: h,
            back: covered.as_ref().map(|c| c.back),
            entered: asked,
            done: Instant::now(),
            settled: own,
            landed: own,
            corrected: false,
            again: false,
            unfit: false,
        })
    });
    // Covered already: Windows would minimize it for a Win+Down pressed before the rest is done.
    arm_keys();
    let screen = change
        .shown
        .first()
        .map(|x| x.0.0.clone())
        .unwrap_or_default();
    let rule = FocusRule::Window(raw(hwnd));
    match apply_then(before, change, rule, how, |_| {}, Slid::Made(slide)) {
        Ok(applied) => {
            with(|s| {
                if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == h) {
                    f.done = Instant::now();
                }
            });
            let waited = covered.as_ref().and_then(|c| c.waited);
            let waited = waited.map_or_else(String::new, |(spent, landed)| {
                let landed = if landed { "yes" } else { "no" };
                format!(" waited_ms={} landed={landed}", spent.as_millis())
            });
            log!(
                "enter {} screen={screen} space={} app={} back={}{waited}{}",
                id(h),
                space.0,
                desktops::app_name(hwnd),
                covered.as_ref().map_or("own", |c| c.back_from),
                note(&applied.focused)
            );
            Ok(space)
        }
        Err(e) => {
            with(|s| s.full.retain(|f| f.hwnd != h));
            arm_keys();
            undo();
            log!("enter failed {} at switch: {e:?}; put back", id(h));
            Err(e)
        }
    }
}

/// A failed enter's cover undone: maximized again if it was, else at its old place (P4).
fn uncover(hwnd: HWND, covered: &fill::Covered) {
    let _ = if covered.maximized {
        fill::maximize_back(hwnd, covered.back).map(|_| ())
    } else {
        fill::put_back(hwnd, covered.back)
    };
}

/// Ends a full screen: hooks, a slide's start (`How::Slide`), geometry, then the layout; logged `leave`.
pub(crate) fn end_full_screen(hwnd: HWND, why: Why, how: How) -> Result<(), SpacesError> {
    let h = raw(hwnd);
    let full = with(|s| s.full.iter().find(|f| f.hwnd == h).copied())
        .ok_or(SpacesError::NotReady)?
        .ok_or(SpacesError::NoSpace)?;
    run_before_leave(h);
    let slide = (how == How::Slide && anim::slides())
        .then(|| {
            let planned = preview(|l| l.end_full_screen(h, why == Why::Closed));
            slide_up(planned.map(|p| p.without(h)), false)
        })
        .flatten();
    let mut refused = None;
    match (why, full.back) {
        (Why::Toggle | Why::WinDown, Some(back)) => {
            refused = fill::put_back(hwnd, back).err();
            // Landed before a queued look reads it: still maximized, it would enter again.
            if refused.is_none() {
                wait_restored(hwnd);
                with(|s| s.left.push((h, back, Instant::now())));
                crate::watch::look_at_leave();
            }
        }
        (Why::Moved(Some(frame)), Some(_)) => fill::move_frame(hwnd, frame),
        (Why::Screen, Some(back)) => to_old_size(hwnd, back),
        (Why::Moved(None) | Why::Closed | Why::Own, _) | (_, None) => {}
    }
    let now_on = screen_of(hwnd);
    // SAFETY: plain query.
    let in_front = hwnd == unsafe { GetForegroundWindow() };
    let (before, change) = change(|l| {
        let mut change = l.end_full_screen(h, why == Why::Closed)?;
        if why == Why::Screen
            && let Some(screen) = &now_on
            && let Ok(moved) = l.arrive(h, screen, in_front)
        {
            change.absorb(moved);
        }
        Ok(change)
    })
    .inspect_err(|_| cancel(slide))?;
    with(|s| s.full.retain(|f| f.hwnd != h));
    let rule = match why {
        Why::Toggle | Why::WinDown => FocusRule::Window(raw(hwnd)),
        Why::Closed => FocusRule::Top,
        Why::Moved(_) | Why::Screen | Why::Own => FocusRule::Keep,
    };
    let refused = refused.map_or_else(String::new, |e| format!(" failed: {e}"));
    let say = |focused: &Option<Result<Focused, String>>| {
        let note = note(focused);
        log!("leave {} reason={}{note}{refused}", id(h), why.word());
    };
    match apply_then(before, change, rule, how, say, Slid::Made(slide)) {
        Ok(_) => Ok(()),
        Err(e) => {
            with(|s| s.full.push(full));
            log!("leave {} reason={} failed: {e:?}", id(h), why.word());
            Err(e)
        }
    }
}

/// Rule 4, whoever notices it: a minimized full screen's space, if shown, gives way to its home; a restore is followed back.
pub(crate) fn minimized(hwnd: HWND) {
    // Windows shows the window go: a slide would start from an empty, black space.
    give_way(raw(hwnd), FocusRule::Top, How::Instant);
}

/// Seen not minimized: the next time it is, its space gives way at once. If its screen changed under it, it is fitted now.
pub(crate) fn awake(hwnd: HWND) {
    let h = raw(hwnd);
    let unfit = with(|s| {
        s.waking.retain(|&x| x != h);
        s.full.iter().any(|f| f.hwnd == h && f.unfit)
    });
    if unfit == Some(true) {
        fit(hwnd);
    }
}

/// [`minimized`] on every screen, for one that was not noticed: the focus moves only if its window goes.
fn look_at_minimized() {
    for screen in screens() {
        if let Some(h) = fullscreen_shown(&screen.id) {
            give_way(h, FocusRule::Keep, How::Instant);
        }
    }
}

fn give_way(h: Hwnd, rule: FocusRule, how: How) {
    let waking = with(|s| s.waking.contains(&h)).unwrap_or(true);
    if is_away() || waking || !is_minimized(h) {
        return;
    }
    let gone = |on: &ScreenId| !enumerate().0.iter().any(|x| &x.id == on);
    if space_of(h).is_some_and(|(screen, _)| gone(&screen)) {
        // Windows can minimize what stood on an unplugged screen: [`screens_changed`] sees to it, the focus stays.
        return;
    }
    let say = |focused: &Option<Result<Focused, String>>| {
        log!("minimized {}{}", id(h), note(focused));
    };
    let done = change(|l| l.minimized(h)).and_then(|(before, change)| {
        if change.shown.is_empty() {
            return Ok(());
        }
        apply_then(before, change, rule, how, say, Slid::Here).map(|_| ())
    });
    if let Err(e) = done {
        log!("minimized {}: {e:?}", id(h));
    }
}

/// The full screens not seen covering their monitor yet, and those whose app sizes them.
pub(crate) fn unsettled() -> Vec<Hwnd> {
    with(|s| {
        let open = s.full.iter().filter(|f| !f.settled || f.back.is_none());
        open.map(|f| f.hwnd).collect()
    })
    .unwrap_or_default()
}

/// `undone <id> at=enter|leave ms=<since it was done> frame=<found>: <what wingspan did>`.
pub(crate) fn log_undone(hwnd: HWND, at: &str, done: Instant, frame: Option<Bounds>, did: &str) {
    let frame = frame.map_or_else(
        || "?".to_owned(),
        |f| format!("{},{},{},{}", f.left, f.top, f.right, f.bottom),
    );
    let ms = done.elapsed().as_millis();
    log!(
        "undone {} at={at} ms={ms} frame={frame}: {did}",
        id(raw(hwnd))
    );
}

/// Once, `after` a leave: its app finished its own maximize over the put-back (not maximized, but at that rect), with no press since.
pub(crate) fn put_back_again(after: Duration) {
    let due = with(|s| {
        let left = std::mem::take(&mut s.left).into_iter();
        let (due, early): (Vec<_>, _) = left.partition(|x| x.2.elapsed() >= after);
        // Each has its own look ([`crate::watch::look_at_leave`]).
        s.left = early;
        due
    })
    .unwrap_or_default();
    for (h, back, at) in due {
        let hwnd = handle(h);
        let frame = fill::measure(hwnd).map(|(_, frame)| frame);
        let screen = fill::screen_of(hwnd);
        let undone = || {
            // SAFETY: plain queries; a stale handle just answers no.
            let normal = unsafe {
                IsWindowVisible(hwnd).as_bool()
                    && !IsZoomed(hwnd).as_bool()
                    && !IsIconic(hwnd).as_bool()
            };
            normal
                && frame.zip(screen).is_some_and(|(f, (monitor, work))| {
                    // Maximized with the taskbar still away: the whole monitor's rect; exactly the monitor is a real full screen.
                    at_maximized_rect(f, work) || (f != monitor && at_maximized_rect(f, monitor))
                })
                && fill::frame_of(hwnd, back) != frame
        };
        if !is_full(h)
            && undone()
            && fill::last_press(h).is_none_or(|pressed| pressed <= at)
            && !fill::in_move_size(hwnd)
        {
            log_undone(hwnd, "leave", at, frame, "put back again");
            let _ = fill::put_back(hwnd, back);
        }
    }
}

/// The frame a full-screen window goes back to, with the borders it has now.
pub(crate) fn old_frame(hwnd: HWND) -> Option<Bounds> {
    let back = with(|s| s.full.iter().find(|f| f.hwnd == raw(hwnd))?.back).flatten()?;
    fill::frame_of(hwnd, back)
}

/// Where a full-screen window that stopped covering its monitor goes: its old place if it never did (`never`) or could not move, its old size after a move at full size.
pub(crate) fn after_move(hwnd: HWND, never: bool) -> Option<Bounds> {
    let old = old_frame(hwnd)?;
    if never {
        return Some(old);
    }
    let (_, now) = fill::measure(hwnd)?;
    let (monitor, work) = fill::screen_of(hwnd)?;
    // A console larger than the work area does not follow a drag: it only cuts itself to that.
    if is_console(&anim::class_of(hwnd)) && at_maximized_rect(now, work) {
        return Some(old);
    }
    after_moved_off(old, now, monitor, work)
}

/// What watch needs of a full-screen window.
#[derive(Debug, Clone)]
pub(crate) struct FullView {
    pub screen: ScreenId,
    /// Its screen's `rcMonitor`.
    pub monitor: Bounds,
    pub entered: Instant,
    pub done: Instant,
    pub settled: bool,
    pub landed: bool,
    pub corrected: bool,
    pub again: bool,
}

pub(crate) fn is_full(h: Hwnd) -> bool {
    with(|s| s.full.iter().any(|f| f.hwnd == h)).unwrap_or(false)
}

/// On a space of its own because it made itself full screen ([`enter_own`]).
pub(crate) fn is_own(h: Hwnd) -> bool {
    let own = |s: &mut State| s.full.iter().any(|f| f.hwnd == h && f.back.is_none());
    with(own).unwrap_or(false)
}

pub(crate) fn full_view(hwnd: HWND) -> Option<FullView> {
    let h = raw(hwnd);
    with(|s| {
        let f = s.full.iter().find(|f| f.hwnd == h)?;
        let (screen, _) = s.layout.space_of(h)?;
        let monitor = s.screen(&screen)?.monitor;
        Some(FullView {
            screen,
            monitor,
            entered: f.entered,
            done: f.done,
            settled: f.settled,
            landed: f.landed,
            corrected: f.corrected,
            again: f.again,
        })
    })
    .flatten()
}

/// The correcting move after the cover was made (once per enter).
pub(crate) fn corrected(hwnd: HWND) {
    with(|s| {
        if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == raw(hwnd)) {
            f.corrected = true;
        }
    });
}

/// The cover placed again after its app undid it (once per enter): it gets its time to land once more.
pub(crate) fn placed_again(hwnd: HWND) {
    with(|s| {
        if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == raw(hwnd)) {
            f.again = true;
            (f.settled, f.landed) = (false, false);
            f.done = Instant::now();
        }
    });
}

/// Its frame covers its monitor, its enter's animation still running.
pub(crate) fn landed(hwnd: HWND) {
    with(|s| {
        if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == raw(hwnd)) {
            f.landed = true;
        }
    });
}

/// Once per placing: the frame covers its monitor and wingspan stopped placing it.
pub(crate) fn settled(hwnd: HWND) {
    let h = raw(hwnd);
    let found = with(|s| {
        let f = s.full.iter_mut().find(|f| f.hwnd == h && !f.settled)?;
        f.settled = true;
        let back = f.back?;
        Some((s.layout.space_of(h)?.0, back))
    });
    if let Some(Some((screen, back))) = found {
        raise(&SpacesEvent::FullScreenSettled {
            hwnd: h,
            screen,
            back,
        });
    }
}

/// For 2 s after wingspan maximized it back: such a maximize is no maximize by hand.
pub(crate) fn maximized_by_wingspan(hwnd: HWND) -> bool {
    with(|s| {
        s.maximized.retain(|(_, at)| at.elapsed() < MAXIMIZED_FOR);
        s.maximized.iter().any(|&(x, _)| x == raw(hwnd))
    })
    .unwrap_or(false)
}

/// Seen restored since: a maximize now is the user's.
pub(crate) fn not_maximized(hwnd: HWND) {
    with(|s| s.maximized.retain(|&(x, _)| x != raw(hwnd)));
}

/// Its `EVENT_OBJECT_UNCLOAKED` came: no longer expected.
pub(crate) fn uncloaked(hwnd: HWND) {
    with(|s| s.expected.retain(|&(x, _)| x != raw(hwnd)));
}

/// Still so: `member`, which wingspan hid, shown by someone else, or `hwnd` in front.
fn holds(by: By, hwnd: HWND, member: Hwnd) -> bool {
    match by {
        // Not `hwnd`: an owned window is hidden a moment after its owner.
        By::Uncloak => !is_shell_cloaked(handle(member)),
        // SAFETY: plain query.
        By::Foreground => hwnd == unsafe { GetForegroundWindow() },
    }
}

impl State {
    /// The window, or the owner it goes with, if wingspan hid it or is about to ([`By::finds`]): the one whose space a follow shows. One left shown behind a full screen counts as it comes in front.
    fn hid(&self, hwnd: HWND, by: By) -> Option<Hwnd> {
        let h = raw(hwnd);
        let waits = |h| self.retry.iter().any(|&(x, _)| x == h);
        let family = self.family_of(hwnd);
        let behind = self.layout.behind();
        let behind = |h| by == By::Foreground && behind.iter().any(|x| x.0 == h);
        [h, family]
            .into_iter()
            .find(|&h| by.finds(self.cloaked.contains(&h) || behind(h), waits(h)))
    }

    /// Whose space it goes with: itself if full screen (but its root owner on another screen, which hides it), the nearest full screen that owns it, else its root owner.
    fn family_of(&self, hwnd: HWND) -> Hwnd {
        let h = raw(hwnd);
        // SAFETY: plain query.
        let root = raw(unsafe { GetAncestor(hwnd, GA_ROOTOWNER) });
        if self.layout.full_screens().contains(&h) {
            let on = |h: Hwnd| self.layout.space_of(h).map(|x| x.0);
            return if on(root).is_none_or(|its| Some(its) == on(h)) {
                h
            } else {
                root
            };
        }
        self.full_over(h).unwrap_or(root)
    }

    /// Shown by the shell with its owner, not by the user: to be hidden again, a few times.
    fn shown_with_owner(&mut self, h: Hwnd) -> bool {
        let line: Vec<Hwnd> = [h].into_iter().chain(owner_chain(handle(h))).collect();
        if !self.layout.shows_with_owner(&line) {
            return false;
        }
        self.family.retain(|x| x.1.elapsed() < FAMILY_FOR);
        let at = self.family.iter().position(|x| x.0 == h);
        let at = at.unwrap_or_else(|| {
            self.family.push((h, Instant::now(), 0));
            self.family.len() - 1
        });
        self.family[at].2 += 1;
        self.family[at].2 <= FAMILY_TRIES
    }
}

/// Its owner, that one's owner and so on; the root alone misses the owner of a window without `WS_POPUP`.
fn owner_chain(hwnd: HWND) -> impl Iterator<Item = Hwnd> {
    // SAFETY: plain query; a stale handle has no owner.
    let up = |h: &HWND| unsafe { GetWindow(*h, GW_OWNER) }.ok();
    // Capped: the chain may change while it is walked.
    std::iter::successors(up(&hwnd), up)
        .take_while(|h| !h.is_invalid())
        .take(16)
        .map(raw)
}

/// Those on a space, nearest first.
pub(crate) fn listed_owners(hwnd: HWND) -> Vec<Hwnd> {
    owner_chain(hwnd)
        .filter(|&h| space_of(h).is_some())
        .collect()
}

/// The window to move for `hwnd` to go to another space, its family after it ([`expose::drop_moves`]).
pub(crate) fn moved_by(hwnd: Hwnd, to: &ScreenId) -> Hwnd {
    let Some((on, _)) = space_of(hwnd).filter(|_| !is_full(hwnd)) else {
        return hwnd;
    };
    // Not past a full screen: that one stays, and its own with it.
    let mut stop = false;
    let owners: Vec<(Hwnd, ScreenId)> = listed_owners(handle(hwnd))
        .into_iter()
        .take_while(|&h| !std::mem::replace(&mut stop, is_full(h)))
        .filter_map(|h| Some((h, space_of(h)?.0)))
        .collect();
    expose::drop_moves(hwnd, &on, to, &owners)
}

/// At its event: a window wingspan hid that someone else showed or brought in front; never wingspan's own uncloak.
pub(crate) fn wants_follow(hwnd: HWND, by: By) -> bool {
    let h = raw(hwnd);
    let hid = with(|s| {
        let shown = |of: &[(Hwnd, Instant)]| of.iter().any(|&(x, _)| x == h);
        // An uncloak wingspan stopped waiting for is its own too, made late.
        let ours = by == By::Uncloak && (shown(&s.expected) || shown(&s.doubtful));
        s.hid(hwnd, by).filter(|_| !ours)
    });
    let hid = hid.flatten().is_some_and(|member| holds(by, hwnd, member));
    // On its way to a full screen of its own: that space is shown, not the one it waits on.
    if !hid || crate::arrival::entering(hwnd) {
        return false;
    }
    // SAFETY: plain query.
    let in_front = hwnd == unsafe { GetForegroundWindow() };
    let frame = anim::class_of(hwnd) == STORE_FRAME_CLASS;
    let counts = by.counts(frame, in_front);
    if !counts {
        log!(
            "follow {} by={}: an app frame behind; not followed",
            id(h),
            by.word()
        );
    }
    counts
}

/// In its turn: shows the space of the window [`wants_follow`] found, focus on it; logged `follow`.
pub(crate) fn follow(hwnd: HWND, told: Causes) {
    // Looked at again: wingspan may have shown or hidden it meanwhile (no loop).
    let hid = |by| {
        let member = with(|s| s.hid(hwnd, by)).flatten();
        member.filter(|&member| holds(by, hwnd, member))
    };
    let Some(by) = told.first(|by| hid(by).is_some()) else {
        return;
    };
    let Some(member) = hid(by) else {
        return;
    };
    if is_away() {
        return;
    }
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    // The shell shows the owner of a full screen that comes in front: that one was picked.
    let picked = with(|s| {
        let h = s.family_of(front);
        let on = |h: Hwnd| s.layout.space_of(h).map(|x| x.0);
        let full = by == By::Uncloak && s.layout.full_screens().contains(&h) && on(h) == on(member);
        (full && owner_chain(handle(h)).any(|o| o == member)).then_some(h)
    });
    let member = picked.flatten().unwrap_or(member);
    let target = with(|s| {
        let mut expected: Vec<Hwnd> = s.expected.iter().map(|&(x, _)| x).collect();
        // An owner behind a full screen may have been shown with it just now: in front, it is the user's all the same.
        let behind = s.layout.behind();
        expected.retain(|&x| by == By::Uncloak || !behind.iter().any(|b| b.0 == x));
        crate::layout::follow(&s.layout, member, &expected)
    });
    let Some(Some((screen, space))) = target else {
        return;
    };
    // An owned window shown with its owner tells of the owner.
    let h = match by {
        By::Uncloak => member,
        By::Foreground => raw(hwnd),
    };
    // Ruling 4: the shell uncloaks the owner of a dialog that comes in front; the focus stays on the dialog.
    // SAFETY: plain query; a handle that is no window has no owner.
    let dialog = unsafe { GetWindow(front, GW_OWNER) }.is_ok_and(|owner| owner == handle(h))
        && crate::layout::stays(space_of(raw(front)).as_ref(), &screen, space);
    let just_hidden = with(|s| {
        let (hidden, at) = &s.just_hidden;
        hidden.contains(&h) && at.is_some_and(|at| at.elapsed() < LATE_SHOW)
    });
    let in_front = front == handle(h) || front == hwnd || dialog;
    let late = by.late(just_hidden == Some(true), in_front);
    let family = by.late(true, in_front) && with(|s| s.shown_with_owner(h)) == Some(true);
    if late || family {
        let who = if late {
            "a late Explorer showed it"
        } else {
            "shown with its owner"
        };
        log!("hide again {}: {who}", id(h));
        with(|s| s.cloaked.retain(|&x| x != h));
        cloak(h);
        return;
    }
    let focus = if in_front { raw(front) } else { h };
    let say = |focused: &Option<Result<Focused, String>>| {
        log!("follow {} by={}{}", id(h), by.word(), note(focused));
    };
    // Restored, Windows shows it over the old space already: no slide past it.
    let how = match with(|s| s.layout.was_minimized(member)) {
        Some(true) => How::Instant,
        _ => How::Slide,
    };
    let done = change(|l| l.show_picked(&screen, space)).and_then(|(before, change)| {
        apply_then(
            before,
            change,
            FocusRule::Window(focus),
            how,
            say,
            Slid::Here,
        )
    });
    match done {
        Ok(_) => wake(&screen),
        Err(e) => log!("follow {} by={}: {e:?}", id(h), by.word()),
    }
}

/// The spaces chords armed for what is true now (P17), the window in front noted; after every change and foreground event.
pub(crate) fn arm_keys() {
    // SAFETY: plain query.
    let foreground = raw(unsafe { GetForegroundWindow() });
    let Some(now) = with(|s| {
        s.note_used(foreground);
        // Its own full screen is its app's to end: Windows gets the chord.
        let full = |f: &Full| f.hwnd == foreground && f.back.is_some();
        armed(&s.layout, s.away, s.full.iter().any(full))
    }) else {
        return;
    };
    keys::arm(&[Chord::SpaceLeft], now.left);
    keys::arm(&[Chord::SpaceRight], now.right);
    keys::arm(
        &[Chord::LeaveFullScreen, Chord::KeepFullScreen],
        now.full_screen,
    );
    // Read last: a switch still to be made keeps the way back the hook opened.
    if keys::waits() || crate::watch::chord_waits() {
        keys::arm(&[Chord::SpaceLeft, Chord::SpaceRight], true);
    }
}

/// A spaces chord the hook took: logged `keys: <screen> left|right|leave|stay`, or `keys: pass`.
pub(crate) fn on_chord(chord: Chord) {
    let mut at = POINT::default();
    // SAFETY: plain queries; `at` outlives the call.
    let (pointer, foreground) =
        unsafe { (GetCursorPos(&mut at).map(|()| at), GetForegroundWindow()) };
    let under = pointer.ok().and_then(|p| screen_at(p.x, p.y));
    let full = is_full(raw(foreground)) && !is_own(raw(foreground));
    let can = with(|s| under.as_ref().map(|x| can_step(&s.layout, x)))
        .flatten()
        .unwrap_or_default();
    let done = match (key_do(chord, is_away(), can, full), under) {
        (KeyDo::Switch(step), Some(screen)) => {
            let way = if step == Step::Left { "left" } else { "right" };
            log!("keys: {} {way}", screen.0);
            with(|s| s.layout.neighbour(&screen, step))
                .flatten()
                .ok_or(SpacesError::NoSpace)
                .and_then(|space| {
                    let held = fill::in_move_size(foreground)
                        && show_held(raw(foreground), &screen, space).is_ok();
                    if held {
                        return Ok(());
                    }
                    show(&screen, space, How::Slide)
                })
        }
        (KeyDo::Leave, _) => {
            log!("keys: {} leave", screen_word(foreground));
            end_full_screen(foreground, Why::WinDown, How::Slide)
        }
        (KeyDo::Stay, _) => {
            log!("keys: {} stay", screen_word(foreground));
            Ok(())
        }
        (KeyDo::Switch(_) | KeyDo::Pass, _) => {
            log!("keys: pass");
            Ok(())
        }
    };
    if let Err(e) = done {
        log!("keys: {}: {e:?}", word(chord));
    }
    // The hook opened the way back ([`keys`]); no switch, no way back.
    arm_keys();
}

/// The window under the pointer all the while, so nothing slides over it; not to a full-screen space. One with an owner takes it along, as its card does.
fn show_held(h: Hwnd, screen: &ScreenId, space: SpaceId) -> Result<(), SpacesError> {
    let moved = moved_by(h, screen);
    let (before, change) = change(|l| l.show_with(moved, screen, space))?;
    apply(before, change, FocusRule::Keep, How::Instant)?;
    let with = if moved == h {
        String::new()
    } else {
        format!(" with its owner {}", id(moved))
    };
    if space_of(h) == Some((screen.clone(), space)) {
        log!("keys: {} taken along to space={}{with}", id(h), space.0);
    } else {
        log!("keys: {} not taken along: it stays with its owner", id(h));
    }
    Ok(())
}

/// A window's screen as the log names it.
fn screen_word(hwnd: HWND) -> String {
    space_of(raw(hwnd)).map_or_else(|| "?".to_owned(), |(screen, _)| screen.0)
}

/// A window shown, moved or seen for the first time: it joins a space, or follows its screen; nothing while away.
pub(crate) fn seen(hwnd: HWND) {
    if is_away() {
        return;
    }
    // Shown again by its app, its uncloak refused while it was hidden: in a shown space, or in none.
    if left_hidden().contains(&raw(hwnd)) {
        with(|s| {
            s.refused = None;
            s.set_timer(RETRY_TIMER, RETRY_EVERY);
        });
    }
    match with(|s| s.layout.space_of(raw(hwnd))) {
        Some(Some((screen, _))) => follow_screen(hwnd, &screen),
        Some(None) => {
            let kind = member(hwnd);
            if kind != Member::No {
                join(hwnd, kind, true);
            }
        }
        None => {}
    }
    note_stood(hwnd);
}

/// Where it stands on the screen it is listed on, and since when it is minimized: read before that screen can go.
fn note_stood(hwnd: HWND) {
    let h = raw(hwnd);
    let Some((listed, _)) = space_of(h) else {
        return;
    };
    let minimized = is_minimized(h);
    // SAFETY: plain query.
    let normal = !minimized && !is_full(h) && !unsafe { IsZoomed(hwnd) }.as_bool();
    // Already moved off a screen that went, it is still listed there: that place counts.
    let frame = (normal && screen_of(hwnd) == Some(listed))
        .then(|| fill::measure(hwnd))
        .flatten()
        .map(|(_, frame)| frame);
    with(|s| {
        let stood = s.stood.entry(h).or_default();
        stood.frame = frame.or(stood.frame);
        stood.minimized = minimized.then(|| stood.minimized.unwrap_or_else(Instant::now));
    });
}

/// Destroyed or hidden, it leaves its space; a full screen is watch's to end, one wingspan cloaked waits for its destroy.
pub(crate) fn gone(hwnd: HWND, destroyed: bool) {
    let h = raw(hwnd);
    let unlisted = with(|s| {
        if s.full.iter().any(|f| f.hwnd == h) || (!destroyed && s.cloaked.contains(&h)) {
            return false;
        }
        let listed = s.cloaked.contains(&h)
            || s.layout.hidden().contains(&h)
            || s.late.windows().any(|x| x == h);
        s.layout.remove_window(h);
        s.owners.retain(|&(owned, _)| owned != h);
        if !destroyed {
            return listed;
        }
        s.stood.remove(&h);
        s.went.iter_mut().for_each(|x| x.gone.forget(h));
        s.cloaked.retain(|&x| x != h);
        s.retry.retain(|&(x, _)| x != h);
        s.given_up.retain(|&x| x != h);
        s.expected.retain(|&(x, _)| x != h);
        s.family.retain(|x| x.0 != h);
        s.maximized.retain(|&(x, _)| x != h);
        s.doubtful.retain(|&(x, _)| x != h);
        s.late.gone(h);
        listed
    });
    // P29: off the journal at once; a reused pid would otherwise match it at the next replay.
    if unlisted == Some(true) {
        with(|s| {
            s.write_journal()
                .unwrap_or_else(|e| log!("spaces: journal: {e}"))
        });
    }
}

/// Rule 7: the windows open now and not yet known join the space shown on their screen (owned ones their owner's).
pub(crate) fn record_existing() {
    let members: Vec<(HWND, Member)> = top_level()
        .into_iter()
        .filter(|&h| space_of(raw(h)).is_none())
        .map(|h| (h, member(h)))
        .collect();
    let alone = members.iter().filter(|(_, m)| *m == Member::Alone);
    let owned = members
        .iter()
        .filter(|(_, m)| matches!(m, Member::Owned(..)));
    for &(hwnd, kind) in alone.chain(owned) {
        join(hwnd, kind, false);
        note_stood(hwnd);
    }
}

/// Every top-level window, top first.
pub(crate) fn top_level() -> Vec<HWND> {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only runs during this call, while `found` lives.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    found
}

unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the `Vec` that `top_level` passed in.
    unsafe { (*(found.0 as *mut Vec<HWND>)).push(hwnd) };
    TRUE
}

/// What a replay did.
pub(crate) struct Replayed {
    /// Windows uncloaked or unminimized.
    pub(crate) shown: usize,
    pub(crate) maximized: Vec<Hwnd>,
    /// Uncloaks the shell answered, of windows cloaked or not.
    pub(crate) answered: Vec<Hwnd>,
    /// Entries the shell would not uncloak yet (their maximize done, if any).
    pub(crate) rest: Vec<Entry>,
}

/// Windows still their pid's shown, full screens maximized back (P14, P16); wingspan's state untouched (the keeper's too).
pub(crate) fn replay(entries: &[Entry], shell: &mut Option<Shell>) -> Replayed {
    let mut done = Replayed {
        shown: 0,
        maximized: Vec::new(),
        answered: Vec::new(),
        rest: Vec::new(),
    };
    for e in entries {
        let hwnd = handle(e.hwnd);
        if pid_of(hwnd) != e.pid {
            continue;
        }
        // Asked for once: Windows may use the frame again. Never sized, nor kept if refused.
        let closed = closed_frame(hwnd);
        let (showed, refused) = match e.hidden {
            Some(Hidden::Cloak) => {
                // Not cloaked yet, a cloak wingspan stopped waiting for may be on its way: asked for all the same.
                let cloaked = is_shell_cloaked(hwnd);
                match set_cloak(shell, hwnd, false) {
                    Ok(()) => {
                        done.answered.push(e.hwnd);
                        (cloaked, false)
                    }
                    Err(refused) => (false, cloaked || no_answer(refused.code)),
                }
            }
            // SAFETY: plain call, posted to the window's thread.
            Some(Hidden::Minimize) => {
                let _ = unsafe { ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE) };
                (true, false)
            }
            None => (false, false),
        };
        done.shown += usize::from(showed);
        let mut full = e.full;
        if let Some(back) = e.full
            && !closed
            && let Ok(maximized) = fill::maximize_back(hwnd, back)
        {
            done.maximized.extend(maximized.then_some(e.hwnd));
            full = None;
        }
        if refused && !closed {
            done.rest.push(Entry { full, ..*e });
        }
    }
    done
}

/// Those of `entries` hidden by the shell now, their maximize aside.
pub(crate) fn still_cloaked(entries: &[Entry]) -> Vec<Entry> {
    let cloaked = |e: &&Entry| {
        let hwnd = handle(e.hwnd);
        let there = pid_of(hwnd) == e.pid && !closed_frame(hwnd);
        there && e.hidden == Some(Hidden::Cloak) && is_shell_cloaked(hwnd)
    };
    let found = entries.iter().filter(cloaked);
    found.map(|e| Entry { full: None, ..*e }).collect()
}

/// The journal's text (empty if there is none) and when it was written: a new wingspan's may read the same.
pub(crate) type Written = (String, Option<SystemTime>);

/// The journal now, and its entries.
pub(crate) fn journal_now() -> (Written, Vec<Entry>) {
    let path = journal_path();
    let at = fs::metadata(&path).and_then(|m| m.modified()).ok();
    let text = fs::read_to_string(path).unwrap_or_default();
    let entries = parse_journal(&text);
    ((text, at), entries)
}

/// The keeper's write: only while the journal is still the one it read (a wingspan started since owns it).
pub(crate) fn rewrite_journal(was: &Written, entries: &[Entry]) {
    if journal_now().0 == *was {
        write_journal(entries).unwrap_or_else(|e| log!("keeper: journal: {e}"));
    }
}

/// A crashed wingspan's journal, as the keeper would have shown it; emptied once its windows are known to stay shown.
pub(crate) fn replay_journal() {
    let (_, entries) = journal_now();
    let mut shell = with(|s| s.shell.take()).flatten();
    let done = replay(&entries, &mut shell);
    let now = Instant::now();
    let refused = refused(&done.rest);
    let old = with(|s| {
        s.maximized.extend(done.maximized.iter().map(|&h| (h, now)));
        // Still wingspan's to show: listed, and shown by the next `apply` the shell retry runs.
        s.cloaked.extend(&refused);
        // Perhaps not hidden yet, nor shown for good.
        s.doubtful.extend(refused.iter().map(|&h| (h, now)));
        for &h in refused.iter().chain(&done.answered) {
            s.late.unanswered(h);
        }
        for &h in &done.answered {
            s.late.shown(h, now);
        }
        if s.late.windows().next().is_some() {
            s.set_timer(RETRY_TIMER, RETRY_EVERY);
        }
        if !refused.is_empty() {
            s.restart = Some(now);
            s.gave_up = false;
            s.set_timer(SHELL_TIMER, SHELL_RETRY_EVERY);
        }
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"));
        std::mem::replace(&mut s.shell, shell)
    });
    drop(old);
    // Landed before the window events are hooked: rule 7 then sees them maximized (P14).
    wait_maximized(&done.maximized);
    if !entries.is_empty() {
        log!("start: journal: {} shown", done.shown);
    }
    if !refused.is_empty() {
        log!(
            "start: journal: the shell refused {}; tried again each second",
            refused.len()
        );
    }
    run_after_replay(&entries);
}

/// The cloaked windows a replay could not show yet.
fn refused(rest: &[Entry]) -> Vec<Hwnd> {
    rest.iter()
        .filter(|e| e.hidden == Some(Hidden::Cloak))
        .map(|e| e.hwnd)
        .collect()
}

/// The primary screen.
pub(crate) fn primary() -> Option<ScreenId> {
    with(|s| s.primary.clone())
}

/// Ruling 8: once the user `agreed`, old Windows desktops become spaces, then go; returns those left (0: winvd does not answer), `None` if the user must be asked first (nothing touched), `Err` if Explorer stopped answering: nothing hidden yet, but some windows may be on this desktop already.
pub(crate) fn migrate(agreed: bool) -> Result<Option<usize>, String> {
    let found = desktops::old_desktops();
    let here = desktops::current().ok();
    with(|s| s.desktop = here);
    let count = || desktops::api_ok().map_or(0, |n| n as usize);
    let skipped = |e: &str| {
        if explorer::silent() {
            return Err(e.to_owned());
        }
        log!("migrate: skipped: {e}");
        Ok(Some(count()))
    };
    let (old, at) = match found {
        Ok(found) => found,
        Err(e) => return skipped(&e),
    };
    if here.is_none() && explorer::silent() {
        return Err("current desktop: Explorer does not answer".to_owned());
    }
    let here = match (here, fold_step(old.len(), agreed)) {
        (Some(_), Fold::Ask) => return Ok(None),
        (Some(here), Fold::Go) => here,
        _ => return Ok(Some(old.len())),
    };
    let Some(ids) = with(|s| s.screens.iter().map(|x| x.id.clone()).collect::<Vec<_>>()) else {
        return Ok(Some(old.len()));
    };
    let folded = fold(&old, at, &ids);
    // Every winvd step that can skip comes before the first cloak: an error here hides nothing.
    let elsewhere = old.iter().enumerate().filter(|&(d, _)| d != at);
    for &(h, ..) in elsewhere.flat_map(|(_, desk)| &desk.windows) {
        if let Err(e) = desktops::move_here(handle(h), here) {
            return skipped(&e);
        }
    }
    // Hidden at once (journal, then cloak), so a folded-in window barely shows.
    let Some(before) = with(|s| std::mem::replace(&mut s.layout, folded.layout)) else {
        return Ok(Some(old.len()));
    };
    let all = Change {
        changed: ids,
        ..Change::default()
    };
    if let Err(e) = apply(before, all, FocusRule::Keep, How::Instant) {
        log!("migrate: skipped: {e:?}");
        return Ok(Some(old.len()));
    }
    // Covered while hidden; one not maximized after all, or refused, goes to the normal space it came from (P37).
    let mut full = Vec::new();
    let mut fell = Vec::new();
    for &h in &folded.full_screen {
        // SAFETY: plain query.
        let maximized = unsafe { IsZoomed(handle(h)) }.as_bool();
        match maximized.then(|| fill::cover_monitor(handle(h))) {
            Some(Ok(covered)) => full.push(Full {
                hwnd: h,
                back: Some(covered.back),
                entered: Instant::now(),
                done: Instant::now(),
                settled: false,
                landed: false,
                corrected: false,
                again: false,
                unfit: false,
            }),
            other => {
                if let Some(Err(e)) = other {
                    log!("migrate: {} stays normal: {e}", id(h));
                }
                fell.push(h);
            }
        }
    }
    with(|s| {
        s.full.extend(&full);
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"));
    });
    let mut landed = Vec::new();
    for h in fell {
        let had = space_of(h);
        let done = change(|l| l.end_full_screen(h, false)).and_then(|(before, change)| {
            apply(before, change, FocusRule::Keep, How::Instant).map(|_| ())
        });
        if let Err(e) = done {
            log!("migrate: {}: {e:?}", id(h));
        }
        landed.push((had, space_of(h)));
    }
    // Landed before rule 7 reads them: a cover seen as a restore would be a leave.
    wait_zoomed(
        &full.iter().map(|f| f.hwnd).collect::<Vec<_>>(),
        false,
        COVER_LANDS,
    );
    // P36: past the first cloak a winvd error is only logged; the windows are here, journalled and placed.
    let removed = desktops::remove_others(here);
    for (d, spaces) in folded.became.iter().enumerate() {
        let whose = if old[d].marked { "wingspan" } else { "yours" };
        for (screen, space) in spaces {
            let had = Some((screen.clone(), *space));
            let (screen, space) = landed
                .iter()
                .find(|(was, _)| *was == had)
                .and_then(|(_, now)| now.clone())
                .unwrap_or((screen.clone(), *space));
            log!(
                "migrate: desktop {} ({whose}) -> {} space {}",
                d + 1,
                screen.0,
                space.0
            );
        }
    }
    match removed {
        Ok(n) => {
            log!("migrate: removed {n} desktops");
            Ok(Some(1))
        }
        Err(e) => {
            log!("migrate: removed 0 desktops: {e}");
            Ok(Some(count()))
        }
    }
}

/// A cloak or uncloak event wingspan did not make may be a desktop switch: looked at once they stop.
pub(crate) fn cloak_changed(hwnd: HWND, cloaked: bool) {
    let h = raw(hwnd);
    with(|s| {
        let ours = if cloaked {
            s.cloaked.contains(&h)
        } else {
            s.expected.iter().any(|&(x, _)| x == h)
        };
        if !ours {
            s.set_timer(DESKTOP_TIMER, DESKTOP_DEBOUNCE);
        }
    });
}

/// A look at the Windows desktop: true if the user just went away or came back (then [`rescan`]).
pub(crate) fn check_desktop() -> bool {
    let Some((ours, away)) = with(|s| (s.desktop, s.away)) else {
        return false;
    };
    let now = desktops::current().ok();
    // Unknown at the start (winvd silent): the first one seen is ours.
    let Some(ours) = ours else {
        with(|s| s.desktop = now);
        return false;
    };
    let listed = now.is_none() || now == Some(ours) || desktops::exists(ours);
    let (mine, away_now) = away_after(ours, away, now, listed);
    with(|s| {
        s.desktop = Some(mine);
        s.away = away_now;
    });
    if mine != ours {
        log!("away: wingspan's Windows desktop was removed; the one shown is its own now");
    }
    if away_now != away {
        log!(
            "{}",
            if away_now {
                "away: on another Windows desktop"
            } else {
                "away: back"
            }
        );
        arm_keys();
    }
    mine != ours || away_now != away
}

/// Known windows now on another Windows desktop are let go (shown if wingspan hid them); back, new ones join.
pub(crate) fn rescan() {
    let Some((Some(ours), away)) = with(|s| (s.desktop, s.away)) else {
        return;
    };
    let known: Vec<Hwnd> = with(|s| {
        s.layout
            .strips()
            .iter()
            .flat_map(|x| x.spaces.iter().flat_map(|y| y.windows.iter().copied()))
            .collect()
    })
    .unwrap_or_default();
    for h in known {
        if desktops::is_on(handle(h), ours) == Some(false) {
            forget(h);
        }
    }
    if !away {
        look_around();
    }
}

/// On another Windows desktop now: out of the layout, shown if wingspan hid it, a full screen maximized back.
fn forget(h: Hwnd) {
    let full = with(|s| s.full.iter().find(|f| f.hwnd == h).copied()).flatten();
    if full.is_some() {
        run_before_leave(h);
    }
    let done = change(|l| match full {
        Some(_) => l.end_full_screen(h, true),
        None => {
            l.remove_window(h);
            Ok(Change::default())
        }
    });
    with(|s| {
        s.full.retain(|f| f.hwnd != h);
        s.owners.retain(|&(owned, _)| owned != h);
    });
    // The plan shows it: hidden by wingspan and on no space now.
    if let Err(e) = done.and_then(|(before, change)| {
        apply(before, change, FocusRule::Keep, How::Instant).map(|_| ())
    }) {
        log!("away: forget {}: {e:?}", id(h));
    }
    if let Some(back) = full.and_then(|f| f.back)
        && fill::maximize_back(handle(h), back) == Ok(true)
    {
        with(|s| s.maximized.push((h, Instant::now())));
    }
    log!("away: forgot {} (on another Windows desktop)", id(h));
}

fn taskbar() -> Option<(Hwnd, u32)> {
    // SAFETY: plain query with a static class name.
    let tray = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }.ok()?;
    Some((raw(tray), pid_of(tray)))
}

/// `TaskbarCreated`: a new taskbar is a new Explorer, whose cloaks know nothing of wingspan's.
pub(crate) fn on_taskbar_created() {
    let now = taskbar();
    // No taskbar (Explorer away; another app's broadcast): the one remembered stays.
    let restarted = with(|s| {
        let Some(now) = now else {
            return false;
        };
        s.taskbar.replace(now).is_some_and(|was| was != now)
    });
    if restarted == Some(true) {
        log!("shell: restarted; showing every window");
        after_shell_restart();
    }
}

/// One space per screen at once; what the new shell will not uncloak yet is tried again each second.
fn after_shell_restart() {
    let shell = Shell::connect().ok();
    let dead = with(|s| {
        s.restart = Some(Instant::now());
        s.gave_up = false;
        s.set_timer(SHELL_TIMER, SHELL_RETRY_EVERY);
        std::mem::replace(&mut s.shell, shell)
    });
    // The old Explorer's connection is released with no borrow held.
    drop(dead);
    show_all("shell restart");
    retry_shell(false);
}

/// Still cloaked by wingspan on a shown space.
fn still_hidden(s: &State) -> usize {
    let may_hide = s.layout.may_hide();
    let wrong = s.cloaked.iter().filter(|h| !may_hide.contains(h));
    wrong.count()
}

/// The shell hid a full screen that shows, with its owner shown too (its late answer to an older hide of that one): shown again.
fn show_with_owner() {
    if is_away() {
        return;
    }
    let hid = with(|s| {
        // Not one the user moved to another Windows desktop.
        let here = |h| {
            s.desktop
                .is_none_or(|d| desktops::is_on(handle(h), d) != Some(false))
        };
        let hid = |h| is_shell_cloaked(handle(h)) && !s.cloaked.contains(&h) && here(h);
        let mut found: Vec<Hwnd> = Vec::new();
        for (owner, h) in s.layout.needed() {
            if hid(h) && !is_shell_cloaked(handle(owner)) && !found.contains(&h) {
                found.push(h);
            }
        }
        // Refused, it is tried again as wingspan's own.
        s.cloaked.extend(&found);
        found
    });
    for h in hid.unwrap_or_default() {
        log!("hidden with its owner {}; shown again", id(h));
        uncloak(h);
    }
}

/// Quiet till the shell answers; then `apply` shows what wingspan still holds hidden on a shown space.
fn retry_shell(again: bool) {
    let Some(Some((since, connected))) = with(|s| s.restart.map(|r| (r, s.shell.is_some()))) else {
        return;
    };
    let fresh = (again && !connected)
        .then(Shell::connect)
        .and_then(Result::ok);
    let answers = connected || fresh.is_some();
    if fresh.is_some() {
        let old = with(|s| std::mem::replace(&mut s.shell, fresh));
        drop(old);
    }
    if again
        && answers
        && let Some(before) = with(|s| s.layout.clone())
        && let Err(e) = apply(before, Change::default(), FocusRule::Keep, How::Instant)
    {
        log!("shell: show again: {e:?}");
    }
    let Some((left, gave_up)) = with(|s| (still_hidden(s), s.gave_up)) else {
        return;
    };
    if left == 0 {
        with(|s| {
            s.restart = None;
            s.kill_timer(SHELL_TIMER);
        });
        log!(
            "shell: cloak answers again after {:.1} s",
            since.elapsed().as_secs_f32()
        );
    } else if !gave_up && since.elapsed() >= SHELL_RETRY_FOR {
        with(|s| {
            s.gave_up = true;
            s.set_timer(SHELL_TIMER, SHELL_RETRY_LATER);
        });
        log!(
            "shell: gave up on {left} after {} s; tried again every {} s",
            SHELL_RETRY_FOR.as_secs(),
            SHELL_RETRY_LATER.as_secs()
        );
    }
}

/// Explorer away, or its cloaks still being shown again: a maximize stays a maximize (rule 1 paused).
pub(crate) fn shell_down() -> bool {
    with(|s| s.restart.is_some() && !s.gave_up).unwrap_or(false) || taskbar().is_none()
}

/// The screens are read again 500 ms after the last call; `refit`: not just a work area, so every full screen is fitted then.
pub(crate) fn display_changed(refit: bool) {
    with(|s| {
        s.refit |= refit;
        s.changing.get_or_insert_with(Instant::now);
        s.set_timer(DISPLAY_TIMER, DISPLAY_DEBOUNCE);
    });
}

/// True if the timer is one of `spaces`'.
pub(crate) fn on_timer(timer: usize) -> bool {
    match timer {
        DISPLAY_TIMER => screens_changed(),
        RETRY_TIMER => retry_hides(),
        WAKE_TIMER => {
            with(|s| {
                s.kill_timer(WAKE_TIMER);
                s.waking.clear();
            });
            look_at_minimized();
        }
        SHELL_TIMER => retry_shell(true),
        DESKTOP_TIMER => {
            with(|s| s.kill_timer(DESKTOP_TIMER));
            if check_desktop() {
                rescan();
            }
            show_with_owner();
        }
        EXPECTED_TIMER => {
            with(|s| {
                s.expected.retain(|(_, at)| at.elapsed() < EXPECTED_FOR);
                if s.expected.is_empty() {
                    s.kill_timer(EXPECTED_TIMER);
                }
            });
        }
        _ => return false,
    }
    true
}

/// Ruling 15: a new screen gets a normal space; a gone one's windows join the primary's, its full screens end, and it is kept in mind ([`bring_back`]). Then every window is looked at where it stands.
fn screens_changed() {
    with(|s| s.kill_timer(DISPLAY_TIMER));
    let (screens, primary) = enumerate();
    if disconnected(&screens) {
        // Its screens come back with another display change.
        log!("spaces: the session is disconnected; its screens are kept");
        return;
    }
    let changing = with(|s| s.changing.take()).flatten();
    // SAFETY: plain query.
    let front = raw(unsafe { GetForegroundWindow() });
    let found = with(|s| {
        let ids: Vec<ScreenId> = screens.iter().map(|x| x.id.clone()).collect();
        s.primary = primary.or_else(|| ids.first().cloned())?;
        let before = s.layout.clone();
        let renamed = renamed(&s.screens, &screens);
        for (old, new) in &renamed {
            s.layout.rename_screen(old, new);
        }
        let now = places(&screens);
        let moved = std::mem::replace(&mut s.places, now) != s.places;
        // Back as they were by now: the title bars that came back meanwhile go again.
        let refit = std::mem::take(&mut s.refit) || moved;
        let devices = std::mem::replace(&mut s.devices, devices(&screens));
        let old = std::mem::replace(&mut s.screens, screens);
        let same = old == s.screens;
        let were = s.layout.clone();
        let (mut change, ended) = s.layout.set_screens(&ids, &s.primary.clone());
        let went = s.note_went(&were, &old, &devices);
        change
            .changed
            .extend(renamed.iter().map(|(_, new)| new.clone()));
        // The window in use stays in view, as when it is sent to a screen ([`Layout::arrive`]).
        if s.layout.hidden().contains(&front)
            && !before.hidden().contains(&front)
            && let Some((screen, space)) = s.layout.space_of(front)
            && let Ok(shown) = s.layout.show(&screen, space)
        {
            change.absorb(shown);
        }
        let (ended, kept): (Vec<Full>, _) = std::mem::take(&mut s.full)
            .into_iter()
            .partition(|f| ended.contains(&f.hwnd));
        s.full = kept;
        let count = (!same).then_some(ids.len());
        Some((before, change, ended, renamed, count, refit, went))
    });
    let Some(Some((before, change, ended, renamed, count, refit, went))) = found else {
        return;
    };
    for f in &ended {
        run_before_leave(f.hwnd);
        log!("leave {} reason=screen", id(f.hwnd));
    }
    for (old, new) in renamed {
        log!("spaces: screen {} is {} now", old.0, new.0);
    }
    if let Some(count) = count {
        log!("spaces: screens changed ({count} screens)");
        if let Err(e) = apply(before, change, FocusRule::Keep, How::Instant) {
            log!("spaces: screens changed: {e:?}");
        }
    }
    // Shown first, then sized: a window resized while hidden repaints late (m8-gates G3).
    for f in &ended {
        if let Some(back) = f.back {
            to_old_size(handle(f.hwnd), back);
        }
    }
    show_minimized(went, changing.unwrap_or_else(Instant::now), &ended);
    // Another work area alone leaves them as they are.
    if refit {
        fit_full_screens();
    }
    let Some(were) = with(|s| s.layout.clone()) else {
        return;
    };
    look_around();
    // Those Windows put on a third screen: not moved by the user.
    with(|s| {
        for x in &mut s.went {
            x.gone.follow(&were, &s.layout);
        }
    });
}

/// Windows minimizes what stood on a screen that goes; a Mac shows it on the one that is left, so it comes back there, not activated. What the user had minimized stays so; the `ended` full screens have their place already ([`to_old_size`]).
fn show_minimized(mut windows: Vec<Hwnd>, changing: Instant, ended: &[Full]) {
    windows.retain(|&h| is_minimized(h));
    with(|s| {
        let by_change = |x: &Stood| minimized_by_change(x.minimized, changing);
        windows.retain(|h| s.stood.get(h).is_some_and(by_change));
    });
    by_z_order(&mut windows);
    // The top one last, so it is on top again.
    for &h in windows.iter().rev() {
        // Its place may still be on the screen that went.
        if !ended.iter().any(|f| f.hwnd == h)
            && let Some(place) = fill::normal_place(handle(h))
        {
            to_old_size(handle(h), place);
        }
        log!("shown again {}: its screen went", id(h));
        // SAFETY: plain call, posted to the window's own thread.
        let _ = unsafe { ShowWindowAsync(handle(h), SW_SHOWNOACTIVATE) };
    }
}

/// The spaces of each screen that is back, by its device: their windows go where they stood on it, its full screens cover it again. One that cannot, or that the user moved to another space meanwhile, stays where it is, in view.
fn bring_back() {
    if shell_down() {
        return;
    }
    loop {
        let next = with(|s| {
            let mut went = s.went.iter().enumerate();
            let (at, screen) =
                went.find_map(|(i, x)| Some((i, s.screen(x.back.as_ref()?)?.clone())))?;
            let went = s.went.remove(at);
            let still = went.gone.still(&s.layout);
            Some((went, screen, still))
        });
        let Some(Some((went, screen, still))) = next else {
            return;
        };
        let here = stand_again(&went, &screen, still);
        let covered: Vec<(Hwnd, fill::Covered)> = went
            .gone
            .full_screens()
            .filter(|(_, h)| here.contains(h) && !went.own.contains(h))
            .filter_map(|(_, h)| Some((h, cover_again(h, &screen)?)))
            .collect();
        put_together(&went, &screen, &here, &covered);
    }
}

/// Moves them to where they stood on their screen, that is `screen` now; those that are on it by [`MAXIMIZE_LANDS`].
fn stand_again(went: &Went, screen: &Screen, still: Vec<Hwnd>) -> Vec<Hwnd> {
    let mut moves: Vec<(Hwnd, Bounds)> = Vec::new();
    for &h in &still {
        let hwnd = handle(h);
        let Some((_, on)) = fill::screen_of(hwnd).filter(|_| !fill::in_move_size(hwnd)) else {
            continue;
        };
        if is_minimized(h) {
            if let Some(place) = fill::normal_place(hwnd) {
                let to = carried(fill::to_screen(place), on, screen.work, false);
                let _ = fill::restore_to(hwnd, fill::to_workspace(to));
            }
            continue;
        }
        let stood = went.stood.iter().find(|x| x.0 == h);
        let from = stood.map(|x| (x.1, went.work));
        let from = from.or_else(|| Some((fill::measure(hwnd)?.1, on)));
        // SAFETY: plain queries.
        let (style, zoomed) = unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            (style, IsZoomed(hwnd).as_bool())
        };
        // Maximized, it is Windows' to bring back.
        if let Some((frame, work)) = from.filter(|_| !zoomed) {
            let to = carried(frame, work, screen.work, style & WS_THICKFRAME.0 != 0);
            moves.push((h, to));
        }
    }
    let on_it = |h: Hwnd| screen_of(handle(h)).as_ref() == Some(&screen.id);
    let there = |&(h, to): &(Hwnd, Bounds)| {
        fill::measure(handle(h)).is_some_and(|(_, frame)| within_a_pixel(frame, to))
    };
    // Twice: a window that comes to another scaling is resized by its app, so its size is right only once it is there.
    for _ in 0..2 {
        for &(h, to) in &moves {
            fill::move_frame(handle(h), to);
        }
        let started = Instant::now();
        while !moves.iter().all(there) && started.elapsed() < MAXIMIZE_LANDS {
            thread::sleep(Duration::from_millis(10));
        }
    }
    still.into_iter().filter(|&h| on_it(h)).collect()
}

/// Covers `screen` again, unless it may not be full screen now; `None`: left as it is.
fn cover_again(h: Hwnd, screen: &Screen) -> Option<fill::Covered> {
    let hwnd = handle(h);
    // SAFETY: plain query.
    let normal = !is_minimized(h) && !unsafe { IsZoomed(hwnd) }.as_bool();
    let (enabled, excluded) = crate::watch::enabled_and_excluded(hwnd);
    if !normal || !enabled || excluded {
        return None;
    }
    match fill::cover_monitor(hwnd) {
        Ok(covered) if covered.monitor == screen.monitor => Some(covered),
        Ok(covered) => {
            uncover(hwnd, &covered);
            None
        }
        Err(e) => {
            log!("enter failed {} at cover: {e}", id(h));
            None
        }
    }
}

/// The layout of [`bring_back`], in one change: the focus stays, and the window in use stays in view.
fn put_together(went: &Went, screen: &Screen, here: &[Hwnd], covered: &[(Hwnd, fill::Covered)]) {
    let full: Vec<Hwnd> = covered.iter().map(|x| x.0).collect();
    let now = Instant::now();
    with(|s| {
        s.full.extend(covered.iter().map(|&(hwnd, c)| Full {
            hwnd,
            back: Some(c.back),
            entered: now,
            done: now,
            settled: false,
            landed: false,
            corrected: false,
            again: false,
            unfit: false,
        }));
    });
    // SAFETY: plain query.
    let front = raw(unsafe { GetForegroundWindow() });
    let done = change(|l| {
        let was_hidden = l.hidden().contains(&front);
        let mut change = l.bring_back(&went.gone, &screen.id, here, &full)?;
        if l.hidden().contains(&front)
            && !was_hidden
            && let Some((on, space)) = l.space_of(front)
        {
            change.absorb(l.show(&on, space)?);
        }
        Ok(change)
    });
    let done = done.and_then(|(before, change)| {
        apply(before.clone(), change, FocusRule::Keep, How::Instant)?;
        Ok(before)
    });
    match done {
        Ok(before) => {
            with(|s| {
                for x in &mut s.went {
                    here.iter().for_each(|&h| x.gone.forget(h));
                    x.gone.follow(&before, &s.layout);
                }
            });
            log!(
                "spaces: {} is back with {} windows, {} full screen",
                screen.id.0,
                here.len(),
                full.len()
            );
            for (space, h) in went.gone.full_screens().filter(|x| full.contains(&x.1)) {
                let app = desktops::app_name(handle(h));
                log!(
                    "enter {} screen={} space={} app={app} back=screen",
                    id(h),
                    screen.id.0,
                    space.0
                );
            }
            if !full.is_empty() {
                crate::watch::look_at_leave();
            }
        }
        Err(e) => {
            log!("spaces: {} is back without its spaces: {e:?}", screen.id.0);
            with(|s| s.full.retain(|f| !full.contains(&f.hwnd)));
            for (h, c) in covered {
                uncover(handle(*h), c);
            }
        }
    }
}

/// A full screen that ended because its screen went: its old size, where Windows put it.
fn to_old_size(hwnd: HWND, back: Bounds) {
    let work = fill::screen_of(hwnd).map(|(_, work)| work);
    if is_minimized(raw(hwnd)) {
        // Its rects are its icon's now: where it restores to says where it is.
        if let (Some(now), Some(work)) = (fill::normal_place(hwnd), work) {
            let to = at_old_size(fill::to_screen(back), fill::to_screen(now), work);
            let _ = fill::restore_to(hwnd, fill::to_workspace(to));
        }
        return;
    }
    let old = fill::frame_of(hwnd, back);
    let now = fill::measure(hwnd).map(|(_, frame)| frame);
    if let (Some(old), Some(now), Some(work)) = (old, now, work) {
        fill::move_frame(hwnd, at_old_size(old, now, work));
    }
}

/// Every full screen on its screen as that is now.
fn fit_full_screens() {
    let full: Vec<Hwnd> = with(|s| s.full.iter().map(|f| f.hwnd).collect()).unwrap_or_default();
    for h in full {
        fit(handle(h));
    }
}

/// A full screen on its screen as that is now, and settled anew: a changed screen brought its title bar back. One still held by `titlebar` is that one's to place, a minimized one waits for [`awake`].
fn fit(hwnd: HWND) {
    let h = raw(hwnd);
    if is_own(h) {
        // Its app fits it; whether it still covers its screen is looked at.
        crate::watch::look_at_leave();
        return;
    }
    if is_minimized(h) {
        with(|s| {
            if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == h) {
                f.unfit = true;
            }
        });
        return;
    }
    // SAFETY: plain query.
    let normal = !unsafe { IsZoomed(hwnd) }.as_bool();
    let ours = normal && !geometry_owned(h) && !fill::in_move_size(hwnd);
    let (Some(FullView { monitor, .. }), Some((_, frame))) =
        (full_view(hwnd), fill::measure(hwnd).filter(|_| ours))
    else {
        return;
    };
    let off = !within_a_pixel(frame, monitor);
    let now = Instant::now();
    with(|s| {
        if let Some(f) = s.full.iter_mut().find(|f| f.hwnd == h) {
            (f.settled, f.landed, f.unfit) = (false, false, false);
            if off {
                // As if just entered.
                (f.entered, f.done) = (now, now);
                (f.again, f.corrected) = (false, false);
            }
        }
    });
    if off {
        fill::move_frame(hwnd, monitor);
        log!(
            "fit {} to={},{},{},{}",
            id(h),
            monitor.left,
            monitor.top,
            monitor.right,
            monitor.bottom
        );
    }
    crate::watch::look_at_leave();
}

/// Each window listed on the screen it stands on, and no screen left on a minimized full screen: an event that came while the screens were unknown, or while away, was dropped.
fn look_around() {
    if is_away() {
        return;
    }
    bring_back();
    record_existing();
    let listed: Vec<(Hwnd, ScreenId)> = with(|s| {
        let strips = s.layout.strips().iter();
        strips
            .flat_map(|x| x.spaces.iter().map(|y| (&x.screen, &y.windows)))
            .flat_map(|(screen, all)| all.iter().map(|&h| (h, screen.clone())))
            .collect()
    })
    .unwrap_or_default();
    for (h, screen) in listed {
        follow_screen(handle(h), &screen);
    }
    look_at_minimized();
}

/// The screens as last read, or not: until they are read again nobody knows what covers or stands where. Back as they were, a change not read yet has moved windows all the same.
pub(crate) fn screens_stale() -> bool {
    let screens = enumerate().0;
    let now = places(&screens);
    let (stale, waiting) = with(|s| {
        let waiting = s.timers.contains(&DISPLAY_TIMER);
        (s.refit || now != s.places, waiting)
    })
    .unwrap_or_default();
    // Disconnected, they are not read: the reconnect brings a display change of its own.
    if stale && !waiting && !disconnected(&screens) {
        display_changed(true);
    }
    stale
}

/// Each screen's monitor by its device interface name: the same one at the same connector, whatever number Windows gives the screen. One without a name is left out.
fn devices(screens: &[Screen]) -> Vec<(ScreenId, String)> {
    let device = |x: &Screen| {
        let adapter = HSTRING::from(x.id.0.as_str());
        let mut found = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        let mut index = 0;
        // SAFETY: plain query; the name and `found` outlive it. False past the last monitor.
        while unsafe {
            EnumDisplayDevicesW(&adapter, index, &mut found, EDD_GET_DEVICE_INTERFACE_NAME)
        }
        .as_bool()
        {
            if found.StateFlags & DISPLAY_DEVICE_ACTIVE != 0 {
                let name = found.DeviceID.split(|&c| c == 0).next().unwrap_or_default();
                return Some(String::from_utf16_lossy(name)).filter(|x| !x.is_empty());
            }
            index += 1;
        }
        None
    };
    let named = screens
        .iter()
        .filter_map(|x| Some((x.id.clone(), device(x)?)));
    named.collect()
}

/// Each screen's place and scaling: a change of either moves windows.
fn places(screens: &[Screen]) -> Vec<(ScreenId, Bounds, u32)> {
    let dpi = |b: Bounds| {
        let rect = RECT {
            left: b.left,
            top: b.top,
            right: b.right,
            bottom: b.bottom,
        };
        let (mut x, mut y) = (0u32, 0u32);
        // SAFETY: plain queries; the values outlive them. 0 if unknown.
        let _ = unsafe {
            let monitor = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
            GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)
        };
        x
    };
    screens
        .iter()
        .map(|x| (x.id.clone(), x.monitor, dpi(x.monitor)))
        .collect()
}

/// Failed uncloaks, then hides refused for a late view: those tried every 250 ms for a second, then left shown.
fn retry_hides() {
    // The timer comes again.
    if explorer::silent() {
        return;
    }
    // After a shell restart its show-all shows them.
    let skip = is_away() || with(|s| s.restart.is_some() && !s.gave_up).unwrap_or(true);
    if !skip {
        with(|s| {
            s.settle_doubts();
            s.settle_late();
        });
    }
    let stuck = if skip { Vec::new() } else { left_hidden() };
    let tried = stuck.len();
    let refused = stuck.into_iter().filter(|&h| !uncloak(h)).count();
    let freed = refused < tried;
    let refused = refused > 0;
    let Some(Some(due)) = with(|s| {
        let hidden = s.layout.hidden();
        s.retry
            .retain(|(h, _)| hidden.contains(h) && !s.cloaked.contains(h));
        if !refused {
            s.refused = None;
        }
        if s.retry.is_empty() {
            if !refused && s.doubtful.is_empty() && !s.late.waits() {
                s.kill_timer(RETRY_TIMER);
            }
            return Some(Vec::new());
        }
        // Journal first, as in `apply`: no hide it does not list.
        match s.write_journal() {
            Ok(()) => Some(s.retry.clone()),
            Err(e) => {
                log!("spaces: journal: {e}; hides put off");
                // Put off past their second, they are given up as if tried, so the timer stops.
                let late: Vec<Hwnd> = s
                    .retry
                    .iter()
                    .filter(|(_, since)| since.elapsed() >= RETRY_FOR)
                    .map(|&(h, _)| h)
                    .collect();
                for &h in &late {
                    log!("cloak failed {}: no journal after 1 s; left shown", id(h));
                }
                s.retry.retain(|(h, _)| !late.contains(h));
                s.given_up.extend(late);
                if s.retry.is_empty() && !refused && s.doubtful.is_empty() && !s.late.waits() {
                    s.kill_timer(RETRY_TIMER);
                }
                None
            }
        }
    }) else {
        return;
    };
    if due.is_empty() && !freed {
        return;
    }
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    let root = with(|s| s.family_of(front)).unwrap_or(raw(front));
    for (h, since) in due {
        if !with(|s| s.retry.iter().any(|&(x, _)| x == h)).unwrap_or(false) {
            // On the space a follow below has just shown.
            continue;
        }
        if (raw(front) == h || root == h) && !holds_focus(HELD.get(), is_away()) {
            // The user is in it, or in its dialog, by now.
            follow(front, Causes::of(By::Foreground));
        } else {
            cloak(h);
        }
        let still = with(|s| s.retry.iter().any(|&(x, _)| x == h)).unwrap_or(false);
        if still && since.elapsed() >= RETRY_FOR {
            with(|s| {
                s.retry.retain(|&(x, _)| x != h);
                s.given_up.push(h);
            });
            log!("cloak failed {}: no view after 1 s; left shown", id(h));
        }
    }
    with(|s| {
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"))
    });
}

/// How a window counts (P6, Alt+Tab's rule): its traits read here, judged by [`classify`].
fn member(hwnd: HWND) -> Member {
    member_of(hwnd, false)
}

/// It counts alone; `elsewhere`: on another Windows desktop, whose shell cloak hides it.
pub(crate) fn counted(hwnd: HWND, elsewhere: bool) -> bool {
    member_of(hwnd, elsewhere) == Member::Alone
}

/// Zero-sized: nothing to see, so on no space; never cloaked, or the shell would hide what it owns with it.
pub(crate) fn empty(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    let known = unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok();
    known && (rect.right <= rect.left || rect.bottom <= rect.top)
}

/// A Store app's frame that Windows keeps, cloaked, after the app has closed: nothing to show.
fn closed_frame(hwnd: HWND) -> bool {
    empty(hwnd) && anim::class_of(hwnd) == STORE_FRAME_CLASS
}

/// Visible and not empty: an owner to go by.
fn real(h: &Hwnd) -> bool {
    // SAFETY: plain query; a stale handle answers no.
    unsafe { IsWindowVisible(handle(*h)) }.as_bool() && !empty(handle(*h))
}

/// Its owners to go by, nearest first; none: it stands alone, also behind a hidden or empty one. Any thread may ask.
pub(crate) fn real_owners(hwnd: HWND) -> impl Iterator<Item = Hwnd> {
    owner_chain(hwnd).filter(real)
}

/// [`member`]; `elsewhere`, a shell cloak is the other desktop's, not a reason to leave it out.
fn member_of(hwnd: HWND, elsewhere: bool) -> Member {
    let ours = |h: HWND| with(|s| s.cloaked.contains(&raw(h))).unwrap_or(false);
    let other_cloak = |h: HWND| anim::cloaked(h) && !(elsewhere && is_shell_cloaked(h));
    // SAFETY: plain queries; a stale handle just answers no.
    unsafe {
        let pid = pid_of(hwnd);
        let candidate = GetAncestor(hwnd, GA_ROOT) == hwnd
            && IsWindowVisible(hwnd).as_bool()
            && pid != 0
            && pid != GetCurrentProcessId()
            && !empty(hwnd)
            // The desktop, and the shell's own surfaces (Start, search) hosted in top-level core windows.
            && hwnd != GetShellWindow()
            && anim::class_of(hwnd) != "Windows.UI.Core.CoreWindow";
        if !candidate {
            return Member::No;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        let root = GetAncestor(hwnd, GA_ROOTOWNER);
        // Behind an empty root (an old Delphi app's) a window's owner is the last real one.
        let full = with(|s| s.full_over(raw(hwnd))).flatten();
        let owner = (owned && root != hwnd).then(|| match full.unwrap_or(raw(root)) {
            root if empty(handle(root)) => real_owners(hwnd).last().unwrap_or(root),
            root => root,
        });
        classify(Traits {
            candidate,
            cloaked_by_other: other_cloak(hwnd)
                && !ours(hwnd)
                && !owner.is_some_and(|o| ours(handle(o))),
            app_window: ex & WS_EX_APPWINDOW.0 != 0,
            no_activate: ex & WS_EX_NOACTIVATE.0 != 0,
            tool_window: ex & WS_EX_TOOLWINDOW.0 != 0,
            owner,
            owner_visible: owner.as_ref().is_some_and(real),
        })
    }
}

/// Joins a space: hooks first on a live first sight, then the space shown on its screen (or its owner's).
fn join(hwnd: HWND, kind: Member, live: bool) {
    let h = raw(hwnd);
    let Some(screen) = screen_of(hwnd) else {
        return;
    };
    let owner_known = matches!(kind, Member::Owned(root, _) if space_of(root).is_some());
    match place(kind, owner_known) {
        Place::Nowhere => return,
        // P19: an owned window follows its owner, with no `arrival`.
        Place::Owner(root) => {
            // SAFETY: plain query.
            if live && hwnd == unsafe { GetForegroundWindow() } {
                show_asking(hwnd, root, &screen);
            }
            let owned = |l: &mut Layout| l.add_owned(h, root).then(Change::default);
            match change(|l| owned(l).ok_or(SpacesError::NoWindow)) {
                Ok((before, change)) => {
                    with(|s| s.owners.push((h, root)));
                    match apply(before, change, FocusRule::Keep, How::Instant) {
                        // In front only since: the focus was taken off it, and its own event finds it behind.
                        Ok(done) if live && done.focused.is_some() => {
                            show_asking(hwnd, root, &screen);
                        }
                        Ok(_) => {}
                        Err(e) => log!("spaces: {} joins its owner: {e:?}", id(h)),
                    }
                }
                Err(e) => log!("spaces: {} joins its owner: {e:?}", id(h)),
            }
            return;
        }
        Place::Alone => {}
    }
    // P19: a window found at start is not new, so it gets no `arrival`.
    let arrival = if live {
        arrival(h, &screen)
    } else {
        Arrival::Join
    };
    // SAFETY: plain query.
    let front = raw(unsafe { GetForegroundWindow() });
    with(|s| {
        s.layout.add_window(h, &screen);
        // A new window's own foreground event came before it was on a space.
        s.note_used(front);
    });
    let done = match arrival {
        Arrival::Join => Ok(()),
        Arrival::To(screen, space) => move_to(h, &screen, space).map(|done| {
            // In front only since the hook looked: the focus was taken off it, and its own event finds it behind.
            if done.focused.is_some() && !crate::arrival::entering(hwnd) {
                show_for(h, &screen, space, "arrival");
            }
        }),
        Arrival::FullScreen => enter(hwnd, How::Slide, Instant::now()).map(|_| ()),
    };
    if let Err(e) = done {
        log!("spaces: {} on arrival: {e:?}", id(h));
    }
}

/// Ruling 4: a dialog that came in front shows its owner's space, not hidden with it; same screen only.
fn show_asking(hwnd: HWND, root: Hwnd, on: &ScreenId) {
    if holds_focus(HELD.get(), is_away()) || covers_screen(hwnd) {
        return;
    }
    let Some((screen, space)) = space_of(root) else {
        return;
    };
    if &screen != on || shown(&screen) == Some(space) {
        return;
    }
    show_for(raw(hwnd), &screen, space, "dialog");
}

/// That space, the focus on `h`; logged `follow … by=<by>`.
fn show_for(h: Hwnd, screen: &ScreenId, space: SpaceId, by: &str) {
    let say = |focused: &Option<Result<Focused, String>>| {
        log!("follow {} by={by}{}", id(h), note(focused));
    };
    let done = change(|l| l.show(screen, space)).and_then(|(before, change)| {
        let rule = FocusRule::Window(h);
        apply_then(before, change, rule, How::Slide, say, Slid::Here)
    });
    match done {
        Ok(_) => wake(screen),
        Err(e) => log!("follow {} by={by}: {e:?}", id(h)),
    }
}

/// Maximized, or its frame covers its monitor.
fn covers_screen(hwnd: HWND) -> bool {
    // SAFETY: plain query.
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    let covered = || {
        let ((_, frame), (monitor, _)) = (fill::measure(hwnd)?, fill::screen_of(hwnd)?);
        Some(covers(frame, monitor))
    };
    zoomed || covered().unwrap_or(false)
}

/// A window (not full screen) now on another screen is listed there ([`Layout::arrive`]).
fn follow_screen(hwnd: HWND, known: &ScreenId) {
    let h = raw(hwnd);
    let Some(now) = screen_of(hwnd) else {
        return;
    };
    if &now == known || is_full(h) {
        return;
    }
    let with_owner = with(|s| {
        let mut owners = s.owners.iter().filter(|x| x.0 == h);
        owners.any(|&(_, root)| s.layout.space_of(root).is_some())
    });
    // Held over a full screen, it is looked at once let go (`EVENT_SYSTEM_MOVESIZEEND`).
    let later = fullscreen_shown(&now).is_some() && fill::in_move_size(hwnd);
    // SAFETY: plain query.
    let in_front = hwnd == unsafe { GetForegroundWindow() };
    if with_owner == Some(false)
        && !later
        && !screens_stale()
        && let Ok((before, change)) = change(|l| l.arrive(h, &now, in_front))
        && let Err(e) = apply(before, change, FocusRule::Keep, How::Instant)
    {
        log!("spaces: {} to {}: {e:?}", id(h), now.0);
    }
}

/// By the work areas' offset, kept inside the new one and cut to it if larger; posted, never waits.
fn move_across(hwnd: HWND, from: &ScreenId, to: &ScreenId) {
    let works = with(|s| Some((s.screen(from)?.work, s.screen(to)?.work))).flatten();
    let (Some((old, new)), Some((window, frame))) = (works, fill::measure(hwnd)) else {
        return;
    };
    // SAFETY: plain query.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let to = carried(frame, old, new, style & WS_THICKFRAME.0 != 0);
    let at = frame_to_window(to, window, frame);
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    if (at.right - at.left, at.bottom - at.top)
        == (window.right - window.left, window.bottom - window.top)
    {
        flags |= SWP_NOSIZE;
    }
    let place = |at: Bounds| {
        let (width, height) = (at.right - at.left, at.bottom - at.top);
        // SAFETY: plain call, posted to the window's thread.
        unsafe { SetWindowPos(hwnd, HWND::default(), at.left, at.top, width, height, flags) }
    };
    let _ = fill::in_its_pixels(hwnd, at, place).unwrap_or_else(|| place(at));
}

/// Show-all's maximizes may take the foreground: once they landed (or 300 ms) it goes back.
fn put_foreground_back(foreground: HWND, maximized: &[Hwnd]) {
    if maximized.is_empty() {
        return;
    }
    wait_maximized(maximized);
    // SAFETY: plain queries.
    let (now, there) = unsafe { (GetForegroundWindow(), IsWindow(foreground).as_bool()) };
    if now != foreground && there {
        let _ = focus(foreground, Instant::now());
    }
}

/// Till its posted put-back has landed (or it is gone), at most [`MAXIMIZE_LANDS`].
fn wait_restored(hwnd: HWND) {
    let started = Instant::now();
    // SAFETY: plain queries.
    while unsafe { IsWindow(hwnd).as_bool() && IsZoomed(hwnd).as_bool() }
        && started.elapsed() < MAXIMIZE_LANDS
    {
        thread::sleep(Duration::from_millis(10));
    }
}

/// Till every maximize posted has landed (or the window is gone), at most [`MAXIMIZE_LANDS`].
fn wait_maximized(windows: &[Hwnd]) {
    wait_zoomed(windows, true, MAXIMIZE_LANDS);
}

/// Till every window is maximized (`zoomed`) or not, or gone, at most `limit`.
fn wait_zoomed(windows: &[Hwnd], zoomed: bool, limit: Duration) {
    let started = Instant::now();
    // SAFETY: plain queries.
    let landed = || {
        windows.iter().all(|&h| unsafe {
            !IsWindow(handle(h)).as_bool() || IsZoomed(handle(h)).as_bool() == zoomed
        })
    };
    while !landed() && started.elapsed() < limit {
        thread::sleep(Duration::from_millis(10));
    }
}

/// `%LOCALAPPDATA%\wingspan\cloaked.txt`; without `LOCALAPPDATA` the temp folder stands in.
fn journal_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("wingspan")
        .join("cloaked.txt")
}

/// Replaced whole: a temp file, then a rename over the journal; with nothing to list, removed.
fn write_journal(entries: &[Entry]) -> Result<(), String> {
    let path = journal_path();
    // Its folder is the installed copy's too, which an update wants to leave holding only the exe.
    if entries.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {e}", path.display()))
            }
            _ => Ok(()),
        };
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    let temp = path.with_file_name("cloaked.txt.tmp");
    fs::write(&temp, journal_text(entries)).map_err(|e| format!("{}: {e}", temp.display()))?;
    fs::rename(&temp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives it.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// The screen a window is on, if wingspan knows that screen.
pub(crate) fn screen_of(hwnd: HWND) -> Option<ScreenId> {
    // SAFETY: plain query.
    known(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

fn known(monitor: HMONITOR) -> Option<ScreenId> {
    let device = screen_info(monitor)?.0.id;
    with(|s| s.screens.iter().any(|x| x.id == device).then_some(device)).flatten()
}

/// Every screen, left to right, and the primary.
fn enumerate() -> (Vec<Screen>, Option<ScreenId>) {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the `Vec` passed below, alive during the call.
        unsafe { (*(found.0 as *mut Vec<HMONITOR>)).push(monitor) };
        TRUE
    }
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: `add` only runs during this call, while `monitors` lives.
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(add),
            LPARAM(&mut monitors as *mut Vec<HMONITOR> as isize),
        )
    };
    let mut screens: Vec<(Screen, bool)> = monitors.into_iter().filter_map(screen_info).collect();
    screens.sort_by_key(|(x, _)| (x.monitor.left, x.monitor.top));
    let primary = screens.iter().find(|(_, p)| *p).map(|(x, _)| x.id.clone());
    (screens.into_iter().map(|(x, _)| x).collect(), primary)
}

/// A monitor as a screen, and whether it is the primary.
fn screen_info(monitor: HMONITOR) -> Option<(Screen, bool)> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: MONITORINFOEXW begins with MONITORINFO; `cbSize` tells Windows which it is.
    let found = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool();
    let end = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let bounds = |r: RECT| Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    found.then(|| {
        (
            Screen {
                id: ScreenId(String::from_utf16_lossy(&info.szDevice[..end])),
                monitor: bounds(info.monitorInfo.rcMonitor),
                work: bounds(info.monitorInfo.rcWork),
            },
            info.monitorInfo.dwFlags & 1 != 0,
        )
    })
}

/// Each ask follows an empty mouse event: Windows gives the foreground to the last input's sender.
pub(crate) fn focus(hwnd: HWND, since: Instant) -> Result<Focused, String> {
    let mut requests = Vec::new();
    loop {
        // SAFETY: plain queries; a window that hides a moment (Explorer restoring) still counts (R22).
        let (foreground, there) = unsafe { (GetForegroundWindow(), IsWindow(hwnd).as_bool()) };
        if foreground == hwnd {
            return Ok(Focused {
                granted: true,
                requests,
            });
        }
        if !there {
            return Err("the window is gone".to_owned());
        }
        let elapsed = since.elapsed();
        if !may_request_focus(requests.len() as u32, elapsed) {
            return Ok(Focused {
                granted: false,
                requests,
            });
        }
        let mut granted = false;
        for step in ask_steps(requests.len() as u32) {
            // SAFETY: plain calls; a refusal leaves the foreground as it was.
            unsafe {
                match step {
                    FocusStep::Unlock => {
                        let empty = INPUT {
                            r#type: INPUT_MOUSE,
                            ..Default::default()
                        };
                        SendInput(&[empty], size_of::<INPUT>() as i32);
                    }
                    FocusStep::Ask => granted = SetForegroundWindow(hwnd).as_bool(),
                }
            }
        }
        requests.push(elapsed);
        if granted {
            return Ok(Focused {
                granted: true,
                requests,
            });
        }
        thread::sleep(FOCUS_GAP);
    }
}

/// What [`focus`] ended with, when the window was still there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Focused {
    granted: bool,
    /// When wingspan asked for it.
    requests: Vec<Duration>,
}

impl Focused {
    /// Log tail: empty if in front unasked, else whether asking worked and when each request went out.
    pub(crate) fn note(&self) -> String {
        if self.granted && self.requests.is_empty() {
            return String::new();
        }
        let outcome = if self.granted { "asked" } else { "not_granted" };
        let at: Vec<String> = self
            .requests
            .iter()
            .map(|d| d.as_millis().to_string())
            .collect();
        format!(" focus={outcome} requests_ms={}", at.join(","))
    }
}

fn note(focused: &Option<Result<Focused, String>>) -> String {
    match focused {
        Some(Ok(f)) => f.note(),
        Some(Err(e)) => format!(" focus_lost={}", e.replace(' ', "_")),
        None => String::new(),
    }
}
