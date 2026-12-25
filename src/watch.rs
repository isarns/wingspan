//! Watches every top-level window and carries out rules 1 to 8, one window per turn.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, EnumWindows, GA_ROOT, GW_OWNER,
    GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetForegroundWindow, GetMessageTime, GetShellWindow,
    GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, OBJID_WINDOW, PostMessageW, SetTimer,
    WINDOW_EX_STYLE, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE,
    WPF_RESTORETOMAXIMIZED, WS_CAPTION, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_MAXIMIZEBOX,
};

use crate::anim::{self, Animator, WATCHDOG};
use crate::arrival;
use crate::ask;
use crate::decide::{
    Above, Action, Bounds, Covering, FILL_SETTLE, Facts, FilledFacts, GROW_WAIT, Gesture, HIT_WAIT,
    Looks, OWN_SETTLE, OwnFacts, OwnStep, SETTLE_CAP, Settle, Trigger, Unsnapped, arm_with,
    at_maximized_rect, captioned_after, correctable, covers, decide, earliest, filled_after,
    is_fullscreen, is_shell_cover, just_filled, maximize_unheard, maximized_late, opening_at,
    own_step, pack_frame, plain_maximize, seen_fullscreen, settle_step, spends_gesture,
    stale_gesture, still_fullscreen, still_landing, takes_space, ticks_ago, trigger_for,
    unpack_frame, was_maximized_after,
};
use crate::desktops;
use crate::explorer;
use crate::fill;
use crate::layout::{By, Causes, ScreenId};
use crate::log;
use crate::motion::{self, Effect, Event, Rect, Stage, Watchdog};
use crate::overview;
use crate::settings::{self, Animation, Settings};
use crate::spaces::{self, How, Why};
use crate::titlebar;
use crate::tray::{self, TrayState};
use crate::triggers::{self, Chord, word};

#[derive(Debug, Clone)]
struct WindowState {
    /// See [`Facts::was_maximized`].
    was_maximized: bool,
    /// Its exe's file name, read once, for the exclusion list; `None` if Windows does not say.
    exe: Option<Rc<str>>,
    /// Read once at first sight ([`desktops::runs_above`]): left alone like an excluded app's.
    above: Option<Above>,
    /// A maximize left alone for `above` was logged (once per window).
    above_logged: bool,
    /// When its first sight's event happened ([`opening_at`]); `None`: unknown, opening over.
    first_seen: Option<Instant>,
    frames: Frames,
    /// Where wingspan filled it from, for a Fill on the filled window to put back.
    filled: Option<crate::decide::Back>,
    /// When wingspan last filled it (or put it back): see [`Facts::just_filled`].
    filled_at: Option<Instant>,
    /// The frame its last Fill asked for; kept (stale) once the flag clears: "filled" is `filled_now`.
    fill_target: Option<Rect>,
    /// It has had a title bar of Windows' ([`captioned_after`]).
    captioned: bool,
    /// How far its last Fill has settled ([`settle_fill`]).
    settle: Settle,
    /// wingspan filled it and has not seen it elsewhere since (M7.1-R6): a Fill puts it back.
    filled_now: bool,
    /// The frame DWM reported once its last Fill settled: it is still filled there.
    fill_settled: Option<Rect>,
    /// When a turn last saw its maximized state change: Fill gestures before are spent.
    gesture_spent: Option<Instant>,
}

impl WindowState {
    fn first_sight(hwnd: HWND, first_seen: Option<Instant>) -> WindowState {
        let was_maximized = maximized_at_first_sight(hwnd);
        // SAFETY: plain query.
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let place = fill::normal_place(hwnd);
        let restored = (!was_maximized && !minimized && !fullscreen(hwnd))
            .then(|| anim::frame_bounds(hwnd))
            .flatten();
        WindowState {
            was_maximized,
            exe: desktops::exe_file_name(hwnd).map(Rc::from),
            above: desktops::runs_above(hwnd),
            above_logged: false,
            first_seen,
            frames: Frames { restored, place },
            filled: None,
            filled_at: None,
            fill_target: None,
            captioned: has_caption(hwnd),
            settle: Settle::Done,
            filled_now: false,
            fill_settled: None,
            gesture_spent: None,
        }
    }
}

/// A window's frame as DWM draws it (see [`anim::frame_bounds`]), as last seen, for the animation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Frames {
    /// Where it restores to, as last seen neither maximized, minimized nor fullscreen.
    pub restored: Option<Rect>,
    /// [`fill::normal_place`] then, read just before: another by its Fill says it was moved unseen.
    pub place: Option<Bounds>,
}

/// Its frame now as DWM draws it; `None` if gone, minimized, fullscreen, maximized only since `now`, or DWM does not say.
fn frame_now(hwnd: HWND, now: &Now) -> Option<Rect> {
    let shown = !now.gone && !now.minimized && !now.fullscreen;
    let frame = shown.then(|| anim::frame_bounds(hwnd)).flatten();
    // Asked after the frame: Windows takes a maximized window's borders off it before it has grown.
    // SAFETY: plain query; a stale handle just answers no.
    frame.filter(|_| now.maximized || !unsafe { IsZoomed(hwnd) }.as_bool())
}

/// Where DWM does not say, the frame seen before stays; `frame`: [`frame_now`], `place` read before it.
fn frames_after(known: Frames, now: &Now, frame: Option<Rect>, place: Option<Bounds>) -> Frames {
    match frame {
        Some(frame) if !now.maximized => Frames {
            restored: Some(frame),
            place,
        },
        _ => known,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    /// The shell cloak did not answer (or hooking failed): stock Windows until a probe finds it.
    #[default]
    Idle,
    /// The question about old desktops is open ([`on_fold_answer`]): stock Windows until it is answered.
    Asking,
    Ready,
    /// Quit, or the session is ending: nothing more is done.
    Stopped,
}

#[derive(Default)]
struct State {
    phase: Phase,
    settings: Settings,
    windows: HashMap<isize, WindowState>,
    hooks: Vec<HWINEVENTHOOK>,
    /// A window (or the start, a probe of the shell, or a quit) holds the turn.
    busy: bool,
    /// Windows whose events arrived while busy (see [`Seen`]).
    queue: VecDeque<(isize, Seen)>,
    /// Turns put off once ([`decide_later`]), with when they are due.
    waiting: Vec<(isize, Seen, Instant)>,
    hit_timer_set: bool,
    /// Spaces chords that arrived while busy, in order, each with its post time: done in its turn, unless too late.
    chords: VecDeque<(Chord, u32)>,
    /// Doing an action's work now, not waiting in the message loop for an animation's next message.
    working: bool,
    /// The animated enter or leave under way; it holds the turn (`busy`) until it is over.
    flight: Option<Flight>,
    /// A quit was asked for while busy: it runs once that is done.
    quit_asked: bool,
    /// wingspan's window: its message loop gets the timers.
    timer_window: HWND,
    probe_set: bool,
    /// When a taskbar last came up ([`taskbar_created`]).
    taskbar_at: Option<Instant>,
    /// Started at sign-in (`--login`): existing windows may still be opening ([`record_existing`]).
    at_login: bool,
    /// The user agreed that old desktops become spaces ([`crate::decide::fold_step`]).
    agreed: bool,
    /// Apps seen in front or maximized, most recent first (see [`recent_apps`]).
    recent: Vec<String>,
    /// The animation thread, started when `animation = mac` was first in force ([`set_settings`]).
    animator: Option<Rc<Animator>>,
    watchdog_set: bool,
    /// Windows the hook dragged away ([`on_dragged`]): their next turn forgets their Fill first.
    dragged: Vec<isize>,
    /// Show-alls and taskbar news that came while busy, done in order once the turn is free.
    errands: VecDeque<Errand>,
    /// What [`LAND_TIMER`] is for ([`look_later`]).
    looks: Looks,
    /// Windows covering their screen by themselves ([`own_full`]).
    own: Vec<Own>,
}

/// A window seen covering its screen by itself, till it no longer does.
struct Own {
    key: isize,
    screen: Option<ScreenId>,
    since: Instant,
    /// Its one try at a space is over.
    tried: bool,
}

/// Work for `spaces` from outside the window events ([`show_all`], [`taskbar_created`], a desktop change).
#[derive(Debug, Clone, Copy)]
enum Errand {
    ShowAll(&'static str),
    Taskbar,
    /// Away or back: the windows are looked at again ([`spaces::rescan`]).
    Desktop,
    /// A filled window dragged by hand was let go ([`fill::let_go`]).
    LetGo(isize),
}

/// A turn's events: when the first happened (later ones are often ours), and if one said destroyed.
#[derive(Debug, Clone, Copy)]
struct Seen {
    destroyed: bool,
    first: Instant,
    /// The first location change: within the grace of `first`, a window found maximized opened so.
    moved_first: Option<Instant>,
    /// The last location change: a maximize the turn finds happened by then (cloaks come later).
    moved: Option<Instant>,
    /// It was put off once already ([`decide_later`]).
    waited: bool,
    /// A window wingspan hid came up ([`spaces::wants_follow`]): its space is shown first.
    follow: Causes,
}

impl Seen {
    /// A turn no event asked for (a drag-away, a flight's last look).
    fn now() -> Seen {
        Seen {
            destroyed: false,
            first: Instant::now(),
            moved_first: None,
            moved: None,
            waited: false,
            follow: Causes::default(),
        }
    }

    /// One turn for both.
    fn merge(&mut self, other: Seen) {
        self.destroyed |= other.destroyed;
        self.first = self.first.min(other.first);
        self.moved_first = earliest(self.moved_first, other.moved_first);
        self.moved = self.moved.max(other.moved);
        self.waited |= other.waited;
        self.follow = self.follow.and(other.follow);
    }
}

/// The engine's side of an animated enter or leave ([`motion::step`]), from ask to overlay gone.
struct Flight {
    /// The animation's number (the thread's messages carry it).
    seq: u64,
    stage: Stage,
    hwnd: HWND,
    /// When it was asked for: the watchdog counts from here until it is up.
    asked: Instant,
    /// When its overlay was on screen (`UP`): the watchdog counts from here then.
    up: Option<Instant>,
    job: Job,
    /// Its maximize button, read before the cover: for when it does not answer after.
    button: Option<RECT>,
    /// What [`record`] notes about the window once it is over.
    pending: Pending,
}

impl Flight {
    fn age(&self) -> motion::Age {
        motion::Age {
            asked: self.asked.elapsed(),
            up: self.up.map(|up| up.elapsed()),
            length: match self.job {
                Job::Enter => motion::ENTER_LENGTH,
                Job::Leave => motion::Curve::In.length(),
            },
        }
    }
}

/// What an animated action has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Enter,
    Leave,
}

/// What [`handle`] found, for [`record`] once the action is over.
struct Pending {
    key: isize,
    known: WindowState,
    now: Now,
    above_logged: bool,
    /// Full screen when the turn or flight began.
    tracked: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// The probe's timer; ids share our window (settings reload 2, updater 6).
pub(crate) const PROBE_TIMER: usize = 3;
pub(crate) const WATCHDOG_TIMER: usize = 5;
/// Turns put off once ([`decide_later`]); M7.1's range is 7 to 19.
pub(crate) const HIT_TIMER: usize = 7;
/// A full screen not landed is looked at again ([`look_later`]); in M8's range, 30 to 49.
pub(crate) const LAND_TIMER: usize = 38;
/// Past [`FILL_SETTLE`] for certain.
const LAND_END: Duration = FILL_SETTLE.saturating_add(Duration::from_millis(50));
/// A cover never seen to land may still wait in the app's queue: it is placed again only after this.
const LAND_WAIT: Duration = Duration::from_millis(700);

/// While something is under way.
const LAND_RETRY: Duration = Duration::from_millis(100);

/// How often wingspan looks at the shell again while idle, or while waiting for Explorer.
pub const PROBE_EVERY: Duration = Duration::from_secs(10);
/// Once a taskbar is back: a fresh Explorer's cloak answers 2 to 3 s later (m8-gates G6).
const PROBE_SOON: Duration = Duration::from_secs(3);

/// This thread must run a message loop; `window` passes `watch`'s `WM_TIMER`s to [`on_timer`].
pub fn start(window: HWND, at_login: bool) {
    STATE.with_borrow_mut(|s| {
        s.timer_window = window;
        s.at_login = at_login;
    });
    explorer::guard_this_thread();
    begin_or_idle();
}

fn begin_or_idle() {
    exclusive(|| {
        if let Some(why) = begin().err() {
            // Once: the looks that find it still so say nothing.
            log!("idle: {why}");
            tray::set_state(TrayState::Unavailable);
            arm_keys();
            start_probe(probe_every());
        }
    });
}

/// The answer to [`ask::ask_to_fold`]: the start goes on, or wingspan quits with nothing touched.
pub fn on_fold_answer(yes: bool) {
    let window = STATE.with_borrow(|s| s.timer_window);
    if STATE.with_borrow(|s| s.phase != Phase::Asking) {
        return;
    }
    log!("desktops: {}", if yes { "continue" } else { "quit" });
    if yes {
        STATE.with_borrow_mut(|s| {
            s.phase = Phase::Idle;
            s.agreed = true;
        });
        begin_or_idle();
        return;
    }
    // SAFETY: posting to our own window; its `WM_CLOSE` quits as the tray's Quit does.
    if let Err(e) = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
        log!("desktops: cannot quit: {e}");
    }
}

/// Ruling 17: ready once the shell cloak answers; winvd only folds old desktops in and tells when away (ruling 8). `Ok` too while the user is asked about them ([`Phase::Asking`]).
fn begin() -> Result<(), String> {
    let window = STATE.with_borrow(|s| s.timer_window);
    spaces::start(window).map_err(|e| format!("shell cloak unavailable: {e}"))?;
    spaces::replay_journal();
    let agreed = STATE.with_borrow(|s| s.agreed);
    let Some(count) = spaces::migrate(agreed).inspect_err(|_| spaces::stop())? else {
        spaces::stop();
        STATE.with_borrow_mut(|s| s.phase = Phase::Asking);
        ask::ask_to_fold(window);
        return Ok(());
    };
    spaces::record_existing();
    record_existing(STATE.with_borrow(|s| s.at_login));
    if let Err(e) = hook() {
        // The start may have hidden folded-in windows: shown again before wingspan stops.
        spaces::show_all("hook failed");
        spaces::stop();
        return Err(format!("window events unavailable: {e}"));
    }
    log!("ready: {count} desktops");
    log!("spaces: ready ({} screens)", spaces::screens().len());
    STATE.with_borrow_mut(|s| s.phase = Phase::Ready);
    // No window event is handled before this returns, so every decision sees these settings.
    settings::start_reload(window);
    // After the settings: paused from the start, the chords are never taken.
    arm_keys();
    fill_existing();
    crate::autostart::ask_if_first_run(window);
    Ok(())
}

/// Shows, hides, moves, cloaks and the foreground: membership, rules 1 to 6 and the recent apps.
fn hook() -> Result<(), String> {
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
    ] {
        // SAFETY: `on_event` is a WINEVENTPROC; out-of-context events come via our message loop.
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            let error = windows::core::Error::from_win32();
            unhook();
            return Err(format!("SetWinEventHook {first:#x}..{last:#x}: {error}"));
        }
        STATE.with_borrow_mut(|s| s.hooks.push(hook));
    }
    Ok(())
}

fn unhook() {
    let hooks = STATE.with_borrow_mut(|s| std::mem::take(&mut s.hooks));
    for hook in hooks {
        // SAFETY: a hook this thread set.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

/// Moves no window; the first `animation` other than `off` starts the animation thread without waiting.
pub fn set_settings(settings: &Settings) {
    let (phase, start_animator) = STATE.with_borrow_mut(|s| {
        s.settings = settings.clone();
        let start = (settings.animation != Animation::Off
            && s.animator.is_none()
            && s.phase != Phase::Stopped)
            .then_some(s.timer_window);
        (s.phase, start)
    });
    if let Some(window) = start_animator {
        let animator = anim::start(window);
        STATE.with_borrow_mut(|s| s.animator = Some(Rc::new(animator)));
    }
    let animator = STATE.with_borrow(|s| s.animator.clone());
    anim::serve(animator, settings.animation != Animation::Off);
    if phase == Phase::Ready {
        tray::set_state(if settings.enabled {
            TrayState::Running
        } else {
            TrayState::Paused
        });
        arm_filled();
    }
    arm_keys();
}

/// Mission Control's chords are wingspan's only while it runs enabled; else stock Windows.
fn arm_keys() {
    let (usable, animate) = STATE.with_borrow(|s| {
        (
            s.settings.enabled && s.phase == Phase::Ready,
            s.settings.animation != Animation::Off,
        )
    });
    overview::set_settings(usable, animate);
}

/// Paused, no drag gives a size back (stock Windows); on again, every filled window is armed.
fn arm_filled() {
    let (enabled, filled) = STATE.with_borrow(|s| {
        let filled: Vec<(isize, WindowState)> = s
            .windows
            .iter()
            .filter(|&(&key, w)| w.filled_now && !spaces::is_full(key))
            .map(|(&key, w)| (key, w.clone()))
            .collect();
        (s.settings.enabled, filled)
    });
    if !enabled {
        fill::disarm_all();
        return;
    }
    for (key, known) in filled {
        let hwnd = HWND(key as *mut _);
        let now = read_known(hwnd, false, &known);
        arm_if_filled(hwnd, &known, known.filled_now, &now, frame_now(hwnd, &now));
    }
}

/// The hook may drag it away while filled, not excluded, normal and shown, and wingspan is on.
fn arm_if_filled(hwnd: HWND, known: &WindowState, filled: bool, now: &Now, frame: Option<Rect>) {
    let enabled = STATE.with_borrow(|s| s.settings.enabled);
    // Excluded since its Fill, or elevated (the hook's resize would be refused): stock Windows.
    let excluded = listed(known) || known.above.is_some();
    let back = known.filled;
    match arm_with(
        filled,
        excluded,
        now.maximized,
        frame.is_some(),
        enabled,
        back,
    ) {
        Some(back) => fill::arm(hwnd, back),
        None => fill::disarm(hwnd),
    }
}

/// The hook gave a filled window its size back as its title was dragged (M7.1-R1).
pub fn on_dragged(window: usize, frame: isize) {
    let hwnd = HWND(window as *mut _);
    let key = hwnd.0 as isize;
    let to = unpack_frame(frame as i64);
    fill::disarm(hwnd);
    log!(
        "fill: dragged away hwnd={key:#x} to={},{},{},{}",
        to.left,
        to.top,
        to.right,
        to.bottom
    );
    let ready = STATE.with_borrow_mut(|s| {
        let ready = s.phase == Phase::Ready;
        if ready && !s.dragged.contains(&key) {
            s.dragged.push(key);
        }
        ready
    });
    // Before or after its resize's own turn: either way this turn ends with its Fill forgotten.
    if ready {
        take_turn(hwnd, Seen::now());
    }
}

/// Dragged away ([`on_dragged`]): no longer filled, nothing to come back to, before the turn reads it.
fn forget_dragged(key: isize) {
    STATE.with_borrow_mut(|s| {
        let Some(at) = s.dragged.iter().position(|&k| k == key) else {
            return;
        };
        s.dragged.swap_remove(at);
        if let Some(w) = s.windows.get_mut(&key) {
            w.filled_now = false;
            w.filled = None;
            w.fill_target = None;
            w.settle = Settle::Done;
            w.fill_settled = None;
        }
    });
}

/// Most recent first, each once ignoring case, at most [`settings::RECENT_MAX`]; in memory only.
pub fn recent_apps() -> Vec<String> {
    STATE.with_borrow(|s| s.recent.clone())
}

/// Notes the app as seen recently (see [`recent_apps`]); decides nothing.
fn foreground_seen(hwnd: HWND) {
    let known = STATE.with_borrow(|s| {
        s.windows
            .get(&(hwnd.0 as isize))
            .map(|w| (w.exe.clone(), w.above))
    });
    let (exe, above) = match known {
        Some(known) => known,
        None if counts(hwnd) => (
            desktops::exe_file_name(hwnd).map(Rc::from),
            desktops::runs_above(hwnd),
        ),
        None => return,
    };
    seen_recently(exe.as_deref(), above);
}

/// Skips apps running above wingspan (nothing to exclude) and apps Windows does not name.
fn seen_recently(exe: Option<&str>, above: Option<Above>) {
    if let (Some(exe), None) = (exe, above) {
        STATE.with_borrow_mut(|s| settings::push_recent(&mut s.recent, exe));
    }
}

/// Rule 8: every window shown, full screens maximized; if busy, false and `WM_CLOSE` again.
pub fn shutdown() -> bool {
    if STATE.with_borrow(|s| s.phase == Phase::Stopped) {
        return true;
    }
    if STATE.with_borrow(|s| s.flight.is_some() && !s.working) {
        // The quit then runs in its turn, after the events queued meanwhile (instant from here on).
        abort_flight("wingspan quits");
        STATE.with_borrow_mut(|s| s.quit_asked = true);
        carry_on();
        return STATE.with_borrow(|s| s.phase == Phase::Stopped);
    }
    if exclusive(quit) {
        return true;
    }
    STATE.with_borrow_mut(|s| s.quit_asked = true);
    false
}

fn quit() {
    let was = STATE.with_borrow(|s| s.phase);
    spaces::hold_focus(false);
    halt();
    if was == Phase::Ready {
        spaces::show_all("quit");
    }
    spaces::stop();
}

/// Stops watching for good without moving anything (the session's end); safe to call twice.
pub fn stop() {
    halt();
    spaces::stop();
}

/// No more events, timers or animations; the spaces stay as they are.
fn halt() {
    abort_flight("wingspan stops");
    unhook();
    stop_probe();
    stop_watchdog();
    stop_hit_timer();
    fill::disarm_all();
    let animator = STATE.with_borrow_mut(|s| {
        s.phase = Phase::Stopped;
        s.queue.clear();
        s.waiting.clear();
        s.dragged.clear();
        s.chords.clear();
        s.own.clear();
        s.animator.take()
    });
    anim::serve(None, false);
    arm_keys();
    if let Some(animator) = animator {
        animator.stop();
    }
}

/// `asked` is the time the animator stamped; the timer fires [`WATCHDOG`] after it, and goes on if it is up by then.
fn arm_watchdog(asked: Instant) {
    set_watchdog(WATCHDOG.saturating_sub(asked.elapsed()));
}

/// Never early: rounded up to the next ms, at least 1 ms.
fn set_watchdog(after: Duration) {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = u32::try_from(after.as_micros().div_ceil(1000))
        .unwrap_or(u32::MAX)
        .max(1);
    // SAFETY: a window of this thread; a timer with this id is replaced.
    let set = unsafe { SetTimer(window, WATCHDOG_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "anim: no watchdog timer: {}",
            windows::core::Error::from_win32()
        );
    }
    STATE.with_borrow_mut(|s| s.watchdog_set = set);
}

fn stop_watchdog() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.watchdog_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, WATCHDOG_TIMER) };
    }
}

/// Per action: `KillTimer` leaves an already posted `WM_TIMER`, and a stale fire ends nothing.
fn on_watchdog_timer() {
    if !STATE.with_borrow(|s| s.watchdog_set) {
        return;
    }
    if STATE.with_borrow(|s| s.working) {
        // Cannot happen (nothing dispatches messages during work); if it does, look again shortly.
        set_watchdog(Duration::from_millis(10));
        return;
    }
    let age = STATE.with_borrow(|s| s.flight.as_ref().map(Flight::age));
    match motion::watchdog(age, WATCHDOG) {
        Watchdog::Wait(left) => set_watchdog(left),
        Watchdog::Done => stop_watchdog(),
        Watchdog::TakeDown => {
            let Some(flight) = STATE.with_borrow_mut(|s| s.flight.take()) else {
                return;
            };
            log!(
                "anim: watchdog hwnd={:#x} us={} seq={} ms={} stage={:?}: still under way; instant",
                flight.hwnd.0 as isize,
                log::micros(),
                flight.seq,
                flight.asked.elapsed().as_millis(),
                flight.stage
            );
            if working(|| drive(flight, Event::Watchdog)) {
                carry_on();
            }
        }
    }
}

/// Soon while Explorer is busy, at sign-in say, or new; else it lacks what wingspan needs.
fn probe_every() -> Duration {
    let new = STATE.with_borrow(|s| {
        s.taskbar_at
            .is_some_and(|at| at.elapsed() < spaces::SHELL_RETRY_FOR)
    });
    if new || explorer::silent() {
        PROBE_SOON
    } else {
        PROBE_EVERY
    }
}

fn start_probe(every: Duration) {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = every.as_millis() as u32;
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives through its message loop.
    let set = unsafe { SetTimer(window, PROBE_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "no timer to look at the shell again: {}",
            windows::core::Error::from_win32()
        );
    }
    STATE.with_borrow_mut(|s| s.probe_set = set);
}

fn stop_probe() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.probe_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, PROBE_TIMER) };
    }
}

/// `spaces`' timers too (display change, cloak retries, expected uncloaks).
pub fn on_timer(id: usize) {
    match id {
        PROBE_TIMER => on_probe_timer(),
        WATCHDOG_TIMER => on_watchdog_timer(),
        HIT_TIMER => on_hit_timer(),
        LAND_TIMER => on_land_timer(),
        // In its turn; busy, the timer just comes again (each repeats till `spaces` kills it).
        _ => {
            exclusive(|| {
                if id == spaces::DISPLAY_TIMER && spaces::screens_stale() {
                    // A hidden bar whose window was rescaled comes back first: `spaces` fits the window again.
                    titlebar::on_display_change();
                }
                spaces::on_timer(id);
            });
        }
    }
}

/// Its turn again [`HIT_WAIT`] from now, `why` logged; false (decide now) if no timer can be set.
fn decide_later(key: isize, seen: Seen, why: &str) -> bool {
    let set = STATE.with_borrow(|s| s.hit_timer_set) || set_hit_timer(HIT_WAIT);
    if !set {
        return false;
    }
    let first = STATE.with_borrow_mut(|s| match s.waiting.iter_mut().find(|(k, ..)| *k == key) {
        Some((_, waiting, _)) => {
            waiting.merge(seen);
            false
        }
        None => {
            s.waiting.push((key, seen, Instant::now() + HIT_WAIT));
            true
        }
    });
    if first {
        log!("{why}; decided again in {} ms", HIT_WAIT.as_millis());
    }
    true
}

/// Never early: rounded up to the next ms, at least 1 ms.
fn set_hit_timer(after: Duration) -> bool {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = u32::try_from(after.as_micros().div_ceil(1000))
        .unwrap_or(u32::MAX)
        .max(1);
    // SAFETY: a window of this thread; a timer with this id is replaced.
    let set = unsafe { SetTimer(window, HIT_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "fill: no timer to wait for a hit-test: {}",
            windows::core::Error::from_win32()
        );
    }
    STATE.with_borrow_mut(|s| s.hit_timer_set = set);
    set
}

fn stop_hit_timer() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.hit_timer_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, HIT_TIMER) };
    }
}

/// Those due decide again, once: never waiting a second time; a stale `WM_TIMER` finds none.
fn on_hit_timer() {
    if !STATE.with_borrow(|s| s.hit_timer_set) {
        return;
    }
    stop_hit_timer();
    let now = Instant::now();
    let (mut due, next) = STATE.with_borrow_mut(|s| {
        let (due, left): (Vec<_>, Vec<_>) = std::mem::take(&mut s.waiting)
            .into_iter()
            .partition(|&(.., at)| at <= now);
        let next = left.iter().map(|&(.., at)| at).min();
        s.waiting = left;
        (due, next)
    });
    if let Some(next) = next
        && !set_hit_timer(next.saturating_duration_since(now))
    {
        // No timer for the rest: they decide now rather than never.
        due.extend(STATE.with_borrow_mut(|s| std::mem::take(&mut s.waiting)));
    }
    if STATE.with_borrow(|s| s.phase != Phase::Ready) {
        return;
    }
    for (key, seen, _) in due {
        take_turn(
            HWND(key as *mut _),
            Seen {
                waited: true,
                ..seen
            },
        );
    }
}

/// Screens, their scaling or work areas changed: they are read again once they settle (ruling 15).
pub fn display_changed(refit: bool) {
    if STATE.with_borrow(|s| s.phase == Phase::Ready) {
        spaces::display_changed(refit);
    }
}

/// Idle: starts work once the shell answers; busy: skipped.
fn on_probe_timer() {
    if !STATE.with_borrow(|s| s.probe_set) {
        return;
    }
    exclusive(|| match STATE.with_borrow(|s| s.phase) {
        Phase::Idle => match begin() {
            Ok(()) => stop_probe(),
            Err(_) => start_probe(probe_every()),
        },
        Phase::Asking | Phase::Ready | Phase::Stopped => stop_probe(),
    });
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    time: u32,
) {
    if hwnd.is_invalid() || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        // Not in exclusive(): it reads the state, notes the app as seen and arms the keys; a desktop change waits its turn.
        if STATE.with_borrow(|s| s.phase == Phase::Ready) {
            if spaces::check_desktop() {
                errand(Errand::Desktop);
            }
            foreground_seen(hwnd);
            spaces::arm_keys();
            if spaces::wants_follow(hwnd, By::Foreground) {
                observe(
                    hwnd,
                    false,
                    None,
                    happened(time),
                    Causes::of(By::Foreground),
                );
            } else if own_waiting().contains(&(hwnd.0 as isize)) {
                // Full screen by itself behind another window till now.
                observe(hwnd, false, None, happened(time), Causes::default());
            }
        }
        return;
    }
    let mut follow = Causes::default();
    if (event == EVENT_OBJECT_CLOAKED || event == EVENT_OBJECT_UNCLOAKED)
        && STATE.with_borrow(|s| s.phase == Phase::Ready)
    {
        spaces::cloak_changed(hwnd, event == EVENT_OBJECT_CLOAKED);
    }
    if event == EVENT_OBJECT_UNCLOAKED {
        // Before it is no longer expected: wingspan's own uncloak is never followed.
        if spaces::wants_follow(hwnd, By::Uncloak) {
            follow = Causes::of(By::Uncloak);
        }
        spaces::uncloaked(hwnd);
    }
    let at = happened(time);
    let moved = (event == EVENT_OBJECT_LOCATIONCHANGE).then_some(at);
    observe(hwnd, event == EVENT_OBJECT_DESTROY, moved, at, follow);
    if moved.is_some() {
        crate::taskbar::window_moved(hwnd);
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        // SAFETY: plain query.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if fill::held(root) {
            errand(Errand::LetGo(root.0 as isize));
        }
    }
}

/// A stamp over [`STALE_EVENT`] old or in the future counts as now.
fn happened(time: u32) -> Instant {
    // SAFETY: plain query.
    let age = ticks_ago(unsafe { GetTickCount() }, time);
    let now = Instant::now();
    if age > STALE_EVENT {
        return now;
    }
    now.checked_sub(age).unwrap_or(now)
}

/// Far longer than any wait in the queue.
const STALE_EVENT: Duration = Duration::from_secs(60);

/// Queues the event if the turn is taken; ends this window's animation if it no longer stands.
fn observe(hwnd: HWND, destroyed: bool, moved: Option<Instant>, at: Instant, follow: Causes) {
    if STATE.with_borrow(|s| s.phase != Phase::Ready) {
        return;
    }
    take_turn(
        hwnd,
        Seen {
            destroyed,
            first: at,
            moved_first: moved,
            moved,
            waited: false,
            follow,
        },
    );
}

/// The window's turn now, or queued (one per window) if the turn is taken.
fn take_turn(hwnd: HWND, seen: Seen) {
    if exclusive(|| handle(hwnd, seen)) {
        return;
    }
    let key = hwnd.0 as isize;
    STATE.with_borrow_mut(|s| match s.queue.iter_mut().find(|(k, _)| *k == key) {
        Some((_, queued)) => queued.merge(seen),
        None => s.queue.push_back((key, seen)),
    });
    abort_if_changed(hwnd, seen.destroyed);
}

/// Events from wingspan's own steps (the cover, the cloak, the old place put back) end nothing.
fn abort_if_changed(hwnd: HWND, destroyed: bool) {
    let stage = STATE.with_borrow(|s| {
        s.flight
            .as_ref()
            .filter(|f| !s.working && f.hwnd == hwnd)
            .map(|f| f.stage)
    });
    let Some(stage) = stage else {
        return;
    };
    let now = read(hwnd, destroyed);
    if motion::stands(stage, now.gone, now.maximized, now.minimized) {
        note_landed(hwnd);
        return;
    }
    let why = if now.gone {
        "the window closed or hid"
    } else if now.minimized {
        "the window was minimized"
    } else {
        "the window was restored"
    };
    abort_flight(why);
    carry_on();
}

/// A window's own resize before the animation ends comes after a cover that did land.
fn note_landed(hwnd: HWND) {
    let landed = spaces::full_view(hwnd)
        .zip(anim::frame_bounds(hwnd))
        .is_some_and(|(full, frame)| covers(bounds(frame), full.monitor));
    if landed {
        spaces::landed(hwnd);
    }
}

/// Runs `f` unless the turn is taken (then false), then what queued meanwhile ([`carry_on`]).
fn exclusive(f: impl FnOnce()) -> bool {
    if STATE.with_borrow_mut(|s| std::mem::replace(&mut s.busy, true)) {
        return false;
    }
    working(f);
    carry_on();
    true
}

fn working<T>(f: impl FnOnce() -> T) -> T {
    let was = STATE.with_borrow_mut(|s| std::mem::replace(&mut s.working, true));
    let out = f();
    STATE.with_borrow_mut(|s| s.working = was);
    out
}

fn flying() -> bool {
    STATE.with_borrow(|s| s.flight.is_some())
}

fn next_chord(queued: &mut VecDeque<(Chord, u32)>) -> Option<Chord> {
    // SAFETY: plain query.
    triggers::next_chord(queued, unsafe { GetTickCount() }, |chord| {
        log!("keys: {} dropped: it waited too long", word(chord));
    })
}

/// Unless animating: queued events (until one animates), a queued quit, then the turn is free.
fn carry_on() {
    loop {
        if flying() {
            return;
        }
        let (next, chord, errand) = STATE.with_borrow_mut(|s| {
            if s.phase == Phase::Stopped {
                s.queue.clear();
                s.chords.clear();
                s.errands.clear();
            }
            let next = s.queue.pop_front();
            let chord = next.is_none().then(|| next_chord(&mut s.chords)).flatten();
            let errand = (next.is_none() && chord.is_none())
                .then(|| s.errands.pop_front())
                .flatten();
            (next, chord, errand)
        });
        match (next, chord, errand) {
            (Some((key, seen)), ..) => working(|| handle(HWND(key as *mut _), seen)),
            (None, Some(chord), _) => working(|| spaces::on_chord(chord)),
            (None, None, Some(errand)) => working(|| run_errand(errand)),
            (None, None, None) => break,
        }
    }
    if STATE.with_borrow_mut(|s| std::mem::take(&mut s.quit_asked)) {
        working(quit);
        let window = STATE.with_borrow(|s| s.timer_window);
        // SAFETY: posting to our window; its `WM_CLOSE` runs `shutdown`, which finds the quit done.
        if let Err(e) = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            log!("quit: cannot post WM_CLOSE: {e}");
        }
    }
    STATE.with_borrow_mut(|s| s.busy = false);
}

/// News of the action under way moves it on ([`drive`]); other news is late and changes nothing.
pub fn on_anim(what: usize, seq: isize) {
    let Some(event) = anim::news(what) else {
        return;
    };
    let flight = STATE.with_borrow_mut(|s| {
        let ours = !s.working && s.flight.as_ref().is_some_and(|f| f.seq == seq as u64);
        if ours { s.flight.take() } else { None }
    });
    if let Some(flight) = flight
        && working(|| drive(flight, event))
    {
        carry_on();
    }
}

/// Every window shown, one space per screen, wingspan still running (menu, session end): a flight under way ends first.
pub fn show_all(why: &'static str) {
    if STATE.with_borrow(|s| s.phase != Phase::Ready) {
        return;
    }
    abort_flight(&format!("show all: {why}"));
    errand(Errand::ShowAll(why));
}

/// `TaskbarCreated`: in its turn, `spaces` looks whether Explorer restarted.
pub fn taskbar_created() {
    explorer::fresh();
    STATE.with_borrow_mut(|s| s.taskbar_at = Some(Instant::now()));
    match STATE.with_borrow(|s| s.phase) {
        Phase::Ready => errand(Errand::Taskbar),
        Phase::Idle => {
            start_probe(PROBE_SOON);
            on_probe_timer();
        }
        Phase::Asking | Phase::Stopped => {}
    }
}

/// Free: done now; held by a flight just aborted: done here; mid-work or flying: when the turn ends.
fn errand(what: Errand) {
    STATE.with_borrow_mut(|s| s.errands.push_back(what));
    if !exclusive(|| {}) && STATE.with_borrow(|s| !s.working && s.flight.is_none()) {
        carry_on();
    }
}

fn run_errand(what: Errand) {
    match what {
        Errand::ShowAll(why) => spaces::show_all(why),
        Errand::Taskbar => spaces::on_taskbar_created(),
        Errand::Desktop => spaces::rescan(),
        Errand::LetGo(key) => {
            // What that drag ends in (a snap, a maximize) may still be on its way.
            thread::sleep(RESTORE_SETTLE);
            let hwnd = HWND(key as *mut _);
            if !spaces::is_full(key)
                && let Some(to) = fill::let_go(hwnd)
            {
                on_dragged(hwnd.0 as usize, pack_frame(to) as isize);
            }
        }
    }
}

/// A spaces chord the keyboard hook took, on its message: done in its turn, after a flight under way.
pub fn on_chord(chord: Chord) {
    if STATE.with_borrow(|s| s.phase != Phase::Ready) {
        log!("keys: pass");
        return;
    }
    if !exclusive(|| spaces::on_chord(chord)) {
        // SAFETY: plain query about the message being handled.
        let posted = unsafe { GetMessageTime() } as u32;
        STATE.with_borrow_mut(|s| s.chords.push_back((chord, posted)));
    }
}

/// A chord came while busy and is still to be done.
pub(crate) fn chord_waits() -> bool {
    // Lent out, the state is being changed by a turn whose end arms the keys again.
    STATE.with(|s| s.try_borrow().is_ok_and(|s| !s.chords.is_empty()))
}

/// Only if the engine waits for the animation (not mid-work); the caller goes on with the turn.
fn abort_flight(why: &str) {
    let flight = STATE.with_borrow_mut(|s| if s.working { None } else { s.flight.take() });
    let Some(flight) = flight else {
        return;
    };
    log!(
        "anim: abort hwnd={:#x} us={} seq={} stage={:?}: {why}; instant",
        flight.hwnd.0 as isize,
        log::micros(),
        flight.seq,
        flight.stage
    );
    working(|| drive(flight, Event::Abort));
}

/// Returns whether it is over (then recorded); if not, it waits for the thread's next message.
fn drive(mut flight: Flight, event: Event) -> bool {
    if event == Event::Up {
        flight.up = Some(Instant::now());
    }
    let mut event = event;
    loop {
        let (stage, effect) = motion::step(flight.stage, event);
        flight.stage = stage;
        if effect.ends() {
            finish(flight, effect, event);
            return true;
        }
        match perform(&mut flight, effect) {
            Some(next) => event = next,
            None => {
                STATE.with_borrow_mut(|s| s.flight = Some(flight));
                return false;
            }
        }
    }
}

/// [`Event::Ended`] if its own step ended it (the enter or the leave not done).
fn perform(flight: &mut Flight, effect: Effect) -> Option<Event> {
    let animator = STATE.with_borrow(|s| s.animator.clone());
    let (hwnd, seq) = (flight.hwnd, flight.seq);
    let done = match (effect, flight.job) {
        // Nothing moves under the grow: the cover at the switch puts the window where it ends.
        (Effect::Move, Job::Enter) => {
            if let Some(animator) = animator {
                animator.moved(seq, Duration::ZERO);
            }
            return None;
        }
        (Effect::Switch, Job::Enter) => enter_standing(
            hwnd,
            "switch",
            How::Instant,
            flight.asked,
            &mut flight.button,
        ),
        (Effect::Settle, Job::Enter) => {
            settle_covered(hwnd);
            return None;
        }
        (Effect::GoHome, Job::Leave) => {
            spaces::end_full_screen(hwnd, Why::Toggle, How::Instant).is_ok()
        }
        _ => return None,
    };
    if !done {
        return Some(Event::Ended);
    }
    if let Some(animator) = animator {
        animator.switched(seq);
    }
    None
}

/// Entered unless it no longer stands (logged); false too if its maximize button was clicked as it entered.
fn enter_standing(
    hwnd: HWND,
    at: &str,
    how: How,
    asked: Instant,
    button: &mut Option<RECT>,
) -> bool {
    let key = hwnd.0 as isize;
    // Read while maximized: a press there toggles the window on release.
    *button = fill::maximize_button(hwnd);
    let button = *button;
    let toggled = |since| fill::pressed_on(key, since, button);
    // Pressed since the maximize: its restore lands first; if it has not yet, it comes after the cover.
    let mut pending = toggled(asked) && !until(CLICK_SETTLE, || !read(hwnd, false).maximized);
    let checked = Instant::now();
    let now = read(hwnd, false);
    if !motion::stands(Stage::EnterMoved, now.gone, now.maximized, now.minimized) {
        let why = if now.gone {
            "the window is gone"
        } else if now.minimized {
            "the window was minimized"
        } else {
            "the window was restored"
        };
        log!(
            "enter failed hwnd={:#x} at {at}: {why}; nothing done",
            hwnd.0 as isize
        );
        return false;
    }
    if spaces::enter(hwnd, how, asked).is_err() {
        return false;
    }
    pending |= toggled(checked);
    // On the cover it maximizes the window (a leave by its event) or, pressed while maximized, does nothing.
    !(pending
        && !until(CLICK_SETTLE, || read(hwnd, false).maximized)
        && leave_for_click(hwnd, asked, button))
}

/// Its maximize button clicked since `since` with no maximize (Windows may call it caption then): left.
fn left_if_clicked(hwnd: HWND, since: Instant, button: Option<RECT>) {
    let key = hwnd.0 as isize;
    if !fill::pressed_on(key, since, button) {
        return;
    }
    let waited = fill::last_press(key).map_or(Duration::ZERO, |at| at.elapsed());
    let left = CLICK_SETTLE.saturating_sub(waited);
    if !until(left, || {
        read(hwnd, false).maximized || !spaces::is_full(key)
    }) {
        leave_for_click(hwnd, since, button);
    }
}

/// Left for a click on its button that brought no maximize: let go there, the window still up, not moving.
fn leave_for_click(hwnd: HWND, since: Instant, button: Option<RECT>) -> bool {
    let key = hwnd.0 as isize;
    let now = read(hwnd, false);
    if now.gone
        || now.minimized
        || fill::in_move_size(hwnd)
        || !fill::clicked_on(key, since, button)
    {
        return false;
    }
    log!("click hwnd={key:#x} during the enter: leave");
    // With the press before it made a title double-click: no Fill for the next maximize.
    fill::spend_gesture(key);
    spaces::end_full_screen(hwnd, Why::Toggle, How::Instant).is_ok()
}

/// Polls every 10 ms until `done` or `limit`; whether it came.
fn until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if done() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Overlay down first if nothing was done or on the watchdog; else after, so nothing shows missing.
fn finish(mut flight: Flight, effect: Effect, cause: Event) {
    let animator = STATE.with_borrow(|s| s.animator.clone());
    let take_down = |seq| animator.as_ref().is_some_and(|a| a.take_down(seq));
    let mut was_up = false;
    if cause == Event::Watchdog
        || matches!(
            effect,
            Effect::Instant(Stage::EnterAsked | Stage::LeaveAsked)
        )
    {
        was_up |= take_down(flight.seq);
    }
    if let Effect::Instant(from) = effect {
        rest(&mut flight, from);
    }
    // Done: a leave's window and home go on moving, under the guard and the slide's watchdog.
    was_up |= !matches!(effect, Effect::Finish) && take_down(flight.seq);
    stop_watchdog();
    let how = match effect {
        Effect::Finish => "done",
        Effect::Instant(_) => "instant",
        _ => "released",
    };
    log!(
        "anim: over hwnd={:#x} us={} seq={} ms={} how={how} cause={cause:?} taken_down={was_up} watchdog=disarmed",
        flight.hwnd.0 as isize,
        log::micros(),
        flight.seq,
        flight.asked.elapsed().as_millis()
    );
    let key = flight.hwnd.0 as isize;
    // A press since it was asked first: the button is read only then (the old rect if it does not answer).
    if flight.job == Job::Enter
        && spaces::is_full(key)
        && fill::last_press(key).is_some_and(|at| at >= flight.asked)
    {
        let button = fill::maximize_button(flight.hwnd).or(flight.button);
        left_if_clicked(flight.hwnd, flight.asked, button);
    }
    // Its events went to the flight: read again (`tracked` stays as it began, for `record`).
    flight.pending.now = read(flight.hwnd, false);
    record(flight.pending);
    // A change the flight swallowed (a click right after the cover) gets its look next.
    STATE.with_borrow_mut(|s| {
        if !s.queue.iter().any(|(k, _)| *k == key) {
            s.queue.push_back((key, Seen::now()));
        }
    });
}

/// A window closed before anything was done is not entered; closed mid-grow, the enter fails, logged.
fn rest(flight: &mut Flight, from: Stage) {
    let hwnd = flight.hwnd;
    match (from, flight.job) {
        (Stage::EnterAsked, Job::Enter) if read(hwnd, false).gone => {}
        (Stage::EnterAsked, Job::Enter) => {
            enter_standing(
                hwnd,
                "the start",
                How::Instant,
                flight.asked,
                &mut flight.button,
            );
        }
        (Stage::EnterMoved, Job::Enter) => {
            enter_standing(
                hwnd,
                "switch",
                How::Instant,
                flight.asked,
                &mut flight.button,
            );
        }
        (Stage::LeaveAsked, Job::Leave) => {
            let why = if read(hwnd, false).gone {
                Why::Closed
            } else {
                Why::Toggle
            };
            let _ = spaces::end_full_screen(hwnd, why, How::Instant);
        }
        // Switched: the work is done; only the overlay was left.
        _ => {}
    }
}

/// An enter or leave with no flight: wingspan's slide with `animation = slide`, else instant.
fn plain_how() -> How {
    if STATE.with_borrow(|s| s.settings.animation == Animation::Slide) {
        How::Slide
    } else {
        How::Instant
    }
}

/// Only with `animation = mac`, the thread and wingspan ready, no quit asked (rule 8 is instant).
fn animator_for_action() -> Option<Rc<Animator>> {
    STATE.with_borrow(|s| {
        (s.settings.animation == Animation::Mac && s.phase == Phase::Ready && !s.quit_asked)
            .then(|| s.animator.clone())
            .flatten()
            .filter(|a| a.ready())
    })
}

/// A window's state now, as rules 1 to 5 care (a cloaked window elsewhere still counts as shown).
#[derive(Debug, Clone, Copy)]
struct Now {
    gone: bool,
    maximized: bool,
    minimized: bool,
    fullscreen: bool,
    foreground: bool,
}

fn read(hwnd: HWND, destroyed: bool) -> Now {
    // SAFETY: plain queries; a stale handle just answers false.
    unsafe {
        let exists = !destroyed && IsWindow(hwnd).as_bool();
        let maximized = exists && IsZoomed(hwnd).as_bool();
        Now {
            gone: !exists || !IsWindowVisible(hwnd).as_bool(),
            maximized,
            minimized: exists && IsIconic(hwnd).as_bool(),
            fullscreen: exists && fullscreen(hwnd),
            foreground: exists && GetForegroundWindow() == hwnd,
        }
    }
}

/// [`read`]; where wingspan filled it, a window is filled, not fullscreen ([`seen_fullscreen`]), and one that only looks so is maximized ([`plain_maximize`]).
fn read_known(hwnd: HWND, destroyed: bool, known: &WindowState) -> Now {
    let mut now = read(hwnd, destroyed);
    if now.fullscreen {
        now.fullscreen = seen_fullscreen(
            true,
            known.filled_now,
            known.captioned,
            anim::frame_bounds(hwnd).map(fill::bounds),
            known.fill_target.map(fill::bounds),
            known.fill_settled.map(fill::bounds),
        ) && !plain_maximize(now.maximized, no_taskbar(hwnd), known.captioned);
    }
    now
}

/// A Store app's frame names its app once the app is in it.
fn named(hwnd: HWND, known: &mut WindowState) {
    if known.exe.is_none() {
        known.exe = desktops::exe_file_name(hwnd).map(Rc::from);
    }
}

/// A second look before a leave: browsers restore an instant before F11 or a re-maximize.
pub const RESTORE_SETTLE: Duration = Duration::from_millis(100);

/// File Explorer hides a moment while it restores (R22): a hidden window that still exists gets this long.
const HIDE_SETTLE: Duration = Duration::from_millis(500);

/// The longest an enter waits for a click on its maximize button to land.
const CLICK_SETTLE: Duration = Duration::from_millis(500);

/// A hidden window that still exists is looked at until it shows again or [`HIDE_SETTLE`] is over.
fn shown_again(hwnd: HWND, now: Now, destroyed: bool) -> Now {
    let started = Instant::now();
    let mut now = now;
    // SAFETY: plain query.
    while now.gone && !destroyed && unsafe { IsWindow(hwnd) }.as_bool() {
        if started.elapsed() >= HIDE_SETTLE {
            break;
        }
        thread::sleep(Duration::from_millis(20));
        now = read(hwnd, false);
    }
    now
}

/// Destroyed or hidden, it leaves its space; shown or moved, it joins one or follows its screen.
fn belongs(hwnd: HWND, destroyed: bool) {
    // SAFETY: plain queries; a stale handle just answers false.
    let (exists, visible) = unsafe {
        let exists = !destroyed && IsWindow(hwnd).as_bool();
        (exists, exists && IsWindowVisible(hwnd).as_bool())
    };
    // Empty, on no space either: its next resize brings it back.
    if visible && !spaces::empty(hwnd) {
        spaces::seen(hwnd);
    } else {
        spaces::gone(hwnd, !exists);
    }
}

/// A full-screen window seen restored or off its monitor is looked at again [`RESTORE_SETTLE`] later.
fn handle(hwnd: HWND, seen: Seen) {
    let destroyed = seen.destroyed;
    let key = hwnd.0 as isize;
    if seen.follow != Causes::default() {
        spaces::follow(hwnd, seen.follow);
    }
    belongs(hwnd, destroyed);
    forget_dragged(key);
    let mut known = STATE.with_borrow(|s| s.windows.get(&key).cloned());
    let bare = !destroyed && !has_caption(hwnd);
    if let Some(known) = &mut known {
        let opening = known
            .first_seen
            .is_some_and(|first| opening_at(first, seen.first).is_some());
        // SAFETY: plain query; a stale handle just answers no.
        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        known.captioned =
            captioned_after(known.captioned, !bare, opening, known.filled_now, maximized);
    }
    // Read before its state: seen grown, that is the state of a grown window.
    let gave_up = known.as_ref().is_some_and(|k| k.captioned);
    let growing = bare && seen.first.elapsed() < GROW_WAIT && !grown(hwnd, gave_up);
    if own_full(hwnd, known.as_ref(), destroyed) {
        return;
    }
    let Some(mut known) = known else {
        if !destroyed && counts(hwnd) {
            let maximized = read(hwnd, false).maximized;
            // M9's own full screen is on its way: no open-big fill, no late maximize.
            let entering = arrival::entering(hwnd);
            let put_off = STATE.with_borrow(|s| s.waiting.iter().any(|(k, ..)| *k == key));
            // Held up, Windows delivers its events one by one: decided once the waiting ones are in.
            if (maximized && growing
                || !seen.waited
                    && (put_off
                        || !entering
                            && maximize_unheard(
                                maximized,
                                seen.first,
                                seen.moved_first,
                                Instant::now(),
                            )))
                && decide_later(
                    key,
                    Seen {
                        follow: Causes::default(),
                        ..seen
                    },
                    &if growing {
                        format!("opened hwnd={key:#x} still growing")
                    } else {
                        format!("opened hwnd={key:#x} while held up")
                    },
                )
            {
                return;
            }
            let mut first = WindowState::first_sight(hwnd, Some(seen.first));
            let maximized_at = seen.moved.unwrap_or(seen.first);
            // Shown, then first moved past its grace while wingspan was held up: that maximize.
            let late = !entering && maximized_late(maximized, seen.first, seen.moved_first);
            first.was_maximized &= !late;
            STATE.with_borrow_mut(|s| s.windows.insert(key, first.clone()));
            if late {
                handle(
                    hwnd,
                    Seen {
                        first: maximized_at,
                        follow: Causes::default(),
                        ..seen
                    },
                );
            } else if !entering {
                let since = maximized_at.saturating_duration_since(seen.first);
                fill_first_seen(hwnd, first, seen.first, "opened maximized", Some(since));
            }
        }
        return;
    };
    if !destroyed {
        named(hwnd, &mut known);
    }

    let mut now = read_known(hwnd, destroyed, &known);
    let tracked = spaces::is_full(key);
    settle_fill(hwnd, &mut known, &now, seen.first, tracked);
    if now.maximized && !known.was_maximized {
        seen_recently(known.exe.as_deref(), known.above);
    }
    let mut above_logged = known.above_logged;
    let opening_since = known
        .first_seen
        .filter(|_| !tracked)
        .and_then(|first| opening_at(first, seen.first));
    if let Some(since_seen) = opening_since
        && now.maximized
        && !known.was_maximized
        && !now.gone
    {
        // Still opening: the app restores its remembered maximize; filled, never entered.
        let unnamed = if known.exe.is_none() { " unnamed" } else { "" };
        log!(
            "opened maximized hwnd={key:#x} ms={}{unnamed}",
            since_seen.as_millis()
        );
    }
    let opening = opening_since.is_some();
    if tracked && !now.minimized {
        spaces::awake(hwnd);
    }
    if tracked && settle_full(hwnd, &now, seen.first) {
        record(Pending {
            key,
            known,
            now,
            above_logged,
            tracked,
        });
        return;
    }
    // Before the facts: an answer notes its gesture first, then closes its ticket.
    let hit_pending = fill::hit_pending(key);
    let found = facts(hwnd, &known, &now, opening, seen.first);
    let mut action = decide(found);
    if let Some(above) = known.above
        && !above_logged
        && decide(Facts {
            excluded: listed(&known),
            ..found
        }) == Action::Enter
    {
        // Entered but for `above`: logged the first time only.
        log!(
            "skip hwnd={key:#x} app={} reason={}",
            desktops::app_name(hwnd),
            above.word()
        );
        above_logged = true;
    }
    if action == Action::Leave && now.gone {
        now = shown_again(hwnd, now, destroyed);
        action = decide(facts(hwnd, &known, &now, opening, seen.first));
    }
    if action == Action::Forget && (fill::in_move_size(hwnd) || spaces::screens_stale()) {
        // Dragged or resized: decided once let go (`EVENT_SYSTEM_MOVESIZEEND`); moved with its screen: once that is read again.
        action = Action::Nothing;
    }
    let by_hand = action == Action::Leave && now.maximized && !bare && title_pressed(hwnd);
    if matches!(action, Action::Leave | Action::Forget) && !now.gone && !by_hand {
        // Blocks the message loop for RESTORE_SETTLE; a timer would avoid that if it ever matters.
        thread::sleep(RESTORE_SETTLE);
        now = shown_again(hwnd, read_known(hwnd, destroyed, &known), destroyed);
        action = decide(facts(hwnd, &known, &now, opening, seen.first));
        if action == Action::Forget && (fill::in_move_size(hwnd) || spaces::screens_stale()) {
            action = Action::Nothing;
        }
    }
    let why = match action {
        // Over its whole screen it will be [`own_full`]'s; so said the state read above, if it had grown by then.
        Action::Enter | Action::Fill if growing => {
            Some(format!("maximized hwnd={key:#x} still growing"))
        }
        Action::Enter if hit_pending && !seen.waited => {
            Some(format!("fill: hit-test on hwnd={key:#x} pending"))
        }
        _ => None,
    };
    if let Some(why) = why
        && decide_later(
            key,
            Seen {
                follow: Causes::default(),
                ..seen
            },
            &why,
        )
    {
        // Nothing recorded: decided again once the window has grown, or the double-click's hit-test has had its time.
        return;
    }
    // The un-snap of a snapped window's double-click; its maximize is the next turn's.
    let unsnapped = if action == Action::Nothing
        && !tracked
        && found.enabled
        && !found.excluded
        && now.foreground
        && !(now.gone || now.maximized || now.minimized || now.fullscreen)
        && counts(hwnd)
    {
        fill::unsnapped(hwnd, known.gesture_spent)
    } else {
        Unsnapped::No
    };
    if unsnapped == Unsnapped::Wait
        && !seen.waited
        && decide_later(
            key,
            Seen {
                follow: Causes::default(),
                ..seen
            },
            &format!("fill: un-snap of hwnd={key:#x} pending"),
        )
    {
        return;
    }
    let gesture = fill::gesture(key);
    if action == Action::Enter
        && let Some(age) = stale_gesture(gesture.map(|(_, at)| at), known.gesture_spent, seen.first)
    {
        log!(
            "fill: gesture on hwnd={key:#x} stale ms={}",
            age.as_millis()
        );
    }
    if spends_gesture(known.was_maximized, now.maximized, now.minimized, now.gone) {
        known.gesture_spent = Some(Instant::now());
    }
    let mut pending = Pending {
        key,
        known,
        now,
        above_logged,
        tracked,
    };
    match action {
        Action::Enter if !tracked && counts(hwnd) && spaces::shell_down() => {
            log!(
                "skip hwnd={key:#x} app={} reason=shell-down",
                desktops::app_name(hwnd)
            );
        }
        Action::Enter if !tracked && counts(hwnd) && spaces::is_away() => {
            log!(
                "skip hwnd={key:#x} app={} reason=away",
                desktops::app_name(hwnd)
            );
        }
        Action::Enter if !tracked && counts(hwnd) => {
            if let Some(flight) = start_enter(hwnd, &pending.known, seen.first) {
                fly(flight, hwnd, pending);
                return;
            }
            let _ = enter_standing(hwnd, "instant", plain_how(), seen.first, &mut None);
        }
        Action::Fill => {
            let opened = found.opening && !found.just_filled;
            let dragged = found.trigger == Trigger::Fill
                && gesture.is_some_and(|(g, _)| g == Gesture::DragToTop);
            fill_window(hwnd, &mut pending, opened, dragged);
        }
        Action::Leave if tracked && pending.now.gone => {
            let _ = spaces::end_full_screen(hwnd, Why::Closed, How::Slide);
        }
        Action::Leave if tracked => {
            if let Some(flight) = start_leave(hwnd) {
                fly(flight, hwnd, pending);
                return;
            }
            let _ = spaces::end_full_screen(hwnd, Why::Toggle, plain_how());
        }
        Action::Forget if tracked => {
            let why = if found_moved_screen(hwnd) {
                Why::Screen
            } else {
                let never = never_landed(hwnd);
                if let Some(full) = spaces::full_view(hwnd).filter(|_| never) {
                    let frame = anim::frame_bounds(hwnd).map(bounds);
                    spaces::log_undone(hwnd, "enter", full.done, frame, "ended");
                }
                Why::Moved(spaces::after_move(hwnd, never))
            };
            let _ = spaces::end_full_screen(hwnd, why, How::Instant);
        }
        Action::Nothing if tracked && pending.now.minimized => spaces::minimized(hwnd),
        Action::Nothing | Action::Enter | Action::Leave | Action::Forget => {}
    }
    if spaces::is_full(key) {
        settle_full(hwnd, &read(hwnd, false), seen.first);
    }
    record(pending);
    if unsnapped == Unsnapped::Maximize {
        // Once its place is recorded: the one its next double-click brings back.
        fill::maximize_unsnapped(hwnd);
    }
}

/// The windows covering their screen by themselves whose try at a space is still to come.
fn own_waiting() -> Vec<isize> {
    STATE.with_borrow(|s| s.own.iter().filter(|o| !o.tried).map(|o| o.key).collect())
}

/// A video, a game or a slide show that made itself full screen: a space of its own while it is so ([`own_step`]). True: it is on it, nothing else this turn.
fn own_full(hwnd: HWND, known: Option<&WindowState>, destroyed: bool) -> bool {
    let key = hwnd.0 as isize;
    let look = || known.map_or_else(|| read(hwnd, destroyed), |k| read_known(hwnd, destroyed, k));
    let decide = |now: &Now| {
        let tracked = spaces::is_own(key);
        let here = spaces::screen_of(hwnd);
        let (seen, moved) = STATE.with_borrow(|s| {
            let own = s.own.iter().find(|o| o.key == key);
            let seen = own.map(|o| (o.since.elapsed(), o.tried));
            (seen, own.is_some_and(|o| o.screen != here))
        });
        let covers = now.fullscreen || (tracked || seen.is_some()) && looks(hwnd, still_fullscreen);
        own_step(OwnFacts {
            tracked,
            listed: spaces::space_of(key).is_some(),
            gone: now.gone,
            minimized: now.minimized,
            covers: covers
                && !plain_maximize(
                    now.maximized,
                    no_taskbar(hwnd),
                    known.is_some_and(|k| k.captioned),
                ),
            moved_screen: if tracked {
                found_moved_screen(hwnd)
            } else {
                moved
            },
            foreground: now.foreground,
            seen,
        })
    };
    let forget = || STATE.with_borrow_mut(|s| s.own.retain(|o| o.key != key));
    if spaces::is_full(key) && !spaces::is_own(key) {
        // Full screen by wingspan: rule 5 keeps it so.
        forget();
        return false;
    }
    let mut now = look();
    let mut step = decide(&now);
    if step == OwnStep::Leave {
        if !now.gone {
            if fill::in_move_size(hwnd) || spaces::screens_stale() {
                return true;
            }
            thread::sleep(RESTORE_SETTLE);
            now = look();
        }
        now = shown_again(hwnd, now, destroyed);
        step = decide(&now);
    }
    match step {
        OwnStep::Nothing => {}
        OwnStep::Wait => note_own(hwnd, false),
        OwnStep::Drop => forget(),
        OwnStep::Enter => enter_own(hwnd, known),
        OwnStep::Leave => {
            let (why, how) = if now.gone {
                (Why::Closed, How::Slide)
            } else if found_moved_screen(hwnd) {
                (Why::Screen, How::Instant)
            } else {
                (Why::Own, How::Instant)
            };
            if spaces::end_full_screen(hwnd, why, how).is_ok() {
                forget();
                if why == Why::Screen {
                    // Still covering, another screen: a new one there.
                    note_own(hwnd, false);
                }
            }
        }
    }
    if spaces::is_own(key) {
        if now.minimized {
            spaces::minimized(hwnd);
        } else {
            spaces::awake(hwnd);
        }
        return true;
    }
    false
}

/// Seen covering its screen by itself from now on; `tried`: left as it is.
fn note_own(hwnd: HWND, tried: bool) {
    let own = Own {
        key: hwnd.0 as isize,
        screen: spaces::screen_of(hwnd),
        since: Instant::now(),
        tried,
    };
    let due = own.since + OWN_SETTLE;
    STATE.with_borrow_mut(|s| {
        s.own.retain(|o| o.key != own.key);
        s.own.push(own);
    });
    if !tried {
        look_later(due);
    }
}

/// Its one try, unless something passing stands in the way (paused, away, Explorer gone): then the next look.
fn enter_own(hwnd: HWND, known: Option<&WindowState>) {
    let key = hwnd.0 as isize;
    let (enabled, excluded) = enabled_and_excluded(hwnd);
    if !enabled || spaces::is_away() || spaces::shell_down() || arrival::entering(hwnd) {
        return;
    }
    STATE.with_borrow_mut(|s| {
        for own in s.own.iter_mut().filter(|o| o.key == key) {
            own.tried = true;
        }
    });
    if excluded {
        return;
    }
    let turned = known.is_some_and(|k| k.frames.restored.is_some());
    if takes_space(covering(hwnd, turned)) {
        let _ = spaces::enter_own(hwnd);
    } else {
        log!(
            "skip hwnd={key:#x} app={} reason=overlay",
            desktops::app_name(hwnd)
        );
    }
}

fn covering(hwnd: HWND, turned: bool) -> Covering {
    // SAFETY: plain queries; a stale handle reads as zero.
    let (ex, owned, desktop) = unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        (ex, owned, GetShellWindow())
    };
    let pid = |h: HWND| {
        let mut pid = 0;
        // SAFETY: plain query; `pid` outlives it.
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        pid
    };
    let has = |bits: WINDOW_EX_STYLE| ex & bits.0 != 0;
    let exe = desktops::exe_file_name(hwnd).unwrap_or_default();
    Covering {
        turned,
        click_through: has(WS_EX_TRANSPARENT),
        see_through: has(WS_EX_LAYERED) || has(WS_EX_TOPMOST) && has(WS_EX_NOREDIRECTIONBITMAP),
        button: !owned || has(WS_EX_APPWINDOW),
        shell: is_shell_cover(&exe) || pid(hwnd) == pid(desktop),
    }
}

/// As big as a maximized window is at least; one that `gave_up` its title bar may be that already, filled, and is on its way to the whole screen.
fn grown(hwnd: HWND, gave_up: bool) -> bool {
    fill::measure(hwnd)
        .zip(fill::screen_of(hwnd))
        .is_none_or(|((rect, _), (monitor, work))| {
            covers(rect, if gave_up { monitor } else { work })
        })
}

/// A press this long ago at most is the one that maximized the window.
const TITLE_PRESS: Duration = Duration::from_secs(1);

/// The height at 96 dpi of a full-screen window's title bar, an app's own too: Chromium's tabs are 41 px.
const TITLE_BAND: i32 = 48;

/// Pressed just now where a full-screen window has its title bar: its maximize that follows is by hand.
fn title_pressed(hwnd: HWND) -> bool {
    // SAFETY: plain query; a stale handle answers 0.
    let dpi = unsafe { GetDpiForWindow(hwnd) } as i32;
    let band = fill::screen_of(hwnd).map(|(monitor, _)| RECT {
        left: monitor.left,
        top: monitor.top,
        right: monitor.right,
        bottom: monitor.top + TITLE_BAND * dpi / 96,
    });
    Instant::now()
        .checked_sub(TITLE_PRESS)
        .is_some_and(|since| fill::pressed_on(hwnd.0 as isize, since, band))
}

/// Its screen's work area is the whole screen: a maximized window covers it like any other.
fn no_taskbar(hwnd: HWND) -> bool {
    fill::screen_of(hwnd).is_some_and(|(monitor, work)| monitor == work)
}

/// Right after an enter, a frame off its monitor, or a cover undone (not maximized, but at its maximized rect), is placed again once (true: nothing else this turn); covering, settled.
fn settle_full(hwnd: HWND, now: &Now, happened: Instant) -> bool {
    let Some(full) = spaces::full_view(hwnd) else {
        return false;
    };
    if now.gone || now.minimized || now.maximized || now.fullscreen {
        return false;
    }
    let frame = anim::frame_bounds(hwnd).map(bounds);
    let covering = frame.is_some_and(|f| covers(f, full.monitor));
    let undone = !covering && at_maximized(hwnd, frame);
    if full.settled && !undone {
        return false;
    }
    let fresh = just_entered(hwnd, &full, happened);
    let waiting = undone && !full.settled && full.done.elapsed() < LAND_WAIT;
    let can_correct = fresh
        && !waiting
        && if undone {
            !full.again
        } else {
            !full.corrected && frame.is_some_and(|f| correctable(f, full.monitor))
        }
        && !fill::in_move_size(hwnd)
        && spaces::screen_of(hwnd).as_ref() == Some(&full.screen);
    // A cover placed with guessed borders is off (a pixel, or oversize): corrected once to the exact monitor.
    if spaces::geometry_owned(hwnd.0 as isize)
        || frame == Some(full.monitor)
        || (covering && !can_correct)
    {
        spaces::settled(hwnd);
        return false;
    }
    if fresh {
        look_later(
            full.done
                + if waiting && !full.again {
                    LAND_WAIT
                } else {
                    LAND_END
                },
        );
    }
    if !can_correct {
        return false;
    }
    fill::move_frame(hwnd, full.monitor);
    if undone {
        spaces::log_undone(hwnd, "enter", full.done, frame, "placed again");
        spaces::placed_again(hwnd);
        look_later(Instant::now() + LAND_END);
    } else {
        spaces::corrected(hwnd);
    }
    true
}

/// The enter's last placings, its title bar's among them, while its overlay hides them; what is not done then comes after, seen.
fn settle_covered(hwnd: HWND) {
    let look = || settle_full(hwnd, &read(hwnd, false), Instant::now());
    if look() {
        until(RESTORE_SETTLE, || {
            look();
            spaces::full_view(hwnd).is_none_or(|full| full.settled)
        });
    }
}

/// Its enter was done less than [`FILL_SETTLE`] ago, and no press on it came since it began.
fn just_entered(hwnd: HWND, full: &spaces::FullView, happened: Instant) -> bool {
    happened.saturating_duration_since(full.done) < FILL_SETTLE && !pressed_since(hwnd, full)
}

fn pressed_since(hwnd: HWND, full: &spaces::FullView) -> bool {
    fill::last_press(hwnd.0 as isize).is_some_and(|at| at > full.entered)
}

fn at_maximized(hwnd: HWND, frame: Option<Bounds>) -> bool {
    frame
        .zip(fill::screen_of(hwnd))
        .is_some_and(|(frame, (_, work))| at_maximized_rect(frame, work))
}

/// One more look at the full screens that have not landed.
fn look_later(at: Instant) {
    STATE.with_borrow_mut(|s| s.looks.ask(at));
    set_land_timer();
}

/// To the next look; none left, no timer.
fn set_land_timer() {
    let (window, next) = STATE.with_borrow(|s| (s.timer_window, s.looks.next()));
    let Some(next) = next else {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, LAND_TIMER) };
        return;
    };
    let left = next.saturating_duration_since(Instant::now());
    // Rounded up: never early.
    let ms = u32::try_from(left.as_millis()).map_or(u32::MAX, |ms| ms + 1);
    // SAFETY: a window of this thread; a timer with this id is replaced.
    if unsafe { SetTimer(window, LAND_TIMER, ms, None) } == 0 {
        log!(
            "no timer to look at a full screen again: {}",
            windows::core::Error::from_win32()
        );
    }
}

/// A window just put back at a leave: its app may be busy with the maximize that ended it.
pub fn look_at_leave() {
    look_later(Instant::now() + LAND_WAIT);
}

fn on_land_timer() {
    STATE.with_borrow_mut(|s| s.looks.done(Instant::now()));
    set_land_timer();
    if !exclusive(|| spaces::put_back_again(LAND_WAIT)) {
        look_later(Instant::now() + LAND_RETRY);
    }
    for h in spaces::unsettled().into_iter().chain(own_waiting()) {
        observe(
            HWND(h as *mut _),
            false,
            None,
            Instant::now(),
            Causes::default(),
        );
    }
}

/// It never covered its monitor, or its app undid that at once, and no press moved it: back to its old place.
fn never_landed(hwnd: HWND) -> bool {
    spaces::full_view(hwnd).is_some_and(|full| {
        let undone = || at_maximized(hwnd, anim::frame_bounds(hwnd).map(bounds));
        let at_once = || just_entered(hwnd, &full, Instant::now()) && undone();
        !pressed_since(hwnd, &full)
            && (still_landing(full.settled || full.landed, full.done.elapsed()) || at_once())
    })
}

fn found_moved_screen(hwnd: HWND) -> bool {
    spaces::full_view(hwnd)
        .is_some_and(|f| spaces::screen_of(hwnd).is_some_and(|now| now != f.screen))
}

fn bounds(r: Rect) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// Recorded as it is then: maximized still while its app has not taken the Fill up yet.
fn fill_window(hwnd: HWND, pending: &mut Pending, opened: bool, dragged: bool) {
    let key = hwnd.0 as isize;
    let known = &mut pending.known;
    // Opened, dragged or snapped: a later Fill puts back the place Windows holds, not a frame seen meanwhile.
    let before = if opened { None } else { known.frames.restored };
    match fill::apply(
        hwnd,
        before,
        known.frames.place,
        known.filled,
        opened || dragged || fill::maximized_from_snap(hwnd),
        known.filled_now,
    ) {
        Ok(fill::Applied {
            to,
            settle,
            remember,
            filled,
        }) => {
            known.filled = remember;
            known.filled_at = Some(Instant::now());
            known.fill_target = settle;
            known.captioned = has_caption(hwnd);
            known.settle = if settle.is_some() {
                Settle::Landing
            } else {
                Settle::Done
            };
            // Set by a Fill, cleared by a put-back; `record` clears it once seen elsewhere.
            known.filled_now = filled;
            known.fill_settled = None;
            pending.now = read_known(hwnd, false, known);
            log!(
                "fill hwnd={key:#x} app={} to={},{},{},{}",
                desktops::app_name(hwnd),
                to.left,
                to.top,
                to.right,
                to.bottom
            );
        }
        Err(e) => log!("fill failed hwnd={key:#x}: {e}"),
    }
}

/// Maximized at first sight (opened so, or so at the start): decided as a maximize while opening.
fn fill_first_seen(
    hwnd: HWND,
    mut known: WindowState,
    at: Instant,
    why: &str,
    since: Option<Duration>,
) {
    named(hwnd, &mut known);
    let now = read(hwnd, false);
    let key = hwnd.0 as isize;
    if now.maximized && !now.minimized && !now.gone {
        // Before deciding: an unnamed one is left alone (see `facts`), and the log says why.
        let ms = since.map_or(String::new(), |d| format!(" ms={}", d.as_millis()));
        let unnamed = if known.exe.is_none() { " unnamed" } else { "" };
        log!("{why} hwnd={key:#x}{ms}{unnamed}");
    }
    let found = Facts {
        was_maximized: false,
        ..facts(hwnd, &known, &now, true, at)
    };
    if decide(found) != Action::Fill {
        return;
    }
    known.gesture_spent = Some(Instant::now());
    let above_logged = known.above_logged;
    let mut pending = Pending {
        key,
        known,
        now,
        above_logged,
        tracked: false,
    };
    fill_window(hwnd, &mut pending, true, false);
    record(pending);
}

/// After the settings, so paused or excluded ones stay maximized; replayed (P14) and folded-in full screens are not filled.
fn fill_existing() {
    let windows: Vec<(isize, WindowState)> = STATE.with_borrow(|s| {
        s.windows
            .iter()
            .filter(|&(&key, _)| {
                !spaces::maximized_by_wingspan(HWND(key as *mut _)) && !spaces::is_full(key)
            })
            .map(|(&key, w)| (key, w.clone()))
            .collect()
    });
    let now = Instant::now();
    for (key, known) in windows {
        fill_first_seen(HWND(key as *mut _), known, now, "maximized at start", None);
    }
}

/// One correction when seen normal, then where it settled; over by [`FILL_SETTLE`], [`SETTLE_CAP`] or full screen.
fn settle_fill(hwnd: HWND, known: &mut WindowState, now: &Now, happened: Instant, full: bool) {
    let (Some(target), Some(filled_at)) = (known.fill_target, known.filled_at) else {
        known.settle = Settle::Done;
        return;
    };
    if known.settle == Settle::Done {
        return;
    }
    let age = filled_at.elapsed();
    let late = happened.saturating_duration_since(filled_at) >= FILL_SETTLE;
    let over = late || age >= SETTLE_CAP;
    if full || now.gone || now.minimized || now.fullscreen {
        known.settle = Settle::Done;
        return;
    }
    if now.maximized {
        // Not yet seen normal, it is still on its way; else it is maximized again (the fight).
        let landing = known.settle == Settle::Landing && known.was_maximized;
        if over || !landing {
            known.settle = Settle::Done;
        }
        return;
    }
    let Some(frame) = anim::frame_bounds(hwnd) else {
        if over {
            known.settle = Settle::Done;
        }
        return;
    };
    let step = settle_step(
        known.settle,
        known.fill_settled.map(bounds),
        bounds(frame),
        bounds(target),
        over,
        late,
    );
    known.settle = step.settle;
    if step.here {
        known.fill_settled = Some(frame);
    }
    if step.correct && !fill::correct(hwnd, target, frame) {
        // The event of that move is still to come: corrected then.
        known.settle = Settle::Landing;
    }
}

/// What an animated action needs to be under way, before it has a window to record.
struct Asked {
    seq: u64,
    stage: Stage,
    asked: Instant,
    job: Job,
}

/// It holds the turn until it is over; `pending` is recorded then.
fn fly(begun: Asked, hwnd: HWND, pending: Pending) {
    STATE.with_borrow_mut(|s| {
        s.flight = Some(Flight {
            seq: begun.seq,
            stage: begun.stage,
            hwnd,
            asked: begun.asked,
            up: None,
            job: begun.job,
            button: None,
            pending,
        });
    });
}

/// Forgets a gone window that is not full screen: shown again later, it counts as seen first.
fn record(pending: Pending) {
    let Pending {
        key,
        known,
        now,
        above_logged,
        tracked: was_tracked,
    } = pending;
    let hwnd = HWND(key as *mut _);
    let tracked = spaces::is_full(key);
    let place = fill::normal_place(hwnd);
    let frame = frame_now(hwnd, &now);
    let frames = frames_after(known.frames, &now, frame, place);
    let filled_now = still_filled(&known, &now, frame, tracked);
    arm_if_filled(hwnd, &known, filled_now, &now, frame);
    if !now.maximized && !now.minimized && !now.gone {
        spaces::not_maximized(hwnd);
    }
    STATE.with_borrow_mut(|s| {
        if now.gone && !tracked {
            s.windows.remove(&key);
            return;
        }
        // Entered or left since the turn or flight began: the maximize seen is the one its placement undid.
        let was_maximized = was_tracked == tracked
            && was_maximized_after(
                known.was_maximized,
                now.maximized,
                now.minimized,
                now.fullscreen,
                tracked && !known.captioned,
            );
        s.windows.insert(
            key,
            WindowState {
                was_maximized,
                exe: known.exe,
                above: known.above,
                above_logged,
                first_seen: known.first_seen,
                frames,
                filled: known.filled,
                filled_at: known.filled_at,
                fill_target: known.fill_target,
                captioned: known.captioned,
                settle: known.settle,
                filled_now,
                fill_settled: known.fill_settled,
                gesture_spent: known.gesture_spent,
            },
        );
    });
}

/// The filled flag after a turn ([`filled_after`]), from what the turn saw.
fn still_filled(known: &WindowState, now: &Now, frame: Option<Rect>, full_screen: bool) -> bool {
    filled_after(FilledFacts {
        flag: known.filled_now,
        settling: known.settle != Settle::Done,
        age: known.filled_at.map_or(Duration::MAX, |at| at.elapsed()),
        maximized: now.maximized,
        minimized: now.minimized,
        gone: now.gone,
        frame: frame.map(fill::bounds),
        target: known.fill_target.map(fill::bounds),
        settled: known.fill_settled.map(fill::bounds),
        full_screen,
    })
}

/// Rule 1's two settings for a new window (M9's arrival): enabled, and excluded (listed or running above).
pub(crate) fn enabled_and_excluded(hwnd: HWND) -> (bool, bool) {
    let exe = desktops::exe_file_name(hwnd);
    let above = desktops::runs_above(hwnd).is_some();
    STATE.with_borrow(|s| {
        let listed = exe.is_some_and(|exe| s.settings.is_excluded(&exe));
        (s.settings.enabled, listed || above)
    })
}

fn listed(known: &WindowState) -> bool {
    STATE.with_borrow(|s| {
        known
            .exe
            .as_deref()
            .is_some_and(|exe| s.settings.is_excluded(exe))
    })
}

/// A window whose program runs above wingspan counts as excluded; `happened`: the turn's first event.
fn facts(hwnd: HWND, known: &WindowState, now: &Now, opening: bool, happened: Instant) -> Facts {
    let enabled = STATE.with_borrow(|s| s.settings.enabled);
    let key = hwnd.0 as isize;
    let full = spaces::full_view(hwnd);
    // Placed by another module (M11's title bar): it covers, wherever it is.
    let owned = full.is_some() && spaces::geometry_owned(key);
    let frame = anim::frame_bounds(hwnd).map(bounds);
    Facts {
        enabled,
        // Unnamed while opening, it may be an excluded app (a Store frame before its app is in it).
        excluded: listed(known) || known.above.is_some() || (opening && known.exe.is_none()),
        tracked: full.is_some(),
        gone: now.gone,
        covering: owned
            || full
                .as_ref()
                .is_some_and(|f| frame.is_some_and(|frame| covers(frame, f.monitor))),
        moved_screen: !owned
            && full
                .as_ref()
                .is_some_and(|f| spaces::screen_of(hwnd).is_some_and(|screen| screen != f.screen)),
        just_entered: full
            .as_ref()
            .is_some_and(|f| just_entered(hwnd, f, happened)),
        landing: full
            .as_ref()
            .is_some_and(|f| !f.settled && just_entered(hwnd, f, happened)),
        // A maximize wingspan made (show-all, the start's replay) is no maximize by hand.
        was_maximized: known.was_maximized || spaces::maximized_by_wingspan(hwnd),
        maximized: now.maximized,
        minimized: now.minimized,
        fullscreen: now.fullscreen,
        foreground: now.foreground,
        opening,
        trigger: trigger_for(
            fill::gesture(key).map(|(_, at)| at),
            known.gesture_spent,
            happened,
        ),
        just_filled: just_filled(known.filled_at, fill::last_press(key), happened),
    }
}

/// Animation is not `off`: a hidden title bar slides in and out (M11, R9).
pub fn animates() -> bool {
    STATE.with_borrow(|s| s.settings.animation != Animation::Off)
}

/// Rule 1 with `animation = mac`: the grow from its last restored frame to its monitor; `None`: instant.
fn start_enter(hwnd: HWND, known: &WindowState, event_at: Instant) -> Option<Asked> {
    let key = hwnd.0 as isize;
    let animator = animator_for_action()?;
    if let Some(why) = motion::windows_still(anim::windows_animates()) {
        log!(
            "anim: skipped hwnd={key:#x} us={}: {why}; instant",
            log::micros()
        );
        return None;
    }
    let asked = enter_place(hwnd, known.frames.restored).and_then(|place| {
        let hides = titlebar::will_hide(hwnd);
        animator.enter(hwnd, place, (event_at, hides), spaces::enter_slide(hwnd))
    });
    match asked {
        Ok((seq, asked)) => {
            arm_watchdog(asked);
            log!(
                "anim: asked hwnd={key:#x} us={} what=enter seq={seq} watchdog=armed",
                log::micros()
            );
            Some(Asked {
                seq,
                stage: Stage::EnterAsked,
                asked,
                job: Job::Enter,
            })
        }
        Err(why) => {
            log!(
                "anim: failed hwnd={key:#x} us={}: {why}; instant",
                log::micros()
            );
            None
        }
    }
}

/// From the restored frame as last seen to its monitor, where full screen puts it; or why it cannot.
fn enter_place(hwnd: HWND, restored: Option<Rect>) -> Result<(Rect, Rect, Rect), String> {
    let from = restored.ok_or("no restored frame")?;
    let monitor = anim::monitor_of(hwnd).ok_or("no monitor")?;
    if !motion::usable_start(from, monitor) {
        return Err("the restored frame is mostly off its monitor".to_owned());
    }
    Ok((from, monitor, monitor))
}

/// `None` (instant) for a window on a hidden space, or no animator.
fn start_leave(hwnd: HWND) -> Option<Asked> {
    let animator = animator_for_action()?;
    if anim::cloaked(hwnd) {
        return None;
    }
    let key = hwnd.0 as isize;
    // No slide to show (its space is not the one shown): instant.
    let slide = spaces::leave_slide(hwnd)?;
    // From the whole screen, as it was, to its old place.
    let asked = match (spaces::old_frame(hwnd), anim::monitor_of(hwnd)) {
        (Some(old), Some(monitor)) => {
            animator.leave(hwnd, (monitor, anim::rect_of(old), monitor), slide)
        }
        (None, _) => Err("no old frame".to_owned()),
        (_, None) => Err("no monitor".to_owned()),
    };
    match asked {
        Ok((seq, asked)) => {
            arm_watchdog(asked);
            log!(
                "anim: asked hwnd={key:#x} us={} what=leave seq={seq} watchdog=armed",
                log::micros()
            );
            Some(Asked {
                seq,
                stage: Stage::LeaveAsked,
                asked,
                job: Job::Leave,
            })
        }
        Err(why) => {
            log!(
                "anim: failed hwnd={key:#x} us={}: {why}; instant",
                log::micros()
            );
            None
        }
    }
}

/// Visible top-level windows with a maximize box (Snap needs one), except tool windows and ours.
fn counts(hwnd: HWND) -> bool {
    // SAFETY: plain queries; a stale handle just answers no.
    unsafe {
        if GetAncestor(hwnd, GA_ROOT) != hwnd || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if style & WS_MAXIMIZEBOX.0 == 0 || ex_style & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid != 0 && pid != GetCurrentProcessId()
    }
}

pub(crate) fn fullscreen(hwnd: HWND) -> bool {
    looks(hwnd, is_fullscreen)
}

/// `rule` ([`is_fullscreen`], [`still_fullscreen`]) of its rect, its monitor and whether it has a caption.
fn looks(hwnd: HWND, rule: fn(Bounds, Bounds, bool) -> bool) -> bool {
    let mut rect = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `rect` and `monitor` outlive the calls.
    unsafe {
        let handle = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if handle.is_invalid()
            || GetWindowRect(hwnd, &mut rect).is_err()
            || !GetMonitorInfoW(handle, &mut monitor).as_bool()
        {
            return false;
        }
    }
    let bounds = |r: RECT| Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    rule(bounds(rect), bounds(monitor.rcMonitor), has_caption(hwnd))
}

fn has_caption(hwnd: HWND) -> bool {
    // SAFETY: plain query; a stale handle reads as no caption.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    style & WS_CAPTION.0 == WS_CAPTION.0
}

/// For a minimized window: whether it will come back maximized.
fn maximized_at_first_sight(hwnd: HWND) -> bool {
    // SAFETY: plain queries; `placement` outlives the call.
    unsafe {
        if !IsIconic(hwnd).as_bool() {
            return IsZoomed(hwnd).as_bool();
        }
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        GetWindowPlacement(hwnd, &mut placement).is_ok()
            && placement.flags.0 & WPF_RESTORETOMAXIMIZED.0 != 0
    }
}

/// Rule 7's second half; at login windows get the opening grace, else count as opened long ago.
pub fn record_existing(at_login: bool) {
    let first_seen = at_login.then(Instant::now);
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only runs during this call, while `found` lives.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    for hwnd in found {
        // Rule 7: full screen by itself already, it stays on the space shown.
        if spaces::space_of(hwnd.0 as isize).is_some() && fullscreen(hwnd) {
            note_own(hwnd, true);
        }
        if counts(hwnd) {
            let state = WindowState::first_sight(hwnd, first_seen);
            STATE.with_borrow_mut(|s| {
                s.windows.entry(hwnd.0 as isize).or_insert(state);
            });
        }
    }
}

unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the `Vec` that `record_existing` passed in.
    unsafe { (*(found.0 as *mut Vec<HWND>)).push(hwnd) };
    TRUE
}
