//! Watches every top-level window and carries out rules 1 to 3: a window
//! maximized by hand gets its own desktop; restored, closed or hidden, it
//! goes back home.
//!
//! A global WinEvent hook reports window events to this thread through its
//! message loop. Each event makes [`observe`] read that window's state now,
//! ask [`decide`] what to do, do it, and record the outcome. One window is
//! handled at a time: an event that arrives while an action runs is queued
//! and handled right after it, against the updated table, so the events
//! wingspan's own moves cause decide [`Action::Nothing`].

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::marker::PhantomData;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, INPUT, INPUT_MOUSE, LASTINPUTINFO, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE,
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, OBJID_WINDOW, SetForegroundWindow, WINDOWPLACEMENT,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WPF_RESTORETOMAXIMIZED, WS_CAPTION,
    WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX,
};

use crate::decide::{
    Action, Bounds, Facts, decide, is_fullscreen, tick_after, was_maximized_after,
};
use crate::desktops::{self, Pair};
use crate::log;

/// What wingspan remembers about one top-level window.
#[derive(Debug, Clone, Copy)]
struct WindowState {
    /// See [`Facts::was_maximized`].
    was_maximized: bool,
    /// Its desktops, while it is tracked.
    tracked: Option<Pair>,
}

#[derive(Default)]
struct State {
    /// Every window seen, by handle.
    windows: HashMap<isize, WindowState>,
    hooks: Vec<HWINEVENTHOOK>,
    /// A window is being handled.
    busy: bool,
    /// Windows whose events arrived while busy, and whether one of those
    /// events said the window was destroyed.
    queue: VecDeque<(isize, bool)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// The installed hooks; dropping this removes them. It belongs to the
/// thread that installed them, which must run a message loop.
pub struct Hooks {
    _thread_bound: PhantomData<*const ()>,
}

impl Drop for Hooks {
    fn drop(&mut self) {
        shutdown();
    }
}

/// Starts watching: hooks window show/hide/destroy and location changes for
/// every process (except this one) on the calling thread, then records the
/// windows that already exist, without acting on them.
pub fn install() -> Result<Hooks, String> {
    let hooks = Hooks {
        _thread_bound: PhantomData,
    };
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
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
            // Dropping `hooks` removes the ones already set.
            return Err(format!(
                "SetWinEventHook {first:#x}..{last:#x}: {}",
                windows::core::Error::from_win32()
            ));
        }
        STATE.with_borrow_mut(|s| s.hooks.push(hook));
    }
    record_existing();
    Ok(hooks)
}

/// Stops watching. Safe to call more than once.
pub fn shutdown() {
    let hooks = STATE.with_borrow_mut(|s| std::mem::take(&mut s.hooks));
    for hook in hooks {
        // SAFETY: a hook this thread set.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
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
    observe(hwnd, event == EVENT_OBJECT_DESTROY);
}

/// Handles an event about `hwnd` (`destroyed`: the event said so), or
/// queues it if another window is being handled.
fn observe(hwnd: HWND, destroyed: bool) {
    let key = hwnd.0 as isize;
    let queued = STATE.with_borrow_mut(|s| {
        if !s.busy {
            s.busy = true;
            return false;
        }
        match s.queue.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 |= destroyed,
            None => s.queue.push_back((key, destroyed)),
        }
        true
    });
    if queued {
        return;
    }
    handle(hwnd, destroyed);
    while let Some((key, destroyed)) = STATE.with_borrow_mut(|s| s.queue.pop_front()) {
        handle(HWND(key as *mut _), destroyed);
    }
    STATE.with_borrow_mut(|s| s.busy = false);
}

/// The window's state now, as far as rules 1 to 5 care.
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
            fullscreen: exists && fullscreen(hwnd, maximized),
            foreground: exists && GetForegroundWindow() == hwnd,
        }
    }
}

/// One window: record it on first sight, otherwise decide and act.
fn handle(hwnd: HWND, destroyed: bool) {
    let key = hwnd.0 as isize;
    let Some(known) = STATE.with_borrow(|s| s.windows.get(&key).copied()) else {
        if !destroyed && counts(hwnd) {
            let first = WindowState {
                was_maximized: maximized_at_first_sight(hwnd),
                tracked: None,
            };
            STATE.with_borrow_mut(|s| s.windows.insert(key, first));
        }
        return;
    };

    let now = read(hwnd, destroyed);
    let facts = Facts {
        enabled: true,
        excluded: false,
        tracked: known.tracked.is_some(),
        gone: now.gone,
        displaced: known
            .tracked
            .is_some_and(|pair| displaced(hwnd, &pair, now.gone)),
        was_maximized: known.was_maximized,
        maximized: now.maximized,
        minimized: now.minimized,
        fullscreen: now.fullscreen,
        foreground: now.foreground,
    };
    let tracked = match (decide(facts), known.tracked) {
        (Action::Enter, _) if counts(hwnd) => enter(hwnd),
        (Action::Leave, Some(pair)) => {
            leave(hwnd, &pair, now.gone);
            None
        }
        (Action::Forget, Some(_)) => {
            log!("forget hwnd={key:#x}");
            None
        }
        (_, tracked) => tracked,
    };

    STATE.with_borrow_mut(|s| {
        if now.gone {
            // Shown again later, it counts as seen for the first time.
            s.windows.remove(&key);
            return;
        }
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
            },
        );
    });
}

/// Rule 1: own desktop, go there, focus the window. Returns the desktops to
/// track, or `None` if a step failed (and everything was undone).
fn enter(hwnd: HWND) -> Option<Pair> {
    let key = hwnd.0 as isize;
    let since = last_input();
    let app = desktops::app_name(hwnd);
    let pair = match desktops::enter(hwnd, &app) {
        Ok(pair) => pair,
        Err(failed) => {
            log_enter_failed(key, &failed.error, failed.undo);
            return None;
        }
    };
    let focused = match desktops::switch_to(pair.own).and_then(|()| focus(hwnd, since)) {
        Ok(focused) => focused,
        Err(error) => {
            // SAFETY: plain query.
            let alive = unsafe { IsWindow(hwnd) }.as_bool();
            let undo = desktops::leave(alive.then_some(hwnd), &pair).failed;
            let undo = (!undo.is_empty()).then(|| undo.join("; "));
            log_enter_failed(key, &error, undo);
            return None;
        }
    };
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

/// Rules 2 and 3: the window (if it is still there) back on home, the own
/// desktop removed. Only a user who was looking at the own desktop is
/// taken home, and only then is a restored window focused; a user looking
/// at another desktop stays where they are (`visible=false`).
fn leave(hwnd: HWND, pair: &Pair, gone: bool) {
    let key = hwnd.0 as isize;
    let since = last_input();
    let reason = if gone { "gone" } else { "restore" };
    let left = desktops::leave((!gone).then_some(hwnd), pair);
    let mut failed = left.failed;
    let mut note = "";
    if !gone && left.was_on_screen {
        match focus(hwnd, since) {
            Ok(focused) => note = focused.note(),
            Err(e) => failed.push(e),
        }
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
}

/// Rule 6: the own desktop is gone, or (for a window still there) the
/// window is no longer on it.
fn displaced(hwnd: HWND, pair: &Pair, gone: bool) -> bool {
    if !desktops::exists(pair.own) {
        return true;
    }
    // When Windows cannot say where the window is, keep tracking it.
    !gone
        && winvd::get_desktop_by_window(hwnd)
            .and_then(|d| d.get_id())
            .is_ok_and(|on| on != pair.own)
}

/// How long [`focus`] keeps trying.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(1000);

/// Makes `hwnd` the foreground window, if it is still there to focus.
///
/// Windows refuses the foreground to a background program unless it sent
/// the last input, so every try after a refused one first sends an empty
/// mouse event (no movement, no button). Measured in the test VM: after a
/// desktop switch the window usually has the foreground already; when it
/// does not, the first request is refused and the next one, after the
/// empty event, is granted (plain retries failed for a whole second, 3
/// runs out of 3). The empty event also lifts a foreground lock another
/// program set with `LockSetForegroundWindow`.
///
/// It never fights the user: it stops at the first success, and it does
/// not ask at all, or stops asking (without counting that as a failure),
/// once the user has typed or used the mouse since wingspan began the
/// action (`since`, a tick count from [`last_input`]): whatever they are
/// doing then wins. Asking is not harmless: even a refused request shows
/// up as a foreground change of the window (measured).
fn focus(hwnd: HWND, since: u32) -> Result<Focused, String> {
    let started = Instant::now();
    // Anything newer than `seen` is the user's: input up to `since` made
    // wingspan act, and its own empty events are no newer than `seen`.
    let mut seen = since;
    let mut tries = 0;
    loop {
        // SAFETY: plain queries.
        let (foreground, there) = unsafe {
            (
                GetForegroundWindow(),
                IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool(),
            )
        };
        if foreground == hwnd {
            return Ok(Focused::Yes);
        }
        if !there {
            return Err("focus: the window is gone".to_owned());
        }
        if user_input_since(seen) {
            return Ok(Focused::LeftToUser);
        }
        if started.elapsed() >= FOCUS_TIMEOUT {
            return Err(format!(
                "focus: not the foreground window after {tries} tries (foreground: {:#x})",
                foreground.0 as usize
            ));
        }
        // SAFETY: plain calls; a refusal leaves the foreground as it was.
        let done = unsafe {
            if tries > 0 {
                let empty = INPUT {
                    r#type: INPUT_MOUSE,
                    ..Default::default()
                };
                SendInput(&[empty], size_of::<INPUT>() as i32);
                // The event is stamped when it is sent, so it is no newer than this.
                seen = GetTickCount();
            }
            SetForegroundWindow(hwnd).as_bool()
        };
        if done {
            return Ok(Focused::Asked);
        }
        tries += 1;
        thread::sleep(Duration::from_millis(20));
    }
}

/// What [`focus`] ended with, when it did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focused {
    /// The window already had the foreground (Windows gives it to the
    /// window on screen after a desktop switch).
    Yes,
    /// The window got the foreground because wingspan asked for it.
    Asked,
    /// The user typed or used the mouse since wingspan began, so wingspan
    /// did not ask, or stopped asking.
    LeftToUser,
}

impl Focused {
    /// The end of the log line for the action.
    fn note(self) -> &'static str {
        match self {
            Focused::Yes => "",
            Focused::Asked => " focus=asked",
            Focused::LeftToUser => " focus=yielded",
        }
    }
}

/// When the last keyboard or mouse input happened (a tick count), if
/// Windows can say.
fn last_input() -> u32 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: plain query; `info` outlives the call.
    if unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        info.dwTime
    } else {
        0
    }
}

/// Whether keyboard or mouse input happened after tick `seen`.
fn user_input_since(seen: u32) -> bool {
    tick_after(last_input(), seen)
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
fn fullscreen(hwnd: HWND, maximized: bool) -> bool {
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
    is_fullscreen(
        bounds(rect),
        bounds(monitor.rcMonitor),
        maximized,
        has_caption,
    )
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
fn record_existing() {
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` only runs during this call, while `found` lives.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    for hwnd in found {
        if counts(hwnd) {
            let state = WindowState {
                was_maximized: maximized_at_first_sight(hwnd),
                tracked: None,
            };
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
