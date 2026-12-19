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
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, EnumWindows,
    GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, KillTimer, OBJID_WINDOW, PostMessageW, SetForegroundWindow,
    SetTimer, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE,
    WPF_RESTORETOMAXIMIZED, WS_CAPTION, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX,
};

use windows::core::GUID;

use crate::anim::{self, Animator, WATCHDOG};
use crate::decide::{
    Above, Action, Back, Bounds, FILL_SETTLE, Facts, FilledFacts, Gesture, HIT_WAIT, SETTLE_CAP,
    Trigger, arm_with, correct_wanted, decide, earliest, filled_after, is_fullscreen, just_filled,
    maximized_late, may_request_focus, opening_at, seen_fullscreen, spends_gesture, stale_gesture,
    ticks_ago, trigger_for, unpack_frame, was_maximized_after,
};
use crate::desktops::{self, Pair};
use crate::fill;
use crate::log;
use crate::motion::{self, Effect, Event, Rect, Skip, Stage, Watchdog};
use crate::settings::{self, Animation, Settings};
use crate::switches::REORDER_DELAY;
use crate::tray::{self, TrayState};

#[derive(Debug, Clone)]
struct WindowState {
    /// See [`Facts::was_maximized`].
    was_maximized: bool,
    tracked: Option<Pair>,
    /// Leave postponed (Explorer away): stays tracked even if gone; retried next event or look.
    postponed: bool,
    /// Enter count at its enter: the late reorder places those since its last pass, in order.
    entered: u64,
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
    filled: Option<Back>,
    /// When wingspan last filled it (or put it back): see [`Facts::just_filled`].
    filled_at: Option<Instant>,
    /// The frame its last Fill asked for; kept (stale) once the flag clears: "filled" is `filled_now`.
    fill_target: Option<Rect>,
    /// How far its last Fill has settled ([`settle_fill`]).
    settle: Settle,
    /// wingspan filled it and has not seen it elsewhere since (M7.1-R6): a Fill puts it back.
    filled_now: bool,
    /// The frame DWM reported once its last Fill settled: it is still filled there.
    fill_settled: Option<Rect>,
    /// When a turn last saw its maximized state change: Fill gestures before are spent.
    gesture_spent: Option<Instant>,
}

/// A Fill on its way: [`settle_fill`] corrects it once, then notes the frame it settled at.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Settle {
    /// Settled, or no Fill: nothing more to do.
    #[default]
    Done,
    /// Asked for, not yet seen normal.
    Landing,
    /// Corrected once: the next other frame DWM reports is where it settled.
    Corrected,
}

impl WindowState {
    fn first_sight(hwnd: HWND, first_seen: Option<Instant>) -> WindowState {
        let was_maximized = maximized_at_first_sight(hwnd);
        // SAFETY: plain query.
        let minimized = unsafe { IsIconic(hwnd) }.as_bool();
        let restored = (!was_maximized && !minimized && !fullscreen(hwnd))
            .then(|| anim::frame_bounds(hwnd))
            .flatten();
        WindowState {
            was_maximized,
            tracked: None,
            postponed: false,
            entered: 0,
            exe: desktops::exe_file_name(hwnd).map(Rc::from),
            above: desktops::runs_above(hwnd),
            above_logged: false,
            first_seen,
            frames: Frames {
                restored,
                maximized: None,
            },
            filled: None,
            filled_at: None,
            fill_target: None,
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
    /// While it is tracked and maximized: its frame then.
    pub maximized: Option<Rect>,
}

/// Its frame now as DWM draws it; `None` if gone, minimized, fullscreen, or DWM does not say.
fn frame_now(hwnd: HWND, now: &Now) -> Option<Rect> {
    let shown = !now.gone && !now.minimized && !now.fullscreen;
    shown.then(|| anim::frame_bounds(hwnd)).flatten()
}

/// Where DWM does not say, the frame seen before stays; `frame`: [`frame_now`].
fn frames_after(known: Frames, now: &Now, frame: Option<Rect>, tracked: bool) -> Frames {
    let restored = match frame {
        Some(frame) if !now.maximized => Some(frame),
        _ => known.restored,
    };
    let maximized = match (tracked, frame) {
        (false, _) => None,
        (true, Some(frame)) if now.maximized => Some(frame),
        (true, _) => known.maximized,
    };
    Frames {
        restored,
        maximized,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    /// The desktop API did not answer (or hooking failed): stock Windows until the look succeeds.
    #[default]
    Idle,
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
    /// A window (or the late reorder, the start, the look, or a quit) holds the turn.
    busy: bool,
    /// Windows whose events arrived while busy (see [`Seen`]).
    queue: VecDeque<(isize, Seen)>,
    /// Maximizes waiting for a double-click's hit-test ([`wait_for_hit`]), with when they are due.
    waiting: Vec<(isize, Seen, Instant)>,
    hit_timer_set: bool,
    /// Doing an action's work now, not waiting in the message loop for an animation's next message.
    working: bool,
    /// The animated enter or leave under way; it holds the turn (`busy`) until it is over.
    flight: Option<Flight>,
    /// A quit was asked for while busy: it runs once that is done.
    quit_asked: bool,
    /// wingspan's window: its message loop gets the timers.
    timer_window: HWND,
    /// The late reorder's timer is running.
    timer_set: bool,
    probe_set: bool,
    /// Failed enters' desktops Explorer was away to remove, with each home; the look removes them.
    strays: Vec<Pair>,
    /// The start's sweep was put off (Explorer away or starting); the look runs it once it answers.
    sweep_due: bool,
    enters: u64,
    /// `enters` when the late reorder last finished: the next pass places windows entered since.
    placed: u64,
    /// Passes since `placed` moved on or a window entered: each made one move of a longer plan.
    passes: usize,
    /// Started at sign-in (`--login`): existing windows may still be opening ([`record_existing`]).
    at_login: bool,
    /// Apps seen in front or maximized, most recent first (see [`recent_apps`]).
    recent: Vec<String>,
    /// The animation thread, started when `animation = mac` was first in force ([`set_settings`]).
    animator: Option<Rc<Animator>>,
    watchdog_set: bool,
    /// Windows the hook dragged away ([`on_dragged`]): their next turn forgets their Fill first.
    dragged: Vec<isize>,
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
    /// It waited once for a double-click's hit-test already ([`wait_for_hit`]).
    waited: bool,
}

impl Seen {
    /// A turn no event asked for (a postponed leave tried again).
    fn now() -> Seen {
        Seen {
            destroyed: false,
            first: Instant::now(),
            moved_first: None,
            moved: None,
            waited: false,
        }
    }

    /// One turn for both.
    fn merge(&mut self, other: Seen) {
        self.destroyed |= other.destroyed;
        self.first = self.first.min(other.first);
        self.moved_first = earliest(self.moved_first, other.moved_first);
        self.moved = self.moved.max(other.moved);
        self.waited |= other.waited;
    }
}

/// The engine's side of an animated enter or leave ([`motion::step`]), from ask to overlay gone.
struct Flight {
    /// The animation's number (the thread's messages carry it).
    seq: u64,
    stage: Stage,
    hwnd: HWND,
    /// When it was asked for: the watchdog counts from here.
    asked: Instant,
    job: Job,
    /// What [`record`] notes about the window once it is over.
    pending: Pending,
}

/// What an animated action has to do, and what came of it so far.
enum Job {
    Enter {
        /// The window's home, looked up once, before the overlay came up.
        home: GUID,
        app: String,
        pair: Option<Pair>,
        /// `Some(Some(pair))` tracked, `Some(None)` failed and undone, `None` not over yet.
        outcome: Option<Option<Pair>>,
    },
    Leave {
        pair: Pair,
        /// `Some(true)` done, `Some(false)` postponed (Explorer away), `None` not run yet.
        outcome: Option<bool>,
    },
}

impl Flight {
    fn entering(&self) -> bool {
        matches!(self.job, Job::Enter { .. })
    }

    fn outcome(&self) -> Outcome {
        match &self.job {
            Job::Enter { outcome, .. } => Outcome::entered(outcome.flatten()),
            Job::Leave { pair, outcome } => match outcome {
                Some(done) => Outcome::left(*done, *pair),
                // Never run: still tracked; its next event decides again.
                None => Outcome {
                    tracked: Some(*pair),
                    entered: false,
                    postponed: false,
                },
            },
        }
    }
}

/// What [`handle`] found, for [`record`] once the action is over.
struct Pending {
    key: isize,
    known: WindowState,
    now: Now,
    above_logged: bool,
}

struct Outcome {
    tracked: Option<Pair>,
    entered: bool,
    postponed: bool,
}

impl Outcome {
    fn entered(pair: Option<Pair>) -> Outcome {
        Outcome {
            tracked: pair,
            entered: pair.is_some(),
            postponed: false,
        }
    }

    /// A leave of the window tracked with `pair`: `done`, or postponed.
    fn left(done: bool, pair: Pair) -> Outcome {
        Outcome {
            tracked: (!done).then_some(pair),
            entered: false,
            postponed: !done,
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

const REORDER_TIMER: usize = 1;
/// The look's timer; ids share our window (settings reload 2, tray 4, updater 6).
const PROBE_TIMER: usize = 3;
const WATCHDOG_TIMER: usize = 5;
/// Maximizes waiting for a hit-test ([`wait_for_hit`]); M7.1's range is 7 to 19.
const HIT_TIMER: usize = 7;

/// How often wingspan looks at the desktop API while idle, or while waiting for Explorer.
pub const PROBE_EVERY: Duration = Duration::from_secs(10);

/// This thread must run a message loop; `window` passes `watch`'s `WM_TIMER`s to [`on_timer`].
pub fn start(window: HWND, at_login: bool) {
    STATE.with_borrow_mut(|s| {
        s.timer_window = window;
        s.at_login = at_login;
    });
    exclusive(|| {
        let idle = match desktops::api_ok() {
            Ok(count) => begin(count)
                .err()
                .map(|e| format!("window events unavailable: {e}")),
            Err(e) => Some(format!("virtual desktop API unavailable: {e}")),
        };
        if let Some(why) = idle {
            // Once: the looks that find it still so say nothing.
            log!("idle: {why}");
            tray::set_state(TrayState::Unavailable);
            start_probe();
        }
    });
}

/// Fails silently if hooking fails (stays idle); a sweep finding Explorer away is left to the look.
fn begin(count: u32) -> Result<(), String> {
    let swept = desktops::sweep_leftovers(&[]);
    STATE.with_borrow_mut(|s| s.sweep_due = swept.put_off.is_some());
    if let Some(why) = &swept.put_off {
        log!("leftover sweep put off: {why}; Explorer is away, trying again later");
        start_probe();
    }
    record_existing(STATE.with_borrow(|s| s.at_login));
    hook()?;
    log!("ready: {} desktops", count.saturating_sub(swept.removed));
    STATE.with_borrow_mut(|s| s.phase = Phase::Ready);
    let window = STATE.with_borrow(|s| s.timer_window);
    // No window event is handled before this returns, so every decision sees these settings.
    settings::start_reload(window);
    fill_existing();
    crate::autostart::ask_if_first_run(window);
    Ok(())
}

/// Cloaking events show at once a tracked window moved to another desktop by hand (rule 6).
fn hook() -> Result<(), String> {
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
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

/// Moves no window; the first `animation = mac` starts the animation thread without waiting.
pub fn set_settings(settings: &Settings) {
    let (phase, start_animator) = STATE.with_borrow_mut(|s| {
        s.settings = settings.clone();
        let start = (settings.animation == Animation::Mac
            && s.animator.is_none()
            && s.phase != Phase::Stopped)
            .then_some(s.timer_window);
        (s.phase, start)
    });
    if let Some(window) = start_animator {
        let animator = anim::start(window);
        STATE.with_borrow_mut(|s| s.animator = Some(Rc::new(animator)));
    }
    if phase == Phase::Ready {
        tray::set_state(if settings.enabled {
            TrayState::Running
        } else {
            TrayState::Paused
        });
        arm_filled();
    }
}

/// Paused, no drag gives a size back (stock Windows); on again, every filled window is armed.
fn arm_filled() {
    let (enabled, filled) = STATE.with_borrow(|s| {
        let filled: Vec<(isize, WindowState)> = s
            .windows
            .iter()
            .filter(|(_, w)| w.filled_now)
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

/// Rule 8: windows home (newest first), marked desktops gone; if busy, false and `WM_CLOSE` again.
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
    stop();
    if was != Phase::Ready {
        return;
    }
    let mut tracked: Vec<(u64, isize, Pair)> = STATE.with_borrow(|s| {
        s.windows
            .iter()
            .filter_map(|(&key, w)| w.tracked.map(|pair| (w.entered, key, pair)))
            .collect()
    });
    // Newest first: a window maximized on another's desktop goes there before that desktop goes.
    tracked.sort_by_key(|&(entered, _, _)| std::cmp::Reverse(entered));
    let leaves = tracked.len();
    for (_, key, pair) in tracked {
        let hwnd = HWND(key as *mut _);
        // SAFETY: plain queries; a stale handle just answers false.
        let there = unsafe { IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() };
        leave(hwnd, &pair, !there, Why::Quit, false, || {});
    }
    if let Some(why) = desktops::sweep_leftovers(&[]).put_off {
        log!("leftover sweep put off: {why}; Explorer is away, left for the next start");
    }
    log!("quit: rule 8 done ({leaves} leaves)");
}

/// Stops watching for good without moving anything (the session's end, rule 8); safe to call twice.
pub fn stop() {
    abort_flight("wingspan stops");
    unhook();
    stop_reorder_timer();
    stop_probe();
    stop_watchdog();
    stop_hit_timer();
    fill::disarm_all();
    let animator = STATE.with_borrow_mut(|s| {
        s.phase = Phase::Stopped;
        s.queue.clear();
        s.waiting.clear();
        s.dragged.clear();
        s.animator.take()
    });
    if let Some(animator) = animator {
        animator.stop();
    }
}

/// `asked` is the time the animator stamped; the timer fires [`WATCHDOG`] after it.
fn arm_watchdog(asked: Instant) {
    set_watchdog(WATCHDOG.saturating_sub(asked.elapsed()));
}

/// Never early: rounded up to the next ms, at least 1 ms.
fn set_watchdog(after: Duration) {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = u32::try_from(after.as_micros().div_ceil(1000))
        .unwrap_or(u32::MAX)
        .max(1);
    // SAFETY: as in `start_reorder_timer`; a timer with this id is replaced.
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
    let age = STATE.with_borrow(|s| s.flight.as_ref().map(|f| f.asked.elapsed()));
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

fn overlay_up() -> bool {
    STATE
        .with_borrow(|s| s.animator.clone())
        .is_some_and(|animator| animator.is_up())
}

/// One-shot, [`REORDER_DELAY`] from now, replacing any earlier one.
fn start_reorder_timer() {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = REORDER_DELAY.as_millis() as u32;
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives through its message loop.
    let set = unsafe { SetTimer(window, REORDER_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "reorder failed: no timer: {}",
            windows::core::Error::from_win32()
        );
    }
    STATE.with_borrow_mut(|s| s.timer_set = set);
}

fn stop_reorder_timer() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.timer_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, REORDER_TIMER) };
    }
}

fn start_probe() {
    let (window, set) = STATE.with_borrow(|s| (s.timer_window, s.probe_set));
    if set {
        return;
    }
    let ms = PROBE_EVERY.as_millis() as u32;
    // SAFETY: as in `start_reorder_timer`.
    let set = unsafe { SetTimer(window, PROBE_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "no timer to look at the desktop API again: {}",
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

pub fn on_timer(id: usize) {
    match id {
        REORDER_TIMER => on_reorder_timer(),
        PROBE_TIMER => on_probe_timer(),
        WATCHDOG_TIMER => on_watchdog_timer(),
        HIT_TIMER => on_hit_timer(),
        _ => {}
    }
}

/// Its turn again [`HIT_WAIT`] from now; false (decide now) if no timer can be set.
fn wait_for_hit(key: isize, seen: Seen) -> bool {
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
        log!(
            "fill: hit-test on hwnd={key:#x} pending; decided again in {} ms",
            HIT_WAIT.as_millis()
        );
    }
    true
}

/// Never early: rounded up to the next ms, at least 1 ms.
fn set_hit_timer(after: Duration) -> bool {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = u32::try_from(after.as_micros().div_ceil(1000))
        .unwrap_or(u32::MAX)
        .max(1);
    // SAFETY: as in `start_reorder_timer`; a timer with this id is replaced.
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

/// Retried while busy or under the overlay; a `WM_TIMER` stale after `KillTimer` finds no pass.
fn on_reorder_timer() {
    if !STATE.with_borrow(|s| s.timer_set) {
        return;
    }
    stop_reorder_timer();
    let mut again = false;
    let ran = !overlay_up()
        && exclusive(|| {
            let (enters, pairs) = entered_since_last_pass();
            let more = !pairs.is_empty() && desktops::reorder(&pairs);
            STATE.with_borrow_mut(|s| {
                // Each pass moves one desktop; a plan never has more moves than pairs.
                again = more && s.passes < pairs.len();
                if again {
                    s.passes += 1;
                } else {
                    s.placed = enters;
                    s.passes = 0;
                }
            });
            desktops::look_at_screen();
        });
    // The next move comes a whole delay after this one.
    if !ran || again {
        start_reorder_timer();
    }
}

/// Idle: starts work once the API answers; ready: retries what waited for Explorer; busy: skipped.
fn on_probe_timer() {
    if !STATE.with_borrow(|s| s.probe_set) {
        return;
    }
    exclusive(|| match STATE.with_borrow(|s| s.phase) {
        Phase::Idle => {
            if let Ok(count) = desktops::api_ok()
                && begin(count).is_ok()
                && !waiting_for_explorer()
            {
                stop_probe();
            }
        }
        Phase::Ready => {
            desktops::look_at_screen();
            if desktops::api_ok().is_ok() {
                catch_up();
            }
            if !waiting_for_explorer() {
                stop_probe();
            }
        }
        Phase::Stopped => stop_probe(),
    });
}

fn waiting_for_explorer() -> bool {
    STATE.with_borrow(|s| {
        s.sweep_due
            || !s.strays.is_empty()
            || s.windows
                .values()
                .any(|w| w.postponed && w.tracked.is_some())
    })
}

/// What still finds Explorer away waits for the next look, without a new log line.
fn catch_up() {
    let strays = STATE.with_borrow_mut(|s| std::mem::take(&mut s.strays));
    for stray in strays {
        match desktops::remove_stray(&stray) {
            Ok(()) => log!("stray removed own={:?}", stray.own),
            Err(e) if e.shell_away() => STATE.with_borrow_mut(|s| s.strays.push(stray)),
            Err(e) => log!("stray not removed own={:?}: {e}", stray.own),
        }
    }
    let postponed: Vec<isize> = STATE.with_borrow(|s| {
        s.windows
            .iter()
            .filter(|(_, w)| w.postponed && w.tracked.is_some())
            .map(|(&key, _)| key)
            .collect()
    });
    for key in postponed {
        handle(HWND(key as *mut _), Seen::now());
    }
    if STATE.with_borrow(|s| s.sweep_due) {
        let in_use: Vec<_> = STATE.with_borrow(|s| {
            s.windows
                .values()
                .filter_map(|w| w.tracked.map(|pair| pair.own))
                .collect()
        });
        let swept = desktops::sweep_leftovers(&in_use);
        STATE.with_borrow_mut(|s| s.sweep_due = swept.put_off.is_some());
    }
}

/// The enter count now, and the windows still tracked that entered since the last finished pass.
fn entered_since_last_pass() -> (u64, Vec<Pair>) {
    STATE.with_borrow(|s| {
        let mut tracked: Vec<(u64, Pair)> = s
            .windows
            .values()
            .filter(|w| w.entered > s.placed)
            .filter_map(|w| w.tracked.map(|pair| (w.entered, pair)))
            .collect();
        tracked.sort_by_key(|&(entered, _)| entered);
        (
            s.enters,
            tracked.into_iter().map(|(_, pair)| pair).collect(),
        )
    })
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
    if matches!(
        event,
        EVENT_SYSTEM_FOREGROUND | EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED
    ) {
        look_at_screen();
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        // Not in exclusive(): it decides nothing, only reads the state and notes the app as seen.
        if STATE.with_borrow(|s| s.phase == Phase::Ready) {
            foreground_seen(hwnd);
        }
        return;
    }
    let at = happened(time);
    let moved = (event == EVENT_OBJECT_LOCATIONCHANGE).then_some(at);
    observe(hwnd, event == EVENT_OBJECT_DESTROY, moved, at);
}

/// Never mid-work or mid-animation: the read calls Explorer, and animation steps must not wait.
fn look_at_screen() {
    let between =
        STATE.with_borrow(|s| s.phase == Phase::Ready && !s.working && s.flight.is_none());
    if between {
        desktops::look_at_screen();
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
fn observe(hwnd: HWND, destroyed: bool, moved: Option<Instant>, at: Instant) {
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

/// Events from wingspan's own steps (cloak and uncloak by the move and switch) end nothing.
fn abort_if_changed(hwnd: HWND, destroyed: bool) {
    let entering = STATE.with_borrow(|s| {
        s.flight
            .as_ref()
            .filter(|f| !s.working && f.hwnd == hwnd)
            .map(Flight::entering)
    });
    let Some(entering) = entering else {
        return;
    };
    let now = read(hwnd, destroyed);
    if motion::stands(entering, now.gone, now.maximized, now.minimized) {
        return;
    }
    let why = if now.gone {
        "the window closed or hid"
    } else if now.minimized {
        "the window was minimized"
    } else if now.maximized {
        "the window was maximized again"
    } else {
        "the window was restored"
    };
    abort_flight(why);
    carry_on();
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

/// Unless animating: queued events (until one animates), a queued quit, then the turn is free.
fn carry_on() {
    loop {
        if flying() {
            return;
        }
        let next = STATE.with_borrow_mut(|s| {
            if s.phase == Phase::Stopped {
                s.queue.clear();
            }
            s.queue.pop_front()
        });
        let Some((key, seen)) = next else {
            break;
        };
        working(|| handle(HWND(key as *mut _), seen));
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

/// [`Event::Ended`] if its own step ended it (failed and undone, or a leave that did not switch).
fn perform(flight: &mut Flight, effect: Effect) -> Option<Event> {
    let animator = STATE.with_borrow(|s| s.animator.clone());
    let (hwnd, seq) = (flight.hwnd, flight.seq);
    match (effect, &mut flight.job) {
        (
            Effect::Move,
            Job::Enter {
                home,
                app,
                pair,
                outcome,
            },
        ) => {
            let started = Instant::now();
            match place_window(hwnd, app, *home) {
                Some(placed) => {
                    *pair = Some(placed);
                    if let Some(animator) = animator {
                        animator.moved(seq, started.elapsed());
                    }
                    None
                }
                None => {
                    *outcome = Some(None);
                    Some(Event::Ended)
                }
            }
        }
        (
            Effect::Switch,
            Job::Enter {
                app, pair, outcome, ..
            },
        ) => {
            let Some(placed) = *pair else {
                *outcome = Some(None);
                return Some(Event::Ended);
            };
            let entered = switch_and_focus(hwnd, placed, app, false, || {
                if let Some(animator) = &animator {
                    animator.switched(seq);
                }
            });
            *outcome = Some(entered);
            entered.is_none().then_some(Event::Ended)
        }
        (Effect::GoHome, Job::Leave { pair, outcome }) => {
            let mut switched = false;
            let done = leave(hwnd, pair, false, Why::Restore, false, || {
                switched = true;
                if let Some(animator) = &animator {
                    animator.switched(seq);
                }
            });
            *outcome = Some(done);
            (!switched).then_some(Event::Ended)
        }
        _ => None,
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
    was_up |= take_down(flight.seq);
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
    let outcome = flight.outcome();
    record(flight.pending, outcome);
}

/// A window closed before anything was done is not entered; closed mid-grow, it rolls back unseen.
fn rest(flight: &mut Flight, from: Stage) {
    let hwnd = flight.hwnd;
    match (from, &mut flight.job) {
        (
            Stage::EnterAsked,
            Job::Enter {
                home, app, outcome, ..
            },
        ) => {
            *outcome = Some(if read(hwnd, false).gone {
                None
            } else {
                enter_now(hwnd, *home, app, false)
            });
        }
        (
            Stage::EnterMoved,
            Job::Enter {
                app, pair, outcome, ..
            },
        ) => {
            *outcome = Some(match *pair {
                Some(placed) if read(hwnd, false).gone => {
                    roll_back(hwnd, placed, "switch: the window is gone");
                    None
                }
                Some(placed) => switch_and_focus(hwnd, placed, app, false, || {}),
                None => None,
            });
        }
        (Stage::LeaveAsked, Job::Leave { pair, outcome }) => {
            let gone = read(hwnd, false).gone;
            *outcome = Some(leave(hwnd, pair, gone, Why::Restore, false, || {}));
        }
        // Switched: the work is done; only the overlay was left.
        _ => {}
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

/// [`read`]; where wingspan filled it, a window is filled, not fullscreen ([`seen_fullscreen`]).
fn read_known(hwnd: HWND, destroyed: bool, known: &WindowState) -> Now {
    let mut now = read(hwnd, destroyed);
    if now.fullscreen {
        now.fullscreen = seen_fullscreen(
            true,
            known.filled_now,
            anim::frame_bounds(hwnd).map(fill::bounds),
            known.fill_target.map(fill::bounds),
            known.fill_settled.map(fill::bounds),
        );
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

/// A tracked window seen restored is looked at again [`RESTORE_SETTLE`] later; that answer counts.
fn handle(hwnd: HWND, seen: Seen) {
    let destroyed = seen.destroyed;
    let key = hwnd.0 as isize;
    forget_dragged(key);
    let Some(mut known) = STATE.with_borrow(|s| s.windows.get(&key).cloned()) else {
        if !destroyed && counts(hwnd) {
            let mut first = WindowState::first_sight(hwnd, Some(seen.first));
            let maximized_at = seen.moved.unwrap_or(seen.first);
            // Shown, then first moved past its grace while wingspan was held up: that maximize.
            let late = maximized_late(read(hwnd, false).maximized, seen.first, seen.moved_first);
            first.was_maximized &= !late;
            STATE.with_borrow_mut(|s| s.windows.insert(key, first.clone()));
            if late {
                handle(
                    hwnd,
                    Seen {
                        first: maximized_at,
                        ..seen
                    },
                );
            } else {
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
    settle_fill(hwnd, &mut known, &now, seen.first);
    if now.maximized && !known.was_maximized {
        seen_recently(known.exe.as_deref(), known.above);
    }
    let mut above_logged = known.above_logged;
    let opening_since = known
        .first_seen
        .filter(|_| known.tracked.is_none())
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
    if action == Action::Leave && !now.gone {
        // Blocks the message loop for RESTORE_SETTLE; a timer would avoid that if it ever matters.
        thread::sleep(RESTORE_SETTLE);
        now = read_known(hwnd, destroyed, &known);
        action = decide(facts(hwnd, &known, &now, opening, seen.first));
    }
    if action == Action::Enter && !seen.waited && hit_pending && wait_for_hit(key, seen) {
        // Nothing recorded: decided again once the double-click's hit-test has had its time.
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
    let tracked = known.tracked;
    let mut pending = Pending {
        key,
        known,
        now,
        above_logged,
    };
    let outcome = match (action, tracked) {
        (Action::Enter, _) if counts(hwnd) => match enter(hwnd, &pending.known, seen.first) {
            Begun::Flying(flight) => {
                fly(flight, hwnd, pending);
                return;
            }
            Begun::Over(pair) => Outcome::entered(pair),
        },
        (Action::Fill, tracked) => {
            let opened = found.opening && !found.just_filled;
            let dragged = found.trigger == Trigger::Fill
                && gesture.is_some_and(|(g, _)| g == Gesture::DragToTop);
            fill_window(hwnd, &mut pending, opened, dragged);
            Outcome {
                tracked,
                entered: false,
                postponed: false,
            }
        }
        (Action::Leave, Some(pair)) => {
            let gone = pending.now.gone;
            let why = if gone { Why::Gone } else { Why::Restore };
            if let Some(flight) = start_leave(hwnd, &pending.known, pair, why) {
                fly(flight, hwnd, pending);
                return;
            }
            let postponed = pending.known.postponed;
            Outcome::left(leave(hwnd, &pair, gone, why, postponed, || {}), pair)
        }
        (Action::Forget, Some(_)) => {
            log!("forget hwnd={key:#x}");
            Outcome {
                tracked: None,
                entered: false,
                postponed: false,
            }
        }
        (Action::Nothing | Action::Enter | Action::Leave | Action::Forget, tracked) => Outcome {
            tracked,
            entered: false,
            postponed: false,
        },
    };
    record(pending, outcome);
}

/// Recorded as it is then: maximized still while its app has not taken the Fill up yet.
fn fill_window(hwnd: HWND, pending: &mut Pending, opened: bool, dragged: bool) {
    let key = hwnd.0 as isize;
    let known = &mut pending.known;
    // Opened or dragged: a later Fill puts back the place Windows holds, not a frame seen meanwhile.
    let before = if opened { None } else { known.frames.restored };
    match fill::apply(
        hwnd,
        before,
        known.filled,
        opened || dragged,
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
    };
    fill_window(hwnd, &mut pending, true, false);
    record(
        pending,
        Outcome {
            tracked: None,
            entered: false,
            postponed: false,
        },
    );
}

/// After the settings, so paused or excluded ones stay maximized; none is tracked yet.
fn fill_existing() {
    let windows: Vec<(isize, WindowState)> =
        STATE.with_borrow(|s| s.windows.iter().map(|(&key, w)| (key, w.clone())).collect());
    let now = Instant::now();
    for (key, known) in windows {
        fill_first_seen(HWND(key as *mut _), known, now, "maximized at start", None);
    }
}

/// One correction when seen normal, then where it settled; over by [`FILL_SETTLE`], [`SETTLE_CAP`].
fn settle_fill(hwnd: HWND, known: &mut WindowState, now: &Now, happened: Instant) {
    let (Some(target), Some(filled_at)) = (known.fill_target, known.filled_at) else {
        known.settle = Settle::Done;
        return;
    };
    if known.settle == Settle::Done {
        return;
    }
    let age = filled_at.elapsed();
    let over = happened.saturating_duration_since(filled_at) >= FILL_SETTLE || age >= SETTLE_CAP;
    if over || now.gone || now.minimized || now.fullscreen {
        known.settle = Settle::Done;
        return;
    }
    if now.maximized {
        // Not yet seen normal, it is still on its way; else it is maximized again (the fight).
        let landing = known.settle == Settle::Landing && known.was_maximized;
        if !landing {
            known.settle = Settle::Done;
        }
        return;
    }
    let Some(frame) = anim::frame_bounds(hwnd) else {
        return;
    };
    match known.settle {
        Settle::Landing => {
            known.fill_settled = Some(frame);
            known.settle = if correct_wanted(fill::bounds(frame), fill::bounds(target), age) {
                fill::correct(hwnd, target, frame);
                Settle::Corrected
            } else {
                Settle::Done
            };
        }
        Settle::Corrected if known.fill_settled != Some(frame) => {
            known.fill_settled = Some(frame);
            known.settle = Settle::Done;
        }
        // The same frame: the correction is still on its way.
        Settle::Corrected | Settle::Done => {}
    }
}

/// What an animated action needs to be under way, before it has a window to record.
struct Asked {
    seq: u64,
    stage: Stage,
    asked: Instant,
    job: Job,
}

/// Animated (under way), or over already (instant, with the window's desktops if it entered).
enum Begun {
    Flying(Asked),
    Over(Option<Pair>),
}

/// It holds the turn until it is over; `pending` is recorded then.
fn fly(begun: Asked, hwnd: HWND, pending: Pending) {
    STATE.with_borrow_mut(|s| {
        s.flight = Some(Flight {
            seq: begun.seq,
            stage: begun.stage,
            hwnd,
            asked: begun.asked,
            job: begun.job,
            pending,
        });
    });
}

/// Forgets a gone untracked window; an enter or a leave restarts the reorder timer.
fn record(pending: Pending, outcome: Outcome) {
    let Pending {
        key,
        known,
        now,
        above_logged,
    } = pending;
    let hwnd = HWND(key as *mut _);
    let Outcome {
        tracked,
        entered,
        postponed,
    } = outcome;
    let frame = frame_now(hwnd, &now);
    let frames = frames_after(known.frames, &now, frame, tracked.is_some());
    let filled_now = still_filled(&known, &now, frame);
    arm_if_filled(hwnd, &known, filled_now, &now, frame);
    let left = known.tracked.is_some() && tracked.is_none();
    let (timer_set, any_tracked) = STATE.with_borrow_mut(|s| {
        let entered_at = if entered {
            s.enters += 1;
            s.passes = 0;
            s.enters
        } else {
            known.entered
        };
        if now.gone && tracked.is_none() {
            // Shown again later, it counts as seen for the first time.
            s.windows.remove(&key);
        } else {
            let was_maximized = was_maximized_after(
                known.was_maximized,
                now.maximized,
                now.minimized,
                now.fullscreen,
            );
            s.windows.insert(
                key,
                WindowState {
                    was_maximized,
                    tracked,
                    postponed,
                    entered: entered_at,
                    exe: known.exe,
                    above: known.above,
                    above_logged,
                    first_seen: known.first_seen,
                    frames,
                    filled: known.filled,
                    filled_at: known.filled_at,
                    fill_target: known.fill_target,
                    settle: known.settle,
                    filled_now,
                    fill_settled: known.fill_settled,
                    gesture_spent: known.gesture_spent,
                },
            );
        }
        (s.timer_set, s.windows.values().any(|w| w.tracked.is_some()))
    });
    if entered {
        // Counted from the last enter: restarted on every one.
        start_reorder_timer();
        desktops::watch_after_enter();
    } else if timer_set && !any_tracked {
        stop_reorder_timer();
    } else if timer_set && left {
        // Explorer crashed on a move 3 ms after a leave removed a desktop: a whole delay again.
        start_reorder_timer();
    }
}

/// The filled flag after a turn ([`filled_after`]), from what the turn saw.
fn still_filled(known: &WindowState, now: &Now, frame: Option<Rect>) -> bool {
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
    Facts {
        enabled,
        // Unnamed while opening, it may be an excluded app (a Store frame before its app is in it).
        excluded: listed(known) || known.above.is_some() || (opening && known.exe.is_none()),
        tracked: known.tracked.is_some(),
        gone: now.gone,
        displaced: known
            .tracked
            .is_some_and(|pair| displaced(hwnd, &pair, now.gone || known.postponed)),
        was_maximized: known.was_maximized,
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

/// Any other animation switches instantly (the Mac-style one under its overlay).
fn sliding() -> bool {
    STATE.with_borrow(|s| s.settings.animation == Animation::Slide)
}

/// Rule 1; home is looked up first so the slow first desktop call never lands mid-grow.
fn enter(hwnd: HWND, known: &WindowState, event_at: Instant) -> Begun {
    let key = hwnd.0 as isize;
    let animator = animator_for_action();
    let home = match desktops::home_of(hwnd) {
        Ok(home) => home,
        Err(e) => {
            log_enter_failed(key, &e.to_string(), None);
            return Begun::Over(None);
        }
    };
    let animator = animator.filter(|_| {
        let class = anim::class_of(hwnd);
        match motion::skip(anim::windows_animates(), &class) {
            None => true,
            Some(skip @ Skip::WindowsStill(_)) => {
                log!(
                    "anim: skipped hwnd={key:#x} us={}: {}; instant",
                    log::micros(),
                    skip.reason()
                );
                false
            }
            Some(skip @ Skip::Stale) => {
                log!(
                    "anim: skipped hwnd={key:#x} us={} class={class}: {}; instant",
                    log::micros(),
                    skip.reason()
                );
                false
            }
        }
    });
    if let Some(animator) = animator {
        let asked = enter_place(hwnd, known.frames.restored)
            .and_then(|(from, to, monitor)| animator.enter(hwnd, from, to, monitor, event_at));
        match asked {
            Ok((seq, asked)) => {
                arm_watchdog(asked);
                log!(
                    "anim: asked hwnd={key:#x} us={} what=enter seq={seq} watchdog=armed",
                    log::micros()
                );
                return Begun::Flying(Asked {
                    seq,
                    stage: Stage::EnterAsked,
                    asked,
                    job: Job::Enter {
                        home,
                        app: desktops::app_name(hwnd),
                        pair: None,
                        outcome: None,
                    },
                });
            }
            Err(why) => log!(
                "anim: failed hwnd={key:#x} us={}: {why}; instant",
                log::micros()
            ),
        }
    }
    Begun::Over(enter_now(hwnd, home, &desktops::app_name(hwnd), sliding()))
}

/// From the restored frame as last seen to the maximized one now, on its monitor; or why it cannot.
fn enter_place(hwnd: HWND, restored: Option<Rect>) -> Result<(Rect, Rect, Rect), String> {
    let from = restored.ok_or("no restored frame")?;
    let to = anim::frame_bounds(hwnd).ok_or("no frame")?;
    let monitor = anim::monitor_of(hwnd).ok_or("no monitor")?;
    if !motion::usable_start(from, monitor) {
        return Err("the restored frame is mostly off its monitor".to_owned());
    }
    Ok((from, to, monitor))
}

/// `None` if a step failed and all was undone: the window stays put, maximized.
fn enter_now(hwnd: HWND, home: GUID, app: &str, slide: bool) -> Option<Pair> {
    let pair = place_window(hwnd, app, home)?;
    switch_and_focus(hwnd, pair, app, slide, || {})
}

/// On failure, what was done is undone, the failure logged, and `None` returned.
fn place_window(hwnd: HWND, app: &str, home: GUID) -> Option<Pair> {
    match desktops::enter(hwnd, app, home) {
        Ok(pair) => Some(pair),
        Err(failed) => {
            let undo = failed.undo.as_ref().map(ToString::to_string);
            log_enter_failed(hwnd.0 as isize, &failed.error.to_string(), undo);
            if let Some(stray) = failed.stray
                && failed.undo.is_some_and(|undo| undo.shell_away())
            {
                keep_stray(stray);
            }
            None
        }
    }
}

/// Undone if the switch fails or the window is gone; not getting the focus is no reason to undo.
fn switch_and_focus(
    hwnd: HWND,
    pair: Pair,
    app: &str,
    slide: bool,
    switched: impl FnOnce(),
) -> Option<Pair> {
    let key = hwnd.0 as isize;
    // The focus budget starts when Windows reports the switch (`switch_to` returns once on screen).
    let switch = desktops::switch_to(pair.own, slide).map_err(|e| e.to_string());
    if switch.is_ok() {
        switched();
    }
    match switch.and_then(|()| focus(hwnd, Instant::now())) {
        Ok(focused) => {
            log!(
                "enter hwnd={key:#x} app={app} home={:?} own={:?}{}",
                pair.home,
                pair.own,
                focused.note()
            );
            Some(pair)
        }
        Err(error) => {
            roll_back(hwnd, pair, &error);
            None
        }
    }
}

/// Home goes on screen only if the own desktop was; a user on any other desktop stays there.
fn roll_back(hwnd: HWND, pair: Pair, error: &str) {
    // SAFETY: plain query.
    let alive = unsafe { IsWindow(hwnd) }.as_bool();
    let undo = desktops::leave(alive.then_some(hwnd), &pair, false, || {});
    // Only a desktop that may still exist is worth the look.
    if undo.shell_away && !undo.removed {
        keep_stray(pair);
    }
    let failed = (!undo.failed.is_empty()).then(|| undo.failed.join("; "));
    log_enter_failed(hwnd.0 as isize, error, failed);
}

/// `None` (instant) for a close or hide, a retried leave, a window off screen, or no animator.
fn start_leave(hwnd: HWND, known: &WindowState, pair: Pair, why: Why) -> Option<Asked> {
    if why != Why::Restore || known.postponed {
        return None;
    }
    let animator = animator_for_action()?;
    if anim::cloaked(hwnd) {
        return None;
    }
    let key = hwnd.0 as isize;
    let asked = match (anim::frame_bounds(hwnd), anim::monitor_of(hwnd)) {
        (Some(at), Some(monitor)) => animator.leave(hwnd, at, monitor),
        (None, _) => Err("no frame".to_owned()),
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
                job: Job::Leave {
                    pair,
                    outcome: None,
                },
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

fn log_enter_failed(key: isize, error: &str, undo: Option<String>) {
    match undo {
        None => log!("enter failed hwnd={key:#x} at {error}; rolled back"),
        Some(undo) => {
            log!("enter failed hwnd={key:#x} at {error}; rolling back failed too: {undo}");
        }
    }
}

fn keep_stray(pair: Pair) {
    STATE.with_borrow_mut(|s| s.strays.push(pair));
    start_probe();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// Rule 2.
    Restore,
    /// Rule 3: closed or hidden.
    Gone,
    /// Rule 8: wingspan quits.
    Quit,
}

impl Why {
    /// For the log: `reason=…`.
    fn word(self) -> &'static str {
        match self {
            Why::Restore => "restore",
            Why::Gone => "gone",
            Why::Quit => "quit",
        }
    }
}

/// Only a user on the own desktop goes home; false if postponed (Explorer away), never on a quit.
fn leave(
    hwnd: HWND,
    pair: &Pair,
    gone: bool,
    why: Why,
    postponed: bool,
    on_switch: impl FnOnce(),
) -> bool {
    let key = hwnd.0 as isize;
    let reason = why.word();
    let slide = why != Why::Quit && sliding();
    let mut focused = None;
    // Runs once Windows reports home on screen; the focus budget starts then.
    let switched = || {
        on_switch();
        if !gone {
            focused = Some(focus(hwnd, Instant::now()));
        }
    };
    let left = desktops::leave((!gone).then_some(hwnd), pair, slide, switched);
    let mut failed = left.failed;
    if left.shell_away && why != Why::Quit {
        if !postponed {
            log!(
                "leave hwnd={key:#x} reason={reason} postponed: {}; Explorer is away, trying again later",
                failed.join("; ")
            );
        }
        start_probe();
        return false;
    }
    let mut note = String::new();
    match focused {
        Some(Ok(focused)) => note = focused.note(),
        Some(Err(e)) => failed.push(e),
        None => {}
    }
    let visible = left.was_on_screen;
    if failed.is_empty() {
        log!("leave hwnd={key:#x} reason={reason} visible={visible}{note}");
    } else {
        log!(
            "leave hwnd={key:#x} reason={reason} visible={visible}{note} failed: {}",
            failed.join("; ")
        );
    }
    true
}

/// Rule 6, asked every time; `own_only` for a gone window or a postponed leave (may be home).
fn displaced(hwnd: HWND, pair: &Pair, own_only: bool) -> bool {
    if !desktops::exists(pair.own) {
        return true;
    }
    // When Windows cannot say where the window is, keep tracking it.
    !own_only
        && winvd::get_desktop_by_window(hwnd)
            .and_then(|d| d.get_id())
            .is_ok_and(|on| on != pair.own)
}

/// The pause between two focus requests.
const FOCUS_GAP: Duration = Duration::from_millis(20);

/// Retries follow an empty mouse event: Windows gives the foreground to the last input's sender.
fn focus(hwnd: HWND, switched: Instant) -> Result<Focused, String> {
    let mut requests = Vec::new();
    loop {
        // SAFETY: plain queries.
        let (foreground, there) = unsafe {
            (
                GetForegroundWindow(),
                IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool(),
            )
        };
        if foreground == hwnd {
            return Ok(Focused {
                granted: true,
                requests,
            });
        }
        if !there {
            return Err("focus: the window is gone".to_owned());
        }
        let since = switched.elapsed();
        if !may_request_focus(requests.len() as u32, since) {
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
        requests.push(since);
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
struct Focused {
    granted: bool,
    /// When wingspan asked for it, after the switch.
    requests: Vec<Duration>,
}

impl Focused {
    /// Log tail: empty if in front unasked, else if asking worked and when each request went out.
    fn note(&self) -> String {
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
    let mut rect = RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `rect` and `monitor` outlive the calls.
    let style = unsafe {
        let handle = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
        if handle.is_invalid()
            || GetWindowRect(hwnd, &mut rect).is_err()
            || !GetMonitorInfoW(handle, &mut monitor).as_bool()
        {
            return false;
        }
        GetWindowLongPtrW(hwnd, GWL_STYLE) as u32
    };
    let bounds = |r: RECT| Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    let has_caption = style & WS_CAPTION.0 == WS_CAPTION.0;
    is_fullscreen(bounds(rect), bounds(monitor.rcMonitor), has_caption)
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
