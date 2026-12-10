//! Watches every top-level window and carries out rules 1 to 8: a window
//! maximized by hand gets its own desktop; restored, closed or hidden, it
//! goes back home; minimized or fullscreen, it stays; when its own desktop
//! is gone or it was moved off it, it is forgotten. At the start, leftover
//! own desktops are removed (rule 7); at a quit, every tracked window goes
//! home (rule 8).
//!
//! A global WinEvent hook reports window events to this thread through its
//! message loop. Each event makes [`observe`] read that window's state now,
//! ask [`decide`] what to do, do it, and record the outcome. One window is
//! handled at a time: an event that arrives while an action runs is queued
//! and handled right after it, against the updated table, so the events
//! wingspan's own moves cause decide [`Action::Nothing`]. The start's sweep
//! and a quit take the same turn.
//!
//! It also keeps the apps seen recently, for the tray's `Excluded apps`
//! menu ([`recent_apps`]), and tells the tray what state it is in.
//!
//! Three timers on wingspan's window come here ([`on_timer`]): the late
//! reorder moves the own desktops of the windows entered since its last
//! pass right of home, a moment after the last enter; the look waits for
//! the desktop API while wingspan is idle, and for Explorer to be back
//! after it was away (see [`PROBE_EVERY`]); the animation's watchdog takes
//! a freeze-frame down that is still up a second after it was asked for
//! (see [`anim::WATCHDOG`]). The settings file's reload is the fourth, in
//! `settings`.
//!
//! With `animation = mac`, an enter puts a freeze-frame of the window up
//! (see [`anim`]) before any desktop work and takes it down once the
//! switch is on screen; it keeps the animation thread for that (made when
//! the setting first says `mac`). Leaving is instant.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
};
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

use crate::anim::{self, Animator};
use crate::decide::{
    Above, Action, Bounds, Facts, OPEN_GRACE, decide, is_fullscreen, may_request_focus, opening,
    was_maximized_after,
};
use crate::desktops::{self, Pair};
use crate::log;
use crate::motion::Rect;
use crate::settings::{self, Animation, Settings};
use crate::switches::REORDER_DELAY;
use crate::tray::{self, TrayState};

/// What wingspan remembers about one top-level window.
#[derive(Debug, Clone)]
struct WindowState {
    /// See [`Facts::was_maximized`].
    was_maximized: bool,
    /// Its desktops, while it is tracked.
    tracked: Option<Pair>,
    /// Its leave is postponed: it was decided, but a step failed because
    /// Explorer was away (see [`desktops::Left::shell_away`]). It stays
    /// tracked, even if it is gone, and the leave is tried again at its
    /// next event or the next look ([`PROBE_EVERY`]).
    postponed: bool,
    /// When it was entered, as a count of enters (for the late reorder,
    /// which places the windows entered since its last pass, in the order
    /// they entered).
    entered: u64,
    /// The file name of its program's exe, read once on first sight, for
    /// the exclusion list. `None` if Windows does not say: such a window is
    /// never excluded by name (if Windows does not let wingspan open its
    /// program at all, it is left alone anyway, see `above`).
    exe: Option<Rc<str>>,
    /// Its program runs above wingspan (see [`desktops::runs_above`]),
    /// read once on first sight: it is left alone like a window of an
    /// excluded app.
    above: Option<Above>,
    /// A maximize by hand was left alone because of `above` and logged
    /// (once per window).
    above_logged: bool,
    /// When wingspan first saw it (see [`opening`]); `None` when that is
    /// unknown and its opening is over (see [`record_existing`]).
    first_seen: Option<Instant>,
    /// Its frame as last seen (see [`Frames`]).
    frames: Frames,
}

impl WindowState {
    /// A window seen for the first time, now, recorded as first seen at
    /// `first_seen`.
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
        }
    }
}

/// A window's frame on screen as DWM draws it (see [`anim::frame_bounds`]),
/// as wingspan last saw it, for the animation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Frames {
    /// While it was last neither maximized, minimized nor fullscreen:
    /// where it is restored to.
    pub restored: Option<Rect>,
    /// While it is tracked and maximized: its frame then.
    pub maximized: Option<Rect>,
}

/// The frames wingspan last saw of `hwnd`, if it knows the window. On the
/// thread that runs [`start`].
pub fn frames(hwnd: HWND) -> Option<Frames> {
    STATE.with_borrow(|s| s.windows.get(&(hwnd.0 as isize)).map(|w| w.frames))
}

/// What to remember of `hwnd`'s frames after looking at it (`known`, found
/// as `now`; `tracked`: it is tracked from here on): its restored frame
/// while it is neither maximized, minimized nor fullscreen, its maximized
/// frame while it is tracked and maximized. Where DWM does not say, the
/// frame seen before stays.
fn frames_after(hwnd: HWND, known: Frames, now: &Now, tracked: bool) -> Frames {
    let shown = !now.gone && !now.minimized && !now.fullscreen;
    let restored = if shown && !now.maximized {
        anim::frame_bounds(hwnd).or(known.restored)
    } else {
        known.restored
    };
    let maximized = match (tracked, shown && now.maximized) {
        (false, _) => None,
        (true, true) => anim::frame_bounds(hwnd).or(known.maximized),
        (true, false) => known.maximized,
    };
    Frames {
        restored,
        maximized,
    }
}

/// Where wingspan is in its life.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    /// Not watching: the desktop API did not answer (or the window events
    /// could not be hooked). Maximize behaves as stock Windows. The look
    /// tries again every [`PROBE_EVERY`].
    #[default]
    Idle,
    /// Watching every window.
    Ready,
    /// Quit, or the session is ending: nothing more is done.
    Stopped,
}

#[derive(Default)]
struct State {
    phase: Phase,
    /// What the settings file says (see [`set_settings`]).
    settings: Settings,
    /// Every window seen, by handle.
    windows: HashMap<isize, WindowState>,
    hooks: Vec<HWINEVENTHOOK>,
    /// A window (or the late reorder, the start, the look, or a quit) is
    /// being handled.
    busy: bool,
    /// Windows whose events arrived while busy, and whether one of those
    /// events said the window was destroyed.
    queue: VecDeque<(isize, bool)>,
    /// A quit was asked for while busy: it runs once that is done.
    quit_asked: bool,
    /// wingspan's window: its message loop gets the timers.
    timer_window: HWND,
    /// The late reorder's timer is running.
    timer_set: bool,
    /// The look's timer is running.
    probe_set: bool,
    /// Desktops made for an enter that failed, which could not be removed
    /// again because Explorer was away (with the window's home, which
    /// takes what is on them). The look removes them once it can.
    strays: Vec<Pair>,
    /// The start's leftover sweep was put off because Explorer was away or
    /// just starting: the look runs it again once Explorer answers.
    sweep_due: bool,
    /// Enters so far.
    enters: u64,
    /// Enters so far when the late reorder's last pass ran: it placed
    /// those windows, so the next pass places only windows entered later.
    placed: u64,
    /// wingspan started at sign-in (`--login`): the windows that exist when
    /// it starts watching may still be opening (see [`record_existing`]).
    at_login: bool,
    /// The exe file names of the apps whose windows came to the foreground
    /// or were maximized, most recent first (see [`recent_apps`]).
    recent: Vec<String>,
    /// The animation thread and its overlay, once `animation = mac` was
    /// in force (see [`set_settings`]).
    animator: Option<Rc<Animator>>,
    /// The animation thread could not be started (logged once): enters
    /// stay instant until wingspan starts again.
    animator_failed: bool,
    /// The animation's watchdog timer is running.
    watchdog_set: bool,
    /// When the newest freeze-frame was asked for: the watchdog guards it,
    /// and any older one still up (see [`on_watchdog_timer`]).
    newest_freeze: Option<Instant>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// The id of the late reorder's timer on wingspan's window.
const REORDER_TIMER: usize = 1;
/// The id of the look's timer (the settings reload's is 2, see
/// [`settings::RELOAD_TIMER`]).
const PROBE_TIMER: usize = 3;
/// The id of the animation's watchdog timer (the tray's retry is 4).
const WATCHDOG_TIMER: usize = 5;

/// How often wingspan looks at the desktop API while it is idle, and while
/// it waits for Explorer to be back after a step found it away (a leave
/// postponed, a desktop left over by a failed enter).
pub const PROBE_EVERY: Duration = Duration::from_secs(10);

/// Starts wingspan's work in the order rule 7 asks for: looks at the
/// desktop API; if it answers, removes the leftover own desktops, records
/// the windows that exist, hooks the window events, says `ready:` and
/// reads the settings file (see [`begin`]). If it does not answer, says
/// `idle:` and looks again every [`PROBE_EVERY`] until it does.
///
/// `window` is wingspan's own window, on this thread: its procedure passes
/// `WM_TIMER` on to [`on_timer`] (or, for [`settings::RELOAD_TIMER`], to
/// `settings::on_timer`). The work runs on this thread, which must run a
/// message loop. `at_login`: wingspan started at sign-in (see
/// [`record_existing`]).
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

/// The start, once the desktop API answered with `count` desktops: rule 7
/// (leftovers removed, then the windows that exist recorded), the hooks,
/// `ready:`, the settings; then, on the first run, the question about
/// start at login (it does not hold anything up). Fails, saying nothing,
/// if the window events cannot be hooked: wingspan stays idle. A sweep
/// that finds Explorer away or just starting is logged once and left to
/// the look.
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
    // No window event is handled before this returns, so every decision
    // sees these settings.
    settings::start_reload(window);
    crate::autostart::ask_if_first_run(window);
    Ok(())
}

/// Hooks window show/hide/destroy, location changes, cloaking and the
/// foreground for every process except this one, on this thread. On
/// failure, the hooks already set are removed.
///
/// Windows cloaks a window when it leaves the desktop on screen and
/// uncloaks it when it arrives there, so a tracked window that is moved to
/// another desktop by hand (or whose desktop goes away) is seen at once
/// (rule 6), not only at its next move or restore.
fn hook() -> Result<(), String> {
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
    ] {
        // SAFETY: `on_event` matches WINEVENTPROC; out-of-context events
        // arrive on this thread through its message loop.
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

/// Removes the window event hooks.
fn unhook() {
    let hooks = STATE.with_borrow_mut(|s| std::mem::take(&mut s.hooks));
    for hook in hooks {
        // SAFETY: a hook this thread set.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

/// The settings that the next decisions see: `enabled` and `exclude` go
/// into [`Facts`], `animation` chooses how the next switch is made.
/// Applying them moves no window: a window already tracked keeps following
/// rules 2 to 6. The tray's tooltip follows `enabled` (once wingspan is
/// ready). The first time `animation = mac` is in force, the animation
/// thread is started (it then stays, idle, whatever the setting says
/// later); if it cannot be, that is logged once and enters stay instant.
pub fn set_settings(settings: &Settings) {
    let (phase, start_animator) = STATE.with_borrow_mut(|s| {
        s.settings = settings.clone();
        let start = settings.animation == Animation::Mac
            && s.animator.is_none()
            && !s.animator_failed
            && s.phase != Phase::Stopped;
        (s.phase, start)
    });
    if start_animator {
        let started = anim::start();
        STATE.with_borrow_mut(|s| match started {
            Ok(animator) => s.animator = Some(Rc::new(animator)),
            Err(e) => {
                log!("anim: unavailable: {e}; enters stay instant");
                s.animator_failed = true;
            }
        });
    }
    if phase == Phase::Ready {
        tray::set_state(if settings.enabled {
            TrayState::Running
        } else {
            TrayState::Paused
        });
    }
}

/// The exe file names (such as `game.exe`) of the apps whose windows came
/// to the foreground or were maximized since wingspan was ready, most
/// recent first, each once (ignoring case), at most
/// [`settings::RECENT_MAX`]; kept in memory only. Windows wingspan leaves
/// alone because their program runs above it are not among them (there is
/// nothing to exclude).
pub fn recent_apps() -> Vec<String> {
    STATE.with_borrow(|s| s.recent.clone())
}

/// A window came to the foreground: its app counts as seen recently (see
/// [`recent_apps`]), if wingspan looks after windows like it. Nothing is
/// decided.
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

/// Puts the app `exe` first among the apps seen recently, unless it runs
/// above wingspan or Windows did not say what it is.
fn seen_recently(exe: Option<&str>, above: Option<Above>) {
    if let (Some(exe), None) = (exe, above) {
        STATE.with_borrow_mut(|s| settings::push_recent(&mut s.recent, exe));
    }
}

/// Rule 8, quit: every tracked window goes home, still maximized (newest
/// first, each with the steps of a leave: [`desktops::leave`]), and its own
/// desktop is removed; then every desktop still carrying the marker (one
/// whose window was moved off it by hand, or that a failed enter could not
/// remove) is removed too. A user looking at a tracked window's own desktop
/// ends on that window's home (or where rule 6 puts it, if home is gone),
/// with the window focused; a user anywhere else stays there. The switch is
/// instant. Then nothing more is watched ([`stop`]).
///
/// Returns true once that is done (at once, or already earlier), so the
/// caller may end the message loop. Returns false if a window is being
/// handled right now (only possible if a message is dispatched inside its
/// handling): then the quit runs as soon as that is done, and `WM_CLOSE`
/// is posted to wingspan's window again, which calls this once more.
///
/// While idle there is nothing to send home. If Explorer is away at a quit,
/// what cannot be done is logged and left for the next start (rule 7).
pub fn shutdown() -> bool {
    if STATE.with_borrow(|s| s.phase == Phase::Stopped) {
        return true;
    }
    if exclusive(quit) {
        return true;
    }
    STATE.with_borrow_mut(|s| s.quit_asked = true);
    false
}

/// The work of [`shutdown`], in its turn.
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
    // Newest first: a window maximized on another one's own desktop goes
    // to it before that desktop goes.
    tracked.sort_by_key(|&(entered, _, _)| std::cmp::Reverse(entered));
    for (_, key, pair) in tracked {
        let hwnd = HWND(key as *mut _);
        // SAFETY: plain queries; a stale handle just answers false.
        let there = unsafe { IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() };
        leave(hwnd, &pair, !there, Why::Quit, false);
    }
    if let Some(why) = desktops::sweep_leftovers(&[]).put_off {
        log!("leftover sweep put off: {why}; Explorer is away, left for the next start");
    }
}

/// Stops watching, for good, without moving anything: the hooks and
/// wingspan's own timers go, events still on their way are dropped, and
/// the animation thread ends (its overlay with it). What a quit does after
/// it; on its own, what the end of the session does (rule 8: nothing is
/// cleaned up). Safe to call more than once.
pub fn stop() {
    unhook();
    stop_reorder_timer();
    stop_probe();
    stop_watchdog();
    let animator = STATE.with_borrow_mut(|s| {
        s.phase = Phase::Stopped;
        s.queue.clear();
        s.animator.take()
    });
    if let Some(animator) = animator {
        animator.stop();
    }
}

/// The animation's watchdog guards a freeze-frame being asked for now: its
/// timer fires [`anim::WATCHDOG`] from now, unless it runs already (for an
/// older freeze-frame, which comes first; it looks again for this one).
fn start_watchdog() {
    let set = STATE.with_borrow_mut(|s| {
        s.newest_freeze = Some(Instant::now());
        s.watchdog_set
    });
    if !set {
        set_watchdog(anim::WATCHDOG);
    }
}

/// (Re)sets the animation's watchdog timer to fire `after` from now
/// (never early: rounded up to the next ms).
fn set_watchdog(after: Duration) {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = u32::try_from(after.as_micros().div_ceil(1000)).unwrap_or(u32::MAX);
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

/// Stops the animation's watchdog, if it runs.
fn stop_watchdog() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.watchdog_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, WATCHDOG_TIMER) };
    }
}

/// The animation's watchdog fired: a freeze-frame still up
/// [`anim::WATCHDOG`] after it was asked for is taken down (see
/// [`Animator::watchdog`]); the enter that put it up finished the instant
/// way already, as it ran to its end while the freeze-frame was up. The
/// timer is set again for a younger freeze-frame up, or one that may still
/// come up, and stops once nothing is left to guard.
///
/// It is tied to the freeze-frames, not to the timer: a fire that was
/// already due for an earlier freeze when the next one started (or one
/// that comes after the timer was stopped: `KillTimer` does not take back
/// a `WM_TIMER` already posted) never takes a younger freeze-frame down,
/// nor logs anything. It is not stopped by the release: a release waits
/// two compositor frames on the animation thread, which can hang there,
/// and then only this watchdog takes the freeze-frame down.
fn on_watchdog_timer() {
    let (set, animator, newest) =
        STATE.with_borrow(|s| (s.watchdog_set, s.animator.clone(), s.newest_freeze));
    if !set {
        return;
    }
    let again = match (animator, newest) {
        (Some(animator), Some(newest)) => animator.watchdog(newest),
        _ => None,
    };
    match again {
        Some(left) => set_watchdog(left),
        None => stop_watchdog(),
    }
}

/// Whether a freeze-frame is on screen.
fn overlay_up() -> bool {
    STATE
        .with_borrow(|s| s.animator.clone())
        .is_some_and(|animator| animator.is_up())
}

/// (Re)starts the late reorder's one-shot timer: it fires
/// [`REORDER_DELAY`] from now, whatever was set before.
fn start_reorder_timer() {
    let window = STATE.with_borrow(|s| s.timer_window);
    let ms = REORDER_DELAY.as_millis() as u32;
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives
    // through its message loop.
    let set = unsafe { SetTimer(window, REORDER_TIMER, ms, None) } != 0;
    if !set {
        log!(
            "reorder failed: no timer: {}",
            windows::core::Error::from_win32()
        );
    }
    STATE.with_borrow_mut(|s| s.timer_set = set);
}

/// Stops the late reorder's timer, if it runs.
fn stop_reorder_timer() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.timer_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, REORDER_TIMER) };
    }
}

/// Starts the look's timer (every [`PROBE_EVERY`]), unless it runs.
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

/// Stops the look's timer, if it runs.
fn stop_probe() {
    let (window, set) =
        STATE.with_borrow_mut(|s| (s.timer_window, std::mem::take(&mut s.probe_set)));
    if set {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, PROBE_TIMER) };
    }
}

/// `WM_TIMER` for wingspan's window: the late reorder, the look or the
/// animation's watchdog.
pub fn on_timer(id: usize) {
    match id {
        REORDER_TIMER => on_reorder_timer(),
        PROBE_TIMER => on_probe_timer(),
        WATCHDOG_TIMER => on_watchdog_timer(),
        _ => {}
    }
}

/// The late reorder, once, for the tracked windows entered since the last
/// pass that ran, in the order they entered (see [`desktops::reorder`]).
/// An own desktop a pass placed is never moved again, wherever the user
/// puts it. If a window is being handled right then, or a freeze-frame is
/// on screen (no desktop moves under it), the pass does not run now and is
/// tried again after another [`REORDER_DELAY`].
///
/// `KillTimer` does not take back a `WM_TIMER` already posted, so one can
/// still come after the timer was stopped: it belongs to no pending pass
/// and does nothing.
fn on_reorder_timer() {
    if !STATE.with_borrow(|s| s.timer_set) {
        return;
    }
    stop_reorder_timer();
    let ran = !overlay_up()
        && exclusive(|| {
            let pairs = entered_since_last_pass();
            if !pairs.is_empty() {
                desktops::reorder(&pairs);
            }
        });
    if !ran {
        start_reorder_timer();
    }
}

/// The look, every [`PROBE_EVERY`] while there is something to wait for:
/// idle, it starts wingspan's work as soon as the desktop API answers
/// (see [`begin`]: one `ready:` line, nothing logged while it does not
/// answer); ready, once the API answers again after Explorer was away, it
/// tries again what had to wait for it (see [`catch_up`]). Stops itself
/// when nothing is left to wait for. A look that comes while a window is
/// being handled is skipped: the next one is [`PROBE_EVERY`] later.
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

/// Whether something waits for Explorer to be back: a postponed leave, a
/// desktop left over by a failed enter, or the start's leftover sweep.
fn waiting_for_explorer() -> bool {
    STATE.with_borrow(|s| {
        s.sweep_due
            || !s.strays.is_empty()
            || s.windows
                .values()
                .any(|w| w.postponed && w.tracked.is_some())
    })
}

/// Explorer answers again: removes the desktops failed enters left over
/// ([`desktops::remove_stray`]), handles every window whose leave was
/// postponed (see [`WindowState::postponed`]) as if an event had come for
/// it, and runs the start's leftover sweep if it was put off, sparing the
/// own desktops of the windows tracked by then. What still finds Explorer
/// away waits for the next look, without a new log line.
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
        handle(HWND(key as *mut _), false);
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

/// The desktops of the tracked windows entered since the last pass, in the
/// order they entered. For the pass about to run: the windows entered up
/// to now count as placed from here on.
fn entered_since_last_pass() -> Vec<Pair> {
    STATE.with_borrow_mut(|s| {
        let since = std::mem::replace(&mut s.placed, s.enters);
        let mut tracked: Vec<(u64, Pair)> = s
            .windows
            .values()
            .filter(|w| w.entered > since)
            .filter_map(|w| w.tracked.map(|pair| (w.entered, pair)))
            .collect();
        tracked.sort_by_key(|&(entered, _)| entered);
        tracked.into_iter().map(|(_, pair)| pair).collect()
    })
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    if event == EVENT_SYSTEM_FOREGROUND {
        // Not in exclusive(): it decides nothing, only reads the state and notes the app as seen.
        if STATE.with_borrow(|s| s.phase == Phase::Ready) {
            foreground_seen(hwnd);
        }
        return;
    }
    observe(hwnd, event == EVENT_OBJECT_DESTROY);
}

/// Handles an event about `hwnd` (`destroyed`: the event said so), or
/// queues it if another window is being handled. Once stopped, events
/// still on their way are dropped.
fn observe(hwnd: HWND, destroyed: bool) {
    if STATE.with_borrow(|s| s.phase != Phase::Ready) {
        return;
    }
    if exclusive(|| handle(hwnd, destroyed)) {
        return;
    }
    let key = hwnd.0 as isize;
    STATE.with_borrow_mut(|s| match s.queue.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 |= destroyed,
        None => s.queue.push_back((key, destroyed)),
    });
}

/// Runs `f` unless a window is being handled already (then returns false),
/// and then handles the window events that were queued meanwhile (unless
/// wingspan stopped), and a quit asked for meanwhile (see [`shutdown`]).
fn exclusive(f: impl FnOnce()) -> bool {
    if STATE.with_borrow_mut(|s| std::mem::replace(&mut s.busy, true)) {
        return false;
    }
    f();
    while let Some((key, destroyed)) = STATE.with_borrow_mut(|s| {
        if s.phase == Phase::Stopped {
            s.queue.clear();
        }
        s.queue.pop_front()
    }) {
        handle(HWND(key as *mut _), destroyed);
    }
    if STATE.with_borrow_mut(|s| std::mem::take(&mut s.quit_asked)) {
        quit();
        let window = STATE.with_borrow(|s| s.timer_window);
        // SAFETY: posting to wingspan's own window; its `WM_CLOSE` calls
        // `shutdown`, which now finds the quit done.
        if let Err(e) = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            log!("quit: cannot post WM_CLOSE: {e}");
        }
    }
    STATE.with_borrow_mut(|s| s.busy = false);
    true
}

/// The window's state now, as far as rules 1 to 5 care (a cloaked window,
/// one on another desktop, still counts as shown).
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

/// How long after a tracked window is seen restored wingspan looks at it
/// again before it takes it home (see [`handle`]). It buys programs that
/// restore their window an instant before they take it fullscreen (as a
/// browser may on F11) or maximize it again: by the second look the window
/// is fullscreen or maximized, and it stays on its own desktop. It costs
/// every restore of a tracked window being acted on this much later. A
/// window closed or hidden is acted on at once.
pub const RESTORE_SETTLE: Duration = Duration::from_millis(100);

/// One window: record it on first sight, or while it is still opening;
/// otherwise decide and act. A tracked window seen restored (still there,
/// not closed or hidden) is looked at again [`RESTORE_SETTLE`] later, and
/// only that second answer is acted on.
fn handle(hwnd: HWND, destroyed: bool) {
    let key = hwnd.0 as isize;
    let Some(known) = STATE.with_borrow(|s| s.windows.get(&key).cloned()) else {
        if !destroyed && counts(hwnd) {
            let first = WindowState::first_sight(hwnd, Some(Instant::now()));
            STATE.with_borrow_mut(|s| s.windows.insert(key, first));
        }
        return;
    };

    let mut now = read(hwnd, destroyed);
    if now.maximized && !known.was_maximized {
        seen_recently(known.exe.as_deref(), known.above);
    }
    let mut above_logged = known.above_logged;
    let opening_since = known
        .first_seen
        .map(|seen| seen.elapsed())
        .filter(|&since| known.tracked.is_none() && opening(since));
    let mut action = if let Some(since_seen) = opening_since {
        // Still opening (the note "By hand only"): an app that shows its
        // window and then puts back the maximized state it remembered.
        // The maximize is recorded below; nothing is decided.
        if now.maximized && !known.was_maximized && !now.gone {
            log!(
                "opened maximized hwnd={key:#x} ms={}",
                since_seen.as_millis()
            );
        }
        Action::Nothing
    } else {
        let facts = facts(hwnd, &known, &now);
        let action = decide(facts);
        if let Some(above) = known.above
            && !above_logged
            && decide(Facts {
                excluded: listed(&known),
                ..facts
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
        action
    };
    if action == Action::Leave && !now.gone {
        // Restored: does it still stand a moment later? Read and decide
        // afresh; a window closed meanwhile is handled as closed.
        // ponytail: a blocking wait holds this thread's message loop for
        // RESTORE_SETTLE (events wait in the queue meanwhile); move it to
        // a timer if that ever matters.
        thread::sleep(RESTORE_SETTLE);
        now = read(hwnd, destroyed);
        action = decide(facts(hwnd, &known, &now));
    }
    let (tracked, entered, postponed) = match (action, known.tracked) {
        (Action::Enter, _) if counts(hwnd) => {
            let pair = enter(hwnd, known.frames.restored);
            (pair, pair.is_some(), false)
        }
        (Action::Leave, Some(pair)) => {
            let why = if now.gone { Why::Gone } else { Why::Restore };
            if leave(hwnd, &pair, now.gone, why, known.postponed) {
                (None, false, false)
            } else {
                (Some(pair), false, true)
            }
        }
        (Action::Forget, Some(_)) => {
            log!("forget hwnd={key:#x}");
            (None, false, false)
        }
        (_, tracked) => (tracked, false, false),
    };

    let frames = frames_after(hwnd, known.frames, &now, tracked.is_some());
    let timer_unneeded = STATE.with_borrow_mut(|s| {
        let entered_at = if entered {
            s.enters += 1;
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
                },
            );
        }
        s.timer_set && !s.windows.values().any(|w| w.tracked.is_some())
    });
    if entered {
        // Counted from the last enter: restarted on every one.
        start_reorder_timer();
    } else if timer_unneeded {
        // Nothing is tracked any more, so there is nothing to put in place.
        stop_reorder_timer();
    }
}

/// Whether `known`'s app is on the exclusion list in force.
fn listed(known: &WindowState) -> bool {
    STATE.with_borrow(|s| {
        known
            .exe
            .as_deref()
            .is_some_and(|exe| s.settings.is_excluded(exe))
    })
}

/// What [`decide`] is told about `hwnd`, known as `known` and found as
/// `now`, with the settings in force. A window whose program runs above
/// wingspan counts as excluded.
fn facts(hwnd: HWND, known: &WindowState, now: &Now) -> Facts {
    let enabled = STATE.with_borrow(|s| s.settings.enabled);
    Facts {
        enabled,
        excluded: listed(known) || known.above.is_some(),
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
    }
}

/// Whether the next switch uses Windows' slide: `animation = slide`. Any
/// other animation switches instantly (the Mac-style one under its
/// freeze-frame, see [`freeze`]).
fn sliding() -> bool {
    STATE.with_borrow(|s| s.settings.animation == Animation::Slide)
}

/// With `animation = mac`, the start of an enter: the freeze-frame goes
/// up over `hwnd` (its live thumbnail exactly on its maximized frame, see
/// [`Animator::freeze`]), so the desktop work under it does not show; the
/// watchdog starts as it is asked for. Returns whether it is up; if not,
/// the enter goes the instant way (`anim:` says why). A window whose
/// restored frame (`restored`) or monitor is unknown goes the instant way
/// too.
fn freeze(hwnd: HWND, restored: Option<Rect>) -> bool {
    let animator = STATE.with_borrow(|s| {
        (s.settings.animation == Animation::Mac)
            .then(|| s.animator.clone())
            .flatten()
    });
    let Some(animator) = animator else {
        return false;
    };
    let key = hwnd.0 as isize;
    let place = match (restored, anim::frame_bounds(hwnd), anim::monitor_of(hwnd)) {
        (None, ..) => Err("no restored frame"),
        (_, None, _) => Err("no frame"),
        (_, _, None) => Err("no monitor"),
        (Some(_), Some(at), Some(monitor)) => Ok((at, monitor)),
    };
    let (at, monitor) = match place {
        Ok(place) => place,
        Err(why) => {
            log!(
                "anim: failed hwnd={key:#x} us={}: {why}; instant",
                log::micros()
            );
            return false;
        }
    };
    // Armed before the freeze is handed over, whatever comes of it: one
    // given up on can still come up (the animation thread was past its
    // last look at whether it is still wanted), and should that thread
    // then hang in a DWM call, only this watchdog takes it down.
    start_watchdog();
    animator.freeze(hwnd, at, monitor).is_ok()
}

/// The end of the freeze-frame, if [`freeze`] put one up (`frozen`, which
/// is cleared): it is taken down two compositor frames from now.
fn release(frozen: &mut bool) {
    if std::mem::take(frozen)
        && let Some(animator) = STATE.with_borrow(|s| s.animator.clone())
    {
        animator.release();
    }
}

/// Rule 1: own desktop, go there, focus the window. Returns the desktops to
/// track, or `None` if a step failed and everything was undone: the window
/// is where it was, still maximized, and the new desktop is gone (or, if
/// Explorer was away to remove it, removed by the look later: see
/// [`catch_up`]).
///
/// With `animation = mac`, a freeze-frame of the window (see [`freeze`])
/// covers it all, from before the first desktop call until the switch is
/// on screen, or until everything was undone; the focus comes after.
/// `restored`: the window's restored frame, as last seen.
fn enter(hwnd: HWND, restored: Option<Rect>) -> Option<Pair> {
    let key = hwnd.0 as isize;
    let slide = sliding();
    let mut frozen = freeze(hwnd, restored);
    let app = desktops::app_name(hwnd);
    let pair = match desktops::enter(hwnd, &app) {
        Ok(pair) => pair,
        Err(failed) => {
            release(&mut frozen);
            let undo = failed.undo.as_ref().map(ToString::to_string);
            log_enter_failed(key, &failed.error.to_string(), undo);
            if let Some(stray) = failed.stray
                && failed.undo.is_some_and(|undo| undo.shell_away())
            {
                keep_stray(stray);
            }
            return None;
        }
    };
    // The focus budget starts when Windows reports the switch: `switch_to`
    // returns once the own desktop is on screen (or after its wait).
    let switched = desktops::switch_to(pair.own, slide).map_err(|e| e.to_string());
    if switched.is_ok() {
        release(&mut frozen);
    }
    let focused = switched.and_then(|()| focus(hwnd, Instant::now()));
    let focused = match focused {
        Ok(focused) => focused,
        Err(error) => {
            // SAFETY: plain query.
            let alive = unsafe { IsWindow(hwnd) }.as_bool();
            let undo = desktops::leave(alive.then_some(hwnd), &pair, false, || {});
            release(&mut frozen);
            // Only a desktop that may still exist is worth the look.
            if undo.shell_away && !undo.removed {
                keep_stray(pair);
            }
            let failed = (!undo.failed.is_empty()).then(|| undo.failed.join("; "));
            log_enter_failed(key, &error, failed);
            return None;
        }
    };
    // Not getting the focus is no reason to undo: the window is where it
    // belongs, and the user may simply have clicked elsewhere.
    log!(
        "enter hwnd={key:#x} app={app} home={:?} own={:?}{}",
        pair.home,
        pair.own,
        focused.note()
    );
    Some(pair)
}

fn log_enter_failed(key: isize, error: &str, undo: Option<String>) {
    match undo {
        None => log!("enter failed hwnd={key:#x} at {error}; rolled back"),
        Some(undo) => {
            log!("enter failed hwnd={key:#x} at {error}; rolling back failed too: {undo}");
        }
    }
}

/// A desktop made for a failed enter that Explorer was away to remove: the
/// look removes it once Explorer is back (what is on it goes home).
fn keep_stray(pair: Pair) {
    STATE.with_borrow_mut(|s| s.strays.push(pair));
    start_probe();
}

/// Why a window leaves its own desktop.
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

/// Rules 2 and 3, and rule 8 for one window: the window (if it is still
/// there: not `gone`) back on home, the own desktop removed. Only a user
/// who was looking at the own desktop is taken home, and only then is a
/// window still there focused, right after the switch; a user looking at
/// another desktop stays where they are (`visible=false`). A quit switches
/// instantly, whatever the animation setting.
///
/// Returns false if the leave is postponed: a step failed because Explorer
/// is away (see [`desktops::Left::shell_away`]); the caller keeps tracking
/// the window, and the look starts (see [`catch_up`]). That is logged once:
/// not again when the leave was `postponed` already. A quit postpones
/// nothing: what failed is logged and left for the next start (rule 7).
fn leave(hwnd: HWND, pair: &Pair, gone: bool, why: Why, postponed: bool) -> bool {
    let key = hwnd.0 as isize;
    let reason = why.word();
    let slide = why != Why::Quit && sliding();
    let mut focused = None;
    // Runs once Windows reports home on screen; the focus budget starts then.
    let switched = || {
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

/// Rule 6: the own desktop is gone, or (unless `own_only`) the window is no
/// longer on it. Asked at decision time, every time. `own_only` for a
/// window that is gone, and for one whose leave was postponed (part of
/// that leave may have moved it home already).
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

/// Makes `hwnd` the foreground window right after the desktop switch that
/// happened at `switched`, if it is still there to focus.
///
/// If the window already has the foreground (Windows usually gives it to
/// the window on screen after a switch), nothing is asked. Otherwise it
/// asks only as [`may_request_focus`] allows: a few times, all within a
/// moment of the switch, never later, so it cannot take the focus back
/// from whatever the user clicks once they see the new desktop. It stops
/// at the first request Windows grants. Ending without the foreground is
/// not a failure; only a window that is gone is.
///
/// Windows refuses the foreground to a background program unless it sent
/// the last input, so every request after the first is preceded by an
/// empty mouse event (no movement, no button). Measured in the test VM:
/// when the first request is refused, the next one, after the empty event,
/// is granted about 20 ms later. The empty event also lifts a foreground
/// lock another program set with `LockSetForegroundWindow`.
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
    /// The window has the foreground.
    granted: bool,
    /// When wingspan asked for it, after the switch.
    requests: Vec<Duration>,
}

impl Focused {
    /// The end of the log line for the action: nothing when the window was
    /// in front without asking, else whether asking worked and when each
    /// request was made (ms after the switch).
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

/// Which windows wingspan looks after: visible top-level windows with a
/// maximize box (what the maximize button, a double-click on the title and
/// Snap need), that are not tool windows and not wingspan's own.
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

/// [`Facts::fullscreen`] for a window that exists (see [`is_fullscreen`]).
fn fullscreen(hwnd: HWND) -> bool {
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

/// [`Facts::was_maximized`] for a window seen for the first time: whether
/// it is maximized, or, if it is minimized, whether it will come back
/// maximized.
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

/// Records every window that exists now, acting on none (rule 7's second
/// half), so a window the user maximizes later is not seen for the first
/// time already maximized.
///
/// Usually they are not opening: each counts as first seen [`OPEN_GRACE`]
/// ago (or, if the clock cannot go back that far, as seen too long ago to
/// be opening), so a maximize by hand right after wingspan starts gets its
/// own desktop. `at_login` (wingspan started at sign-in): each counts as
/// first seen now, so it gets the opening grace. Other programs start
/// alongside wingspan then and put back the maximized state they
/// remembered within the first second; that is not a maximize by hand.
pub fn record_existing(at_login: bool) {
    let first_seen = if at_login {
        Some(Instant::now())
    } else {
        Instant::now().checked_sub(OPEN_GRACE)
    };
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
