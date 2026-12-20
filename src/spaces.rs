//! The `spaces` contract: each screen's own ordered list of spaces, shown and hidden with the shell's cloak.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_HWNDNEXT, GW_OWNER, GWL_EXSTYLE, GetAncestor,
    GetCursorPos, GetForegroundWindow, GetShellWindow, GetTopWindow, GetWindow, GetWindowLongPtrW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, IsZoomed, KillTimer, SW_SHOWNOACTIVATE,
    SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

pub use crate::layout::{
    Arrival, Entry, How, Hwnd, Kind, Screen, ScreenId, Space, SpaceId, SpacesError, SpacesEvent,
};

use crate::anim;
use crate::cloak::{Failed, Shell, is_shell_cloaked};
use crate::decide::{
    Bounds, after_moved_off, at_old_size, may_request_focus, shell_gone, view_late,
};
use crate::desktops;
use crate::fill;
use crate::hooks::Registry;
use crate::keys;
use crate::layout::{
    Aim, Change, FocusRule, Hidden, KeyDo, Layout, Member, Place, Step, Traits, aim, armed,
    can_step, classify, journal_text, key_do, parse_journal, place,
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
const DISPLAY_TIMER: usize = 30;
/// Hides the shell refused because a new window's view came late, tried again.
const RETRY_TIMER: usize = 31;
/// Uncloaks wingspan made, forgotten when their event never came.
const EXPECTED_TIMER: usize = 32;

const DISPLAY_DEBOUNCE: Duration = Duration::from_millis(500);
/// Measured on the VM: a new window's view comes up to ~350 ms late (m8-gates G1).
const RETRY_EVERY: Duration = Duration::from_millis(250);
const RETRY_FOR: Duration = Duration::from_secs(1);
const EXPECTED_FOR: Duration = Duration::from_secs(1);
/// A maximize wingspan made ([`maximized_by_wingspan`]) is no maximize by hand for this long.
const MAXIMIZED_FOR: Duration = Duration::from_secs(2);
/// How long show-all and the replay wait for the maximizes they posted.
const MAXIMIZE_LANDS: Duration = Duration::from_millis(300);
/// The pause between two focus requests.
const FOCUS_GAP: Duration = Duration::from_millis(20);

/// A window on a full-screen space of its own.
#[derive(Debug, Clone, Copy)]
struct Full {
    hwnd: Hwnd,
    /// Its old place (`rcNormalPosition`, workspace coordinates).
    back: Bounds,
    entered: Instant,
    /// Its frame was seen covering its monitor and wingspan stopped placing it.
    settled: bool,
    /// The one correcting move after the cover was made.
    corrected: bool,
}

struct State {
    window: HWND,
    layout: Layout,
    shell: Option<Shell>,
    /// Left to right.
    screens: Vec<Screen>,
    primary: ScreenId,
    full: Vec<Full>,
    /// Hidden by wingspan and not shown since: the only windows it ever uncloaks.
    cloaked: Vec<Hwnd>,
    /// Hides refused for a late view, with when the first was refused.
    retry: Vec<(Hwnd, Instant)>,
    /// Hides given up on: they stay shown on their hidden space till it is shown.
    given_up: Vec<Hwnd>,
    /// Uncloaks wingspan is making.
    expected: Vec<(Hwnd, Instant)>,
    /// Owned windows and their root owners: they go where the owner goes.
    owners: Vec<(Hwnd, Hwnd)>,
    /// When wingspan maximized each window back ([`maximized_by_wingspan`]).
    maximized: Vec<(Hwnd, Instant)>,
    hides: u32,
    /// The counts the journal had when last logged.
    journaled: (usize, usize),
    /// `WINGSPAN_TEST_DIE_AFTER_CLOAK`: abort right after this many hides (the crash tests).
    die_after: Option<u32>,
    timers: Vec<usize>,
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
    let die_after = std::env::var("WINGSPAN_TEST_DIE_AFTER_CLOAK")
        .ok()
        .and_then(|v| v.parse().ok());
    STATE.set(Some(State {
        window,
        layout: Layout::new(&ids),
        shell: Some(shell),
        screens,
        primary,
        full: Vec::new(),
        cloaked: Vec::new(),
        retry: Vec::new(),
        given_up: Vec::new(),
        expected: Vec::new(),
        owners: Vec::new(),
        maximized: Vec::new(),
        hides: 0,
        journaled: (0, 0),
        die_after,
        timers: Vec::new(),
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
    false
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
    }
}

/// Shows a space on its screen; `How::Instant` leaves the foreground alone unless the foreground
/// window would be hidden; `How::Slide` focuses the target space's top window.
pub fn show(screen: &ScreenId, space: SpaceId, how: How) -> Result<(), SpacesError> {
    let (before, change) = change(|l| l.show(screen, space))?;
    let rule = match how {
        How::Slide => FocusRule::Top,
        How::Instant => FocusRule::Keep,
    };
    apply(before, change, rule, how).map(|_| ())
}

/// To a normal space; across screens the window is moved by the work areas' offset, clamped.
pub fn move_window(hwnd: Hwnd, screen: &ScreenId, space: SpaceId) -> Result<(), SpacesError> {
    let from = space_of(hwnd).ok_or(SpacesError::NoWindow)?.0;
    let (before, change) = change(|l| l.move_window(hwnd, screen, space))?;
    if &from != screen {
        move_across(handle(hwnd), &from, screen);
    }
    apply(before, change, FocusRule::Keep, How::Instant).map(|_| ())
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

/// Full screen on its own space right of the one shown; maximized or not (old place = its restore rect, else its rect).
pub fn enter_full_screen(hwnd: Hwnd, how: How) -> Result<SpaceId, SpacesError> {
    enter(handle(hwnd), how, Instant::now())
}

/// Old place, back to the space it came from (M11's title bar button, `Win+↓`).
pub fn leave_full_screen(hwnd: Hwnd, _how: How) -> Result<(), SpacesError> {
    end_full_screen(handle(hwnd), Why::Toggle).map(|_| ())
}

/// Uncloak everything, full-screen windows maximized with their old place, one space per screen;
/// `why` is one of `"quit"`, `"menu"`, `"session end"`, `"shell restart"`, `"update"`.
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
        let ended: Vec<(Hwnd, Bounds)> = ended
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
    for &(h, back) in &ended {
        // Shown first, then sized: a window resized while hidden repaints late (m8-gates G3).
        match fill::maximize_back(handle(h), back) {
            Ok(()) => log!("leave {} reason=show-all", id(h)),
            Err(e) => log!("leave {} reason=show-all: {e}", id(h)),
        }
    }
    with(|s| {
        s.full.clear();
        s.maximized.extend(ended.iter().map(|&(h, _)| (h, now)));
        s.write_journal()
            .unwrap_or_else(|e| log!("spaces: journal: {e}"));
    });
    put_foreground_back(foreground, &ended);
    arm_keys();
    log!("show all: {why}: {shown} shown, {} maximized", ended.len());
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
    apply_then(before, change, rule, how, |_| {})
}

/// As `apply`, with `first` logged before the `space shown` lines.
fn apply_then(
    before: Layout,
    change: Change,
    rule: FocusRule,
    how: How,
    first: impl FnOnce(&Option<Result<Focused, String>>),
) -> Result<Applied, SpacesError> {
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
    .ok_or(SpacesError::NotReady)?;
    let (hide, show) = match plan {
        Ok(plan) => plan,
        Err(e) => {
            log!("spaces: journal: {e}; nothing changed");
            return Err(SpacesError::Refused(format!("journal: {e}")));
        }
    };
    let mut hide = hide;
    by_z_order(&mut hide);
    let shown = show.iter().filter(|&&h| uncloak(h)).count();
    let focused = move_focus(rule, &change, &hide);
    for &h in &hide {
        cloak(h);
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

impl State {
    /// Owned windows join their root owner's space, wherever it went.
    fn carry_owned(&mut self) {
        let full = self.layout.full_screens();
        for (owned, root) in self.owners.clone() {
            let (now, owner) = (self.layout.space_of(owned), self.layout.space_of(root));
            if owner.is_some() && now.is_some() && now != owner && !full.contains(&owned) {
                self.layout.remove_window(owned);
                self.layout.add_owned(owned, root);
            }
        }
    }

    /// What to hide (on a hidden space, not hidden yet) and to show (hidden by wingspan, shown now).
    fn plan(&mut self) -> (Vec<Hwnd>, Vec<Hwnd>) {
        let hidden = self.layout.hidden();
        self.given_up.retain(|h| hidden.contains(h));
        self.retry.retain(|(h, _)| hidden.contains(h));
        let hide = hidden
            .iter()
            .copied()
            .filter(|h| !self.cloaked.contains(h) && !self.given_up.contains(h))
            .collect();
        let show = self
            .cloaked
            .iter()
            .copied()
            .filter(|h| !hidden.contains(h))
            .collect();
        (hide, show)
    }

    /// Every window hidden by wingspan or about to be, and every full screen with its old place.
    fn entries(&self) -> Vec<Entry> {
        let mut hidden = self.cloaked.clone();
        for h in self.layout.hidden() {
            if !hidden.contains(&h) {
                hidden.push(h);
            }
        }
        let back = |h: Hwnd| self.full.iter().find(|f| f.hwnd == h).map(|f| f.back);
        let shown_full = self.full.iter().filter(|f| !hidden.contains(&f.hwnd));
        let mut entries: Vec<Entry> = hidden
            .iter()
            .map(|&h| (h, Some(Hidden::Cloak)))
            .chain(shown_full.map(|f| (f.hwnd, None)))
            .map(|(h, state)| Entry {
                hwnd: h,
                pid: pid_of(handle(h)),
                hidden: state,
                full: back(h),
            })
            .collect();
        entries.retain(|e| e.pid != 0);
        entries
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

    /// Connects again once if the shell went away (Explorer restarted).
    fn set_cloak(&mut self, h: Hwnd, hidden: bool) -> Result<(), Failed> {
        let refused = |text: String| Failed { code: 0, text };
        let shell = match self.shell.take() {
            Some(shell) => shell,
            None => Shell::connect().map_err(refused)?,
        };
        let mut done = shell.set_cloak(handle(h), hidden);
        let shell = match &done {
            Err(e) if shell_gone(e.code) => {
                let again = Shell::connect().map_err(refused)?;
                done = again.set_cloak(handle(h), hidden);
                again
            }
            _ => shell,
        };
        self.shell = Some(shell);
        done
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

/// True if shown; a window gone meanwhile is forgotten.
fn uncloak(h: Hwnd) -> bool {
    let done = with(|s| {
        // SAFETY: plain query.
        if !unsafe { IsWindow(handle(h)) }.as_bool() {
            s.cloaked.retain(|&x| x != h);
            return None;
        }
        let done = s.set_cloak(h, false);
        if done.is_ok() {
            s.cloaked.retain(|&x| x != h);
            s.expected.push((h, Instant::now()));
            s.set_timer(EXPECTED_TIMER, EXPECTED_FOR);
        }
        Some(done)
    });
    match done.flatten() {
        Some(Ok(())) => true,
        Some(Err(e)) => {
            log!("uncloak failed {}: {}", id(h), e.text);
            false
        }
        None => false,
    }
}

/// A late view is tried again for a second; any other refusal leaves it shown, logged.
fn cloak(h: Hwnd) {
    // SAFETY: plain query; a window gone meanwhile leaves its space with its destroy event.
    if !unsafe { IsWindow(handle(h)) }.as_bool() {
        return;
    }
    let done = with(|s| {
        let done = s.set_cloak(h, true);
        match &done {
            Ok(()) => {
                s.cloaked.push(h);
                s.retry.retain(|&(x, _)| x != h);
                s.hides += 1;
                if s.die_after == Some(s.hides) {
                    // The crash tests: the journal must already list what this hid.
                    std::process::abort();
                }
            }
            Err(e) if view_late(e.code) => {
                if !s.retry.iter().any(|&(x, _)| x == h) {
                    s.retry.push((h, Instant::now()));
                }
                s.set_timer(RETRY_TIMER, RETRY_EVERY);
            }
            Err(_) => s.given_up.push(h),
        }
        done
    });
    if let Some(Err(e)) = done
        && !view_late(e.code)
    {
        log!("cloak failed {}: {}; left shown", id(h), e.text);
    }
}

/// The focus as [`aim`] says, after the uncloaks and before the cloaks.
fn move_focus(rule: FocusRule, change: &Change, hide: &[Hwnd]) -> Option<Result<Focused, String>> {
    // SAFETY: plain queries.
    let (foreground, root) = unsafe {
        let foreground = GetForegroundWindow();
        (foreground, GetAncestor(foreground, GA_ROOTOWNER))
    };
    let hidden = hide.contains(&raw(foreground)) || hide.contains(&raw(root));
    let target = match rule {
        FocusRule::Top => change.shown.first().cloned(),
        FocusRule::Keep => space_of(raw(root)).and_then(|(screen, _)| {
            let space = shown(&screen)?;
            Some((screen, space))
        }),
        FocusRule::Window(_) => None,
    };
    let on_target = target.is_some() && space_of(raw(foreground)) == target;
    match aim(rule, HELD.get(), hidden, on_target)? {
        Aim::Window(h) => Some(focus(handle(h), Instant::now())),
        Aim::Top => {
            let (screen, space) = target?;
            Some(focus(top_window(&screen, space), Instant::now()))
        }
    }
}

/// Top first: the windows in front go first.
fn by_z_order(windows: &mut [Hwnd]) {
    let mut order = Vec::new();
    // SAFETY: plain queries; the walk ends at the bottom of the z-order.
    unsafe {
        let mut at = GetTopWindow(None).ok();
        while let Some(h) = at {
            order.push(raw(h));
            at = GetWindow(h, GW_HWNDNEXT).ok();
        }
    }
    windows.sort_by_key(|h| order.iter().position(|x| x == h).unwrap_or(usize::MAX));
}

/// Its full-screen window, else its window nearest the top, else the shell's desktop.
fn top_window(screen: &ScreenId, space: SpaceId) -> HWND {
    let windows = list(screen)
        .into_iter()
        .find(|x| x.id == space)
        .map(|x| match x.kind {
            Kind::FullScreen(h) => vec![h],
            Kind::Normal => x.windows,
        })
        .unwrap_or_default();
    // SAFETY: plain queries; the walk ends at the bottom of the z-order.
    unsafe {
        let mut at = GetTopWindow(None).ok();
        while let Some(h) = at {
            if windows.contains(&raw(h)) && IsWindowVisible(h).as_bool() {
                return h;
            }
            at = GetWindow(h, GW_HWNDNEXT).ok();
        }
        GetShellWindow()
    }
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
}

impl Why {
    fn word(self) -> &'static str {
        match self {
            Why::Toggle => "toggle",
            Why::WinDown => "win-down",
            Why::Closed => "closed",
            Why::Moved(_) => "moved",
            Why::Screen => "screen",
        }
    }
}

/// Full screen, logged `enter <id> screen=<dev> space=<n>`; `asked`: when its maximize was seen.
pub(crate) fn enter(hwnd: HWND, how: How, asked: Instant) -> Result<SpaceId, SpacesError> {
    let h = raw(hwnd);
    ready()?;
    if is_full(h) {
        return Err(SpacesError::FullScreenSpace);
    }
    if space_of(h).is_none()
        && let Some(screen) = screen_of(hwnd)
    {
        with(|s| s.layout.add_window(h, &screen));
    }
    let covered = fill::cover_monitor(hwnd).map_err(|e| {
        log!("enter failed {} at cover: {e}", id(h));
        SpacesError::Refused(e)
    })?;
    let mut made = None;
    let (before, change) = change(|l| {
        let (space, change) = l.enter_full_screen(h)?;
        made = Some(space);
        Ok(change)
    })
    .inspect_err(|e| {
        uncover(hwnd, &covered);
        log!("enter failed {} at layout: {e:?}", id(h));
    })?;
    let space = made.ok_or(SpacesError::NoSpace)?;
    with(|s| {
        s.full.push(Full {
            hwnd: h,
            back: covered.back,
            entered: asked,
            settled: false,
            corrected: false,
        })
    });
    let screen = change
        .shown
        .first()
        .map(|x| x.0.0.clone())
        .unwrap_or_default();
    match apply(before, change, FocusRule::Window(raw(hwnd)), how) {
        Ok(applied) => {
            let waited = covered.waited.map_or_else(String::new, |(spent, landed)| {
                let landed = if landed { "yes" } else { "no" };
                format!(" waited_ms={} landed={landed}", spent.as_millis())
            });
            log!(
                "enter {} screen={screen} space={} app={} back={}{waited}{}",
                id(h),
                space.0,
                desktops::app_name(hwnd),
                covered.back_from,
                note(&applied.focused)
            );
            Ok(space)
        }
        Err(e) => {
            with(|s| s.full.retain(|f| f.hwnd != h));
            uncover(hwnd, &covered);
            log!("enter failed {} at switch: {e:?}; put back", id(h));
            Err(e)
        }
    }
}

/// A failed enter's cover undone: maximized again if it was, else at its old place (P4).
fn uncover(hwnd: HWND, covered: &fill::Covered) {
    let _ = if covered.maximized {
        fill::maximize_back(hwnd, covered.back)
    } else {
        fill::put_back(hwnd, covered.back)
    };
}

/// Ends a full screen: hooks, geometry, then the layout (to the space it came from); logged `leave`.
pub(crate) fn end_full_screen(hwnd: HWND, why: Why) -> Result<(), SpacesError> {
    let h = raw(hwnd);
    let full = with(|s| s.full.iter().find(|f| f.hwnd == h).copied())
        .ok_or(SpacesError::NotReady)?
        .ok_or(SpacesError::NoSpace)?;
    run_before_leave(h);
    let mut refused = None;
    match why {
        Why::Toggle | Why::WinDown => {
            refused = fill::put_back(hwnd, full.back).err();
            // Landed before a queued look reads it: still maximized, it would enter again.
            if refused.is_none() {
                wait_restored(hwnd);
            }
        }
        Why::Moved(Some(frame)) => fill::move_frame(hwnd, frame),
        Why::Screen => {
            let old = fill::frame_of(hwnd, full.back);
            let now = fill::measure(hwnd).map(|(_, frame)| frame);
            let work = fill::screen_of(hwnd).map(|(_, work)| work);
            if let (Some(old), Some(now), Some(work)) = (old, now, work) {
                fill::move_frame(hwnd, at_old_size(old, now, work));
            }
        }
        Why::Moved(None) | Why::Closed => {}
    }
    let now_on = screen_of(hwnd);
    let (before, change) = change(|l| {
        let mut change = l.end_full_screen(h, why == Why::Closed)?;
        if why == Why::Screen
            && let Some(screen) = &now_on
            && let Some(space) = l.strip(screen).map(|x| x.shown)
            && let Ok(moved) = l.move_window(h, screen, space)
        {
            change.uncloak.extend(moved.uncloak);
            change.cloak.extend(moved.cloak);
            for screen in moved.changed {
                if !change.changed.contains(&screen) {
                    change.changed.push(screen);
                }
            }
        }
        Ok(change)
    })?;
    with(|s| s.full.retain(|f| f.hwnd != h));
    let rule = match why {
        Why::Toggle | Why::WinDown => FocusRule::Window(raw(hwnd)),
        Why::Closed => FocusRule::Top,
        Why::Moved(_) | Why::Screen => FocusRule::Keep,
    };
    let refused = refused.map_or_else(String::new, |e| format!(" failed: {e}"));
    let say = |focused: &Option<Result<Focused, String>>| {
        let note = note(focused);
        log!("leave {} reason={}{note}{refused}", id(h), why.word());
    };
    match apply_then(before, change, rule, How::Instant, say) {
        Ok(_) => Ok(()),
        Err(e) => {
            with(|s| s.full.push(full));
            log!("leave {} reason={} failed: {e:?}", id(h), why.word());
            Err(e)
        }
    }
}

/// Where a full-screen window that stopped covering its monitor goes: a move at full size takes its old size.
pub(crate) fn after_move(hwnd: HWND) -> Option<Bounds> {
    let back = with(|s| s.full.iter().find(|f| f.hwnd == raw(hwnd)).map(|f| f.back)).flatten()?;
    let old = fill::frame_of(hwnd, back)?;
    let (_, now) = fill::measure(hwnd)?;
    let (monitor, work) = fill::screen_of(hwnd)?;
    after_moved_off(old, now, monitor, work)
}

/// What watch needs of a full-screen window.
#[derive(Debug, Clone)]
pub(crate) struct FullView {
    pub screen: ScreenId,
    /// Its screen's `rcMonitor`.
    pub monitor: Bounds,
    pub entered: Instant,
    pub settled: bool,
    pub corrected: bool,
}

pub(crate) fn is_full(h: Hwnd) -> bool {
    with(|s| s.full.iter().any(|f| f.hwnd == h)).unwrap_or(false)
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
            settled: f.settled,
            corrected: f.corrected,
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

/// Once per enter: the frame covers its monitor and wingspan stopped placing it.
pub(crate) fn settled(hwnd: HWND) {
    let h = raw(hwnd);
    let found = with(|s| {
        let f = s.full.iter_mut().find(|f| f.hwnd == h && !f.settled)?;
        f.settled = true;
        let back = f.back;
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

/// What told a follow (m8-gates G4): the shell uncloaked the window, or it came in front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    Uncloak,
    Foreground,
}

/// Every cause a window's turn was told of: it follows if any still holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Causes {
    pub uncloak: bool,
    pub foreground: bool,
}

impl Causes {
    pub fn of(by: By) -> Causes {
        Causes {
            uncloak: by == By::Uncloak,
            foreground: by == By::Foreground,
        }
    }

    pub fn and(self, other: Causes) -> Causes {
        Causes {
            uncloak: self.uncloak || other.uncloak,
            foreground: self.foreground || other.foreground,
        }
    }
}

impl By {
    fn word(self) -> &'static str {
        match self {
            By::Uncloak => "uncloak",
            By::Foreground => "foreground",
        }
    }

    /// Still so: shown by someone else, or in front.
    fn holds(self, hwnd: HWND) -> bool {
        match self {
            By::Uncloak => !is_shell_cloaked(hwnd),
            // SAFETY: plain query.
            By::Foreground => hwnd == unsafe { GetForegroundWindow() },
        }
    }
}

impl State {
    /// The window, or its root owner, if wingspan hid it: the one whose space a follow shows.
    fn hid(&self, hwnd: HWND) -> Option<Hwnd> {
        if self.cloaked.contains(&raw(hwnd)) {
            return Some(raw(hwnd));
        }
        // SAFETY: plain query.
        let root = raw(unsafe { GetAncestor(hwnd, GA_ROOTOWNER) });
        self.cloaked.contains(&root).then_some(root)
    }
}

/// At its event: a window wingspan hid that someone else showed or brought in front; never wingspan's own uncloak.
pub(crate) fn wants_follow(hwnd: HWND, by: By) -> bool {
    let h = raw(hwnd);
    let hid = with(|s| {
        let ours = by == By::Uncloak && s.expected.iter().any(|&(x, _)| x == h);
        !ours && s.hid(hwnd).is_some()
    });
    hid == Some(true) && by.holds(hwnd)
}

/// In its turn: shows the space of the window [`wants_follow`] found, focus on it; logged `follow`.
pub(crate) fn follow(hwnd: HWND, told: Causes) {
    // Looked at again: wingspan may have shown or hidden it meanwhile (no loop).
    let causes = [
        (told.uncloak, By::Uncloak),
        (told.foreground, By::Foreground),
    ];
    let Some(by) = causes
        .into_iter()
        .find(|&(said, by)| said && by.holds(hwnd))
        .map(|(_, by)| by)
    else {
        return;
    };
    if is_away() {
        return;
    }
    let target = with(|s| {
        let member = s.hid(hwnd)?;
        let expected: Vec<Hwnd> = s.expected.iter().map(|&(x, _)| x).collect();
        crate::layout::follow(&s.layout, member, &expected)
    });
    let Some(Some((screen, space))) = target else {
        return;
    };
    let h = raw(hwnd);
    let say = |focused: &Option<Result<Focused, String>>| {
        log!("follow {} by={}{}", id(h), by.word(), note(focused));
    };
    let done = change(|l| l.show(&screen, space)).and_then(|(before, change)| {
        apply_then(before, change, FocusRule::Window(h), How::Slide, say)
    });
    if let Err(e) = done {
        log!("follow {} by={}: {e:?}", id(h), by.word());
    }
}

/// The spaces chords armed for what is true now (P17); after every change and foreground event.
pub(crate) fn arm_keys() {
    // SAFETY: plain query.
    let foreground = raw(unsafe { GetForegroundWindow() });
    let Some(now) = with(|s| {
        let full = s.full.iter().any(|f| f.hwnd == foreground);
        armed(&s.layout, is_away(), full)
    }) else {
        return;
    };
    keys::arm(&[Chord::SpaceLeft], now.left);
    keys::arm(&[Chord::SpaceRight], now.right);
    keys::arm(
        &[Chord::LeaveFullScreen, Chord::KeepFullScreen],
        now.full_screen,
    );
}

/// A spaces chord the hook took: logged `keys: <screen> left|right|leave|stay`, or `keys: pass`.
pub(crate) fn on_chord(chord: Chord) {
    let mut at = POINT::default();
    // SAFETY: plain queries; `at` outlives the call.
    let (pointer, foreground) =
        unsafe { (GetCursorPos(&mut at).map(|()| at), GetForegroundWindow()) };
    let under = pointer.ok().and_then(|p| screen_at(p.x, p.y));
    let full = is_full(raw(foreground));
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
                .and_then(|space| show(&screen, space, How::Slide))
        }
        (KeyDo::Leave, _) => {
            log!("keys: {} leave", screen_word(foreground));
            end_full_screen(foreground, Why::WinDown)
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
}

/// A window's screen as the log names it.
fn screen_word(hwnd: HWND) -> String {
    space_of(raw(hwnd)).map_or_else(|| "?".to_owned(), |(screen, _)| screen.0)
}

/// A window shown, moved or seen for the first time: it joins a space, or follows its screen.
pub(crate) fn seen(hwnd: HWND) {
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
}

/// Destroyed or hidden, it leaves its space; a full screen is watch's to end, one wingspan cloaked waits for its destroy.
pub(crate) fn gone(hwnd: HWND, destroyed: bool) {
    let h = raw(hwnd);
    with(|s| {
        if s.full.iter().any(|f| f.hwnd == h) || (!destroyed && s.cloaked.contains(&h)) {
            return;
        }
        s.layout.remove_window(h);
        s.owners.retain(|&(owned, _)| owned != h);
        if destroyed {
            s.cloaked.retain(|&x| x != h);
            s.retry.retain(|&(x, _)| x != h);
            s.given_up.retain(|&x| x != h);
            s.expected.retain(|&(x, _)| x != h);
            s.maximized.retain(|&(x, _)| x != h);
        }
    });
}

/// Rule 7: the windows open now join the space shown on their screen (owned ones their owner's).
pub(crate) fn record_existing() {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only runs during this call, while `found` lives.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    let members: Vec<(HWND, Member)> = found.into_iter().map(|h| (h, member(h))).collect();
    let alone = members.iter().filter(|(_, m)| *m == Member::Alone);
    let owned = members
        .iter()
        .filter(|(_, m)| matches!(m, Member::Owned(..)));
    for &(hwnd, kind) in alone.chain(owned) {
        join(hwnd, kind, false);
    }
}

unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the `Vec` that `record_existing` passed in.
    unsafe { (*(found.0 as *mut Vec<HWND>)).push(hwnd) };
    TRUE
}

/// A crashed wingspan's journal: windows still their pid's shown, full screens maximized back (P14, P16); then emptied.
pub(crate) fn replay_journal() {
    let entries = fs::read_to_string(journal_path())
        .map(|text| parse_journal(&text))
        .unwrap_or_default();
    let mut shown = 0;
    let mut maximized = Vec::new();
    let now = Instant::now();
    for e in &entries {
        let hwnd = handle(e.hwnd);
        if pid_of(hwnd) != e.pid {
            continue;
        }
        let showed = match e.hidden {
            Some(Hidden::Cloak) if is_shell_cloaked(hwnd) => {
                with(|s| s.set_cloak(e.hwnd, false)).is_some_and(|done| done.is_ok())
            }
            // SAFETY: plain call, posted to the window's thread.
            Some(Hidden::Minimize) => {
                let _ = unsafe { ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE) };
                true
            }
            _ => false,
        };
        shown += usize::from(showed);
        if let Some(back) = e.full
            && fill::maximize_back(hwnd, back).is_ok()
        {
            with(|s| s.maximized.push((e.hwnd, now)));
            maximized.push(e.hwnd);
        }
    }
    // Landed before the window events are hooked: rule 7 then sees them maximized (P14).
    wait_maximized(&maximized);
    if !entries.is_empty() {
        log!("start: journal: {shown} shown");
    }
    write_journal(&[]).unwrap_or_else(|e| log!("spaces: journal: {e}"));
    run_after_replay(&entries);
}

/// `WM_DISPLAYCHANGE`: the screens are read again 500 ms after the last one.
pub(crate) fn display_changed() {
    with(|s| s.set_timer(DISPLAY_TIMER, DISPLAY_DEBOUNCE));
}

/// True if the timer is one of `spaces`'.
pub(crate) fn on_timer(timer: usize) -> bool {
    match timer {
        DISPLAY_TIMER => screens_changed(),
        RETRY_TIMER => retry_hides(),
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

/// Ruling 15: a new screen gets a normal space; a gone one's windows join the primary's, its full screens end in place.
fn screens_changed() {
    let found = with(|s| {
        s.kill_timer(DISPLAY_TIMER);
        let (screens, primary) = enumerate();
        let ids: Vec<ScreenId> = screens.iter().map(|x| x.id.clone()).collect();
        s.primary = primary.or_else(|| ids.first().cloned())?;
        s.screens = screens;
        let before = s.layout.clone();
        let (change, ended) = s.layout.set_screens(&ids, &s.primary.clone());
        s.full.retain(|f| !ended.contains(&f.hwnd));
        Some((before, change, ended, ids.len()))
    });
    let Some(Some((before, change, ended, count))) = found else {
        return;
    };
    for &h in &ended {
        run_before_leave(h);
        log!("leave {} reason=screen", id(h));
    }
    log!("spaces: screens changed ({count} screens)");
    if let Err(e) = apply(before, change, FocusRule::Keep, How::Instant) {
        log!("spaces: screens changed: {e:?}");
    }
}

/// Hides refused for a late view, tried every 250 ms for a second, then left shown.
fn retry_hides() {
    let Some(Some(due)) = with(|s| {
        let hidden = s.layout.hidden();
        s.retry
            .retain(|(h, _)| hidden.contains(h) && !s.cloaked.contains(h));
        if s.retry.is_empty() {
            s.kill_timer(RETRY_TIMER);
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
                if s.retry.is_empty() {
                    s.kill_timer(RETRY_TIMER);
                }
                None
            }
        }
    }) else {
        return;
    };
    for (h, since) in due {
        cloak(h);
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
    let ours = |h: HWND| with(|s| s.cloaked.contains(&raw(h))).unwrap_or(false);
    // SAFETY: plain queries; a stale handle just answers no.
    unsafe {
        let pid = pid_of(hwnd);
        let candidate = GetAncestor(hwnd, GA_ROOT) == hwnd
            && IsWindowVisible(hwnd).as_bool()
            && pid != 0
            && pid != GetCurrentProcessId()
            // The desktop, and the shell's own surfaces (Start, search) hosted in top-level core windows.
            && hwnd != GetShellWindow()
            && anim::class_of(hwnd) != "Windows.UI.Core.CoreWindow";
        if !candidate {
            return Member::No;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        let root = GetAncestor(hwnd, GA_ROOTOWNER);
        let owner = (owned && root != hwnd).then_some(raw(root));
        classify(Traits {
            candidate,
            cloaked_by_other: anim::cloaked(hwnd) && !ours(hwnd) && !(owned && ours(root)),
            app_window: ex & WS_EX_APPWINDOW.0 != 0,
            no_activate: ex & WS_EX_NOACTIVATE.0 != 0,
            tool_window: ex & WS_EX_TOOLWINDOW.0 != 0,
            owner,
            owner_visible: owner.is_some() && IsWindowVisible(root).as_bool(),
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
            match change(|l| l.add_owned(h, root).ok_or(SpacesError::NoWindow)) {
                Ok((before, change)) => {
                    with(|s| s.owners.push((h, root)));
                    if let Err(e) = apply(before, change, FocusRule::Keep, How::Instant) {
                        log!("spaces: {} joins its owner: {e:?}", id(h));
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
    with(|s| s.layout.add_window(h, &screen));
    let done = match arrival {
        Arrival::Join => Ok(()),
        Arrival::To(screen, space) => move_window(h, &screen, space),
        Arrival::FullScreen => enter(hwnd, How::Slide, Instant::now()).map(|_| ()),
    };
    if let Err(e) = done {
        log!("spaces: {} on arrival: {e:?}", id(h));
    }
}

/// A window (not full screen) now on another screen joins that screen's shown space.
fn follow_screen(hwnd: HWND, known: &ScreenId) {
    let h = raw(hwnd);
    let Some(now) = screen_of(hwnd) else {
        return;
    };
    if &now == known || is_full(h) {
        return;
    }
    let Some(space) = shown(&now) else {
        return;
    };
    if let Ok((before, change)) = change(|l| l.move_window(h, &now, space))
        && let Err(e) = apply(before, change, FocusRule::Keep, How::Instant)
    {
        log!("spaces: {} to {}: {e:?}", id(h), now.0);
    }
}

/// By the work areas' offset, clamped into the new one; posted, never waits.
fn move_across(hwnd: HWND, from: &ScreenId, to: &ScreenId) {
    let works = with(|s| Some((s.screen(from)?.work, s.screen(to)?.work))).flatten();
    let (Some((old, new)), Some((window, _))) = (works, fill::measure(hwnd)) else {
        return;
    };
    let (dx, dy) = (new.left - old.left, new.top - old.top);
    let moved = Bounds {
        left: window.left + dx,
        top: window.top + dy,
        right: window.right + dx,
        bottom: window.bottom + dy,
    };
    let at = at_old_size(moved, moved, new);
    // SAFETY: plain call, posted to the window's thread.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            HWND::default(),
            at.left,
            at.top,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
}

/// Show-all's maximizes may take the foreground: once they landed (or 300 ms) it goes back.
fn put_foreground_back(foreground: HWND, maximized: &[(Hwnd, Bounds)]) {
    if maximized.is_empty() {
        return;
    }
    wait_maximized(&maximized.iter().map(|&(h, _)| h).collect::<Vec<_>>());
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
    let started = Instant::now();
    // SAFETY: plain queries.
    let landed = || {
        windows
            .iter()
            .all(|&h| unsafe { !IsWindow(handle(h)).as_bool() || IsZoomed(handle(h)).as_bool() })
    };
    while !landed() && started.elapsed() < MAXIMIZE_LANDS {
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

/// Retries follow an empty mouse event: Windows gives the foreground to the last input's sender.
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
        // SAFETY: plain calls; a refusal leaves the foreground as it was.
        let granted = unsafe {
            if !requests.is_empty() {
                let empty = INPUT {
                    r#type: INPUT_MOUSE,
                    ..Default::default()
                };
                SendInput(&[empty], size_of::<INPUT>() as i32);
            }
            SetForegroundWindow(hwnd).as_bool()
        };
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
