//! Fill: which maximize a Fill gesture asked for (a mouse hook), and filling a maximized window.

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_SYSTEM_AWARE, DPI_AWARENESS_UNAWARE, GetAwarenessFromDpiAwarenessContext,
    GetDpiForWindow, GetSystemMetricsForDpi, GetWindowDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, IsWindowEnabled, VK_LBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GetAncestor, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetSystemMetrics,
    GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, HC_ACTION, HHOOK, HTCAPTION,
    IsIconic, IsZoomed, MSG, MSLLHOOKSTRUCT, PBT_APMRESUMEAUTOMATIC, PM_NOREMOVE, PeekMessageW,
    PostMessageW, PostThreadMessageW, SM_CXDOUBLECLK, SM_CXDRAG, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
    SM_CYDOUBLECLK, SM_CYDRAG, SM_SWAPBUTTON, SMTO_ABORTIFHUNG, SW_MAXIMIZE, SW_SHOWMAXIMIZED,
    SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOSENDCHANGING, SWP_NOZORDER, SendMessageCallbackW, SendMessageTimeoutW, SetTimer,
    SetWindowPlacement, SetWindowPos, SetWindowsHookExW, ShowWindowAsync, TITLEBARINFOEX,
    UnhookWindowsHookEx, WH_MOUSE_LL, WINDOWPLACEMENT, WM_APP, WM_GETTITLEBARINFOEX,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_POWERBROADCAST, WM_QUIT, WM_TIMER,
    WM_WTSSESSION_CHANGE, WPF_ASYNCWINDOWPLACEMENT, WTS_SESSION_UNLOCK, WindowFromPoint,
};
use windows::core::{s, w};

use crate::anim;
use crate::decide::{
    Armed, Back, Bounds, Click, Gesture, HIT_LIFE, Hit, Hits, Plan, Unsnapped, back_to,
    border_from_maximized, covers, drag_away_rects, fill_plan, frame_before, frame_to_window,
    gesture_on, hit_pending_on, hook_lost, is_console, is_double_click, let_go_rects,
    may_drag_away, note_gesture, on_button, on_one_scale, pack_frame, past_drag_rect,
    press_caption, rearm, remembered_size_framed, resolve, standard_frame, told_twice, window_for,
    within_a_pixel,
};
use crate::log;
use crate::motion::Rect;

/// Fill gestures, the latest per root window, with when the hook saw each ([`note_gesture`]).
static GESTURES: Mutex<Vec<(isize, Gesture, Instant)>> = Mutex::new(Vec::new());

/// The last left-button press: on which root window, when the hook saw it, where.
static PRESS: Mutex<Option<(isize, Instant, POINT)>> = Mutex::new(None);

/// The last left-button release: when the hook saw it, where.
static RELEASE: Mutex<Option<(Instant, POINT)>> = Mutex::new(None);

/// The hook thread's id (for `WM_QUIT`) and handle, while it runs.
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

/// Open hit-tests ([`Ticket`]) for the main thread ([`hit_pending`]): ticket, root window, asked.
static ASKED: Mutex<Vec<(usize, isize, Instant)>> = Mutex::new(Vec::new());

/// How long [`maximize_button`] waits for a window to say where its buttons are.
const BUTTON_MS: u32 = 50;

/// The longest a cover waits for a restore under way to land.
const RESTORE_LANDS: Duration = Duration::from_millis(100);

/// How often the hook thread checks that Windows has not removed its hook.
const CHECK_MS: u32 = 3000;

/// Posted to the hook thread: set the hook again; `wParam` says why ([`AGAIN`]).
const WM_SET_AGAIN: u32 = WM_APP + 7;

/// Posted to wingspan's window by a drag-away (M7.1-R1): `wParam` the window, `lParam` its frame.
pub const WM_FILL_DRAG: u32 = WM_APP + 8;

/// Filled windows the hook may drag away, as the main thread last saw them ([`arm`]); taken on use.
static ARMED: Mutex<Vec<Armed>> = Mutex::new(Vec::new());

/// The armed window last pressed on, as it was then, for a drag Windows moves at full size ([`let_go`]).
static HELD: Mutex<Option<Armed>> = Mutex::new(None);

/// The last double-click if its window was snapped then: its root window, when the hook saw it, its rect.
static SNAPPED: Mutex<Option<(isize, Instant, Bounds)>> = Mutex::new(None);

/// wingspan's window, for [`WM_FILL_DRAG`].
static MAIN: AtomicIsize = AtomicIsize::new(0);

/// Why the hook is set again, as `WM_SET_AGAIN`'s `wParam` gives it.
const AGAIN: [&str; 3] = [
    "lost; set again",
    "set again after unlock",
    "set again after resume",
];

/// What a caption hit-test is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// A title-bar double-click: a Fill gesture, which a maximize may wait for ([`hit_pending`]).
    DoubleClick,
    /// A press on an armed window: a drag of a caption the root draws gives its size back ([`moved`]).
    Press,
}

impl Ask {
    /// What an answer too late, or none, means, for the log.
    fn missed(self) -> &'static str {
        match self {
            Ask::DoubleClick => "no Fill",
            Ask::Press => "no drag-away",
        }
    }
}

/// A caption hit-test on its way: asked of the window under the pointer, then of its root (R21).
struct Ticket {
    id: usize,
    /// The root window: what a caption under the pointer is a gesture on.
    window: HWND,
    asked: Instant,
    /// The root is the window under the pointer: its one answer is the child's.
    same_window: bool,
    hits: Hits,
    ask: Ask,
}

/// A left-button press on an armed window, kept on the hook thread till its first drag move.
#[derive(Debug, Clone, Copy)]
struct Press {
    /// Its hit-test's [`Ticket`].
    ticket: usize,
    /// The root window pressed on.
    window: HWND,
    at: POINT,
    /// `SM_CXDRAG` and `SM_CYDRAG` at the press.
    drag: (i32, i32),
    /// Its hit-test's answer: `Some(true)` caption; `None` none yet.
    caption: Option<bool>,
}

thread_local! {
    /// On the hook thread: the press a next one may make a double-click with.
    static PRESSED: Cell<Option<Click>> = const { Cell::new(None) };
    /// On the hook thread: the hook was called since the last check.
    static SAW: Cell<bool> = const { Cell::new(false) };
    /// On the hook thread: hit-tests asked and not yet resolved; [`on_answer`] finds them by id.
    static TICKETS: RefCell<Vec<Ticket>> = const { RefCell::new(Vec::new()) };
    /// On the hook thread: the next ticket's id.
    static NEXT_TICKET: Cell<usize> = const { Cell::new(0) };
    /// On the hook thread: the press on an armed window, till its button is let go or it drags.
    static PRESSED_ARMED: Cell<Option<Press>> = const { Cell::new(None) };
}

/// Without the hook every maximize is full screen (today's behaviour); a failure is logged once.
pub fn start(window: HWND) {
    MAIN.store(window.0 as isize, Ordering::Relaxed);
    if std::env::var_os("WINGSPAN_TEST_NO_FILL_HOOK").is_some_and(|v| v == "1") {
        log!("fill: hook unavailable: WINGSPAN_TEST_NO_FILL_HOOK is set");
        return;
    }
    let (sent, told) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("fill".to_owned())
        .spawn(move || run(sent));
    let error = match spawned {
        Ok(handle) => match told.recv() {
            Ok(Ok(id)) => {
                *HOOK.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, handle));
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => "the hook thread ended".to_owned(),
        },
        Err(e) => format!("no thread: {e}"),
    };
    log!("fill: hook unavailable: {error}");
}

pub fn stop() {
    disarm_all();
    let Some((id, handle)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    // SAFETY: posting to the hook thread, which has a message queue.
    if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
        let _ = handle.join();
    }
}

/// The hook thread runs; without it no caption is hidden (M11, R10).
pub fn hook_running() -> bool {
    HOOK.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some()
}

/// See [`crate::decide::trigger_for`].
pub fn gesture(window: isize) -> Option<(Gesture, Instant)> {
    gesture_on(
        &GESTURES.lock().unwrap_or_else(PoisonError::into_inner),
        window,
    )
}

/// A double-click's hit-test on root `window` is still on its way ([`hit_pending_on`]).
pub fn hit_pending(window: isize) -> bool {
    let asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    hit_pending_on(
        asked.iter().map(|&(_, on, at)| (on, at)),
        window,
        Instant::now(),
    )
}

/// See [`crate::decide::just_filled`].
pub fn last_press(window: isize) -> Option<Instant> {
    PRESS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .filter(|&(on, _, _)| on == window)
        .map(|(_, at, _)| at)
}

/// A press on `window` since `since` within `button`; none counts without a button.
pub fn pressed_on(window: isize, since: Instant, button: Option<RECT>) -> bool {
    let press = *PRESS.lock().unwrap_or_else(PoisonError::into_inner);
    press.is_some_and(|(on, at, p)| on == window && at >= since && within(p, button))
}

/// That press let go within `button` too: a click there, not a drag off it.
pub fn clicked_on(window: isize, since: Instant, button: Option<RECT>) -> bool {
    let pressed = PRESS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .map(|(_, at, _)| at);
    let release = *RELEASE.lock().unwrap_or_else(PoisonError::into_inner);
    pressed_on(window, since, button)
        && release
            .is_some_and(|(at, p)| pressed.is_some_and(|down| at >= down) && within(p, button))
}

/// See [`on_button`].
fn within(p: POINT, button: Option<RECT>) -> bool {
    on_button(p.x, p.y, button.map(from_win))
}

/// Drops its Fill gestures: a click wingspan acted on is no title double-click.
pub fn spend_gesture(window: isize) {
    GESTURES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|&(on, _, _)| on != window);
}

/// Its maximize (or restore) button in screen coordinates, as it reports it; none if it does not.
pub fn maximize_button(hwnd: HWND) -> Option<RECT> {
    let mut info = TITLEBARINFOEX {
        cbSize: size_of::<TITLEBARINFOEX>() as u32,
        ..Default::default()
    };
    // SAFETY: plain call; `info` outlives it, and Windows copies it across processes for this message.
    let answered = unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_GETTITLEBARINFOEX,
            WPARAM(0),
            LPARAM(&mut info as *mut TITLEBARINFOEX as isize),
            SMTO_ABORTIFHUNG,
            BUTTON_MS,
            None,
        )
    };
    let b = info.rgrect[3];
    (answered.0 != 0 && b.right > b.left && b.bottom > b.top).then_some(b)
}

/// Unlock and resume: the hook is set again, as Windows may have dropped it meanwhile.
pub fn on_session(message: u32, wparam: usize) {
    let why = match (message, wparam as u32) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => 1,
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => 2,
        _ => return,
    };
    if let Some((id, _)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        // SAFETY: posting to the hook thread, which has a message queue.
        let _ = unsafe { PostThreadMessageW(*id, WM_SET_AGAIN, WPARAM(why), LPARAM(0)) };
    }
}

/// The hook may drag `hwnd` away now (M7.1-R1): filled where it is, with `back` to give its size.
pub fn arm(hwnd: HWND, back: Back) {
    let mut rect = RECT::default();
    // SAFETY: plain queries; `rect` outlives them. Read together with the frame: they give the borders.
    let read = unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok();
    let filled = anim::frame_bounds(hwnd).map(bounds);
    // SAFETY: plain query.
    let monitor = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
    let (Some(filled), Some(monitor), true) = (filled, monitor, read) else {
        disarm(hwnd);
        return;
    };
    let (rect, border) = (from_win(rect), border(hwnd));
    let entry = Armed {
        window: hwnd.0 as isize,
        filled,
        rect,
        remembered: remembered_size_framed(back, (rect, filled), border),
        border,
        monitor: from_win(monitor.rcMonitor),
        work: from_win(monitor.rcWork),
    };
    let mut armed = ARMED.lock().unwrap_or_else(PoisonError::into_inner);
    armed.retain(|a| a.window != entry.window);
    armed.push(entry);
}

/// Not filled any more (or gone): a drag of `hwnd` moves it as it is.
pub fn disarm(hwnd: HWND) {
    ARMED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|a| a.window != hwnd.0 as isize);
}

/// Paused, stopped or quitting: no drag gives any window its size back.
pub fn disarm_all() {
    ARMED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    *HELD.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The last press was on it, filled then: once let go it may need [`let_go`].
pub fn held(hwnd: HWND) -> bool {
    HELD.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some_and(|a| a.window == hwnd.0 as isize)
}

/// A filled window Windows moved at full size gets its old size around the pointer, now that it is let go ([`let_go_rects`]); the frame it goes to.
pub fn let_go(hwnd: HWND) -> Option<Bounds> {
    let (_, down, from) = (*PRESS.lock().unwrap_or_else(PoisonError::into_inner))?;
    let (up, at) = (*RELEASE.lock().unwrap_or_else(PoisonError::into_inner))?;
    // Cancelled with the button still down, or pressed again already.
    if up < down {
        return None;
    }
    let armed = HELD
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take_if(|a| a.window == hwnd.0 as isize)?;
    // At the top edge Windows maximizes it, however late: that is a Fill.
    let to_top = gesture(armed.window).is_some_and(|(_, noted)| noted >= down);
    // SAFETY: plain queries.
    let (dragged, normal) = unsafe {
        let (width, height) = (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG));
        (
            past_drag_rect((from.x, from.y), (at.x, at.y), width, height),
            !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool(),
        )
    };
    if to_top || !dragged || !normal || in_move_size(hwnd) {
        return None;
    }
    let (window, _) = measure(hwnd)?;
    // SAFETY: plain query.
    let on = monitor_info(unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) })?;
    let (frame, to) = let_go_rects(&armed, window, (at.x, at.y), from_win(on.rcWork))?;
    move_window(hwnd, to)
        .inspect_err(|e| {
            log!(
                "fill: let go hwnd={:#x}: {e}; left at full size",
                armed.window
            )
        })
        .ok()?;
    Some(frame)
}

type IsWindowArranged = unsafe extern "system" fn(HWND) -> BOOL;

/// In no import library, as its documentation says; `None` where user32 lacks it: a double-click then only ends the snap.
fn is_window_arranged() -> Option<IsWindowArranged> {
    static FOUND: OnceLock<Option<IsWindowArranged>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        // SAFETY: lookups in user32, loaded in every process with windows; the type is IsWindowArranged's.
        let found = unsafe {
            GetModuleHandleW(w!("user32.dll"))
                .ok()
                .and_then(|user32| GetProcAddress(user32, s!("IsWindowArranged")))
                .map(|found| {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, IsWindowArranged>(
                        found,
                    )
                })
        };
        if found.is_none() {
            log!("fill: no IsWindowArranged; a snapped window fills at the second double-click");
        }
        found
    })
}

/// Snapped to a part of its screen.
fn is_snapped(hwnd: HWND) -> bool {
    // SAFETY: a plain query; a stale handle just answers no.
    is_window_arranged().is_some_and(|arranged| unsafe { arranged(hwnd) }.as_bool())
}

/// See [`crate::decide::unsnapped`]; `spent`: its Fill gestures up to then are.
pub fn unsnapped(hwnd: HWND, spent: Option<Instant>) -> Unsnapped {
    let key = hwnd.0 as isize;
    let snapped = *SNAPPED.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((_, pressed, was)) = snapped.filter(|&(on, ..)| on == key) else {
        return Unsnapped::No;
    };
    let moved = measure(hwnd).is_some_and(|(now, _)| !within_a_pixel(now, was));
    // Before the gesture: an answer notes it first, then closes its ticket.
    let pending = hit_pending(key);
    crate::decide::unsnapped(
        Some(pressed),
        moved,
        is_snapped(hwnd),
        pending,
        gesture(key).map(|(_, at)| at),
        spent,
        Instant::now(),
    )
}

/// Its double-click found it snapped and Windows maximized it at once (build 26300), so its un-snapped frame was never seen; asked once.
pub fn maximized_from_snap(hwnd: HWND) -> bool {
    let mut snapped = SNAPPED.lock().unwrap_or_else(PoisonError::into_inner);
    let found = snapped.take_if(|on| on.0 == hwnd.0 as isize).is_some();
    if found {
        log!(
            "fill: hwnd={:#x} maximized from its snap; its place is the one from before",
            hwnd.0 as isize
        );
    }
    found
}

/// The maximize that Windows leaves to the next double-click, posted; its gesture makes it a Fill.
pub fn maximize_unsnapped(hwnd: HWND) {
    *SNAPPED.lock().unwrap_or_else(PoisonError::into_inner) = None;
    log!(
        "fill: double-click on snapped hwnd={:#x}; maximized for its Fill",
        hwnd.0 as isize
    );
    // SAFETY: plain call, posted to the window's own thread.
    let _ = unsafe { ShowWindowAsync(hwnd, SW_MAXIMIZE) };
}

/// Sends its thread id once the hook is set (or why not), then pumps until `WM_QUIT`.
fn run(sent: Sender<Result<u32, String>>) {
    let mut msg = MSG::default();
    // SAFETY: plain calls; `msg` outlives them. The peek gives the thread its queue for `stop`.
    unsafe {
        // Run soon however busy the machine: past LowLevelHooksTimeout Windows removes the hook.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let mut tries = 0u32;
    let mut hook = match set_hook() {
        Ok(hook) => hook,
        Err(e) => {
            let _ = sent.send(Err(e));
            return;
        }
    };
    if std::env::var_os("WINGSPAN_TEST_FILL_HOOK_LOST").is_some_and(|v| v == "1") {
        // SAFETY: the hook this thread set; removed as Windows removes a slow one, without a word.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    // SAFETY: plain call; a thread timer: its `WM_TIMER` comes to this loop.
    let _ = unsafe { SetTimer(None, 0, CHECK_MS, None) };
    // SAFETY: plain query.
    let _ = sent.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut was = cursor_at();
    let mut armed = true;
    // SAFETY: `msg` outlives each call; the hook is called from inside GetMessageW.
    let ended = loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => break None,
            -1 => break Some(windows::core::Error::from_win32()),
            _ => {}
        }
        match msg.message {
            WM_TIMER => {
                drop_unanswered();
                let saw = SAW.replace(false);
                let now = cursor_at();
                let moved = now.is_some() && was.is_some() && now != was;
                was = now;
                let lost = hook_lost(&mut armed, moved, saw);
                if lost {
                    let (new, ok) = set_again(hook, AGAIN[0], &mut tries);
                    hook = new;
                    rearm(&mut armed, lost, ok);
                }
            }
            WM_SET_AGAIN => {
                let why = AGAIN.get(msg.wParam.0).unwrap_or(&AGAIN[0]);
                let (new, ok) = set_again(hook, why, &mut tries);
                hook = new;
                // Failed: armed again, so each check after the pointer moves tries once more.
                rearm(&mut armed, true, ok);
            }
            _ => {}
        }
    };
    // SAFETY: the hook this thread set.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    // Their answers will never be read: nothing waits for them any more.
    ASKED.lock().unwrap_or_else(PoisonError::into_inner).clear();
    if let Some(e) = ended {
        log!("fill: hook stopped: {e}; every maximize is full screen");
    }
}

fn set_hook() -> Result<HHOOK, String> {
    if let Some(e) = test_failure() {
        return Err(e);
    }
    // SAFETY: plain calls; `on_mouse` matches HOOKPROC and lives as long as the exe.
    unsafe {
        GetModuleHandleW(None).and_then(|module| {
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), HINSTANCE::from(module), 0)
        })
    }
    .map_err(|e| format!("SetWindowsHookExW: {e}"))
}

/// Test only: with `WINGSPAN_TEST_FILL_HOOK_FAIL_SETS=N`, the N calls after the first fail.
fn test_failure() -> Option<String> {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let fails: u32 = std::env::var("WINGSPAN_TEST_FILL_HOOK_FAIL_SETS")
        .ok()?
        .parse()
        .ok()?;
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    (1..=fails)
        .contains(&call)
        .then(|| "SetWindowsHookExW: test failure".to_string())
}

/// A new hook first, so none is missing meanwhile; then the old one goes, if Windows left it.
fn set_again(old: HHOOK, why: &str, tries: &mut u32) -> (HHOOK, bool) {
    match set_hook() {
        Ok(new) => {
            if new != old {
                // SAFETY: the hook this thread set; removed by Windows already, this fails.
                let _ = unsafe { UnhookWindowsHookEx(old) };
            }
            if *tries == 0 {
                log!("fill: hook {why}");
            } else {
                log!("fill: hook set again after {} tries", *tries + 1);
            }
            *tries = 0;
            (new, true)
        }
        Err(e) => {
            // Said once per run of failures.
            if *tries == 0 {
                log!("fill: hook {why}: failed: {e}");
            }
            *tries += 1;
            (old, false)
        }
    }
}

fn cursor_at() -> Option<POINT> {
    let mut at = POINT::default();
    // SAFETY: plain query; `at` outlives it. It fails while another desktop has the input.
    unsafe { GetCursorPos(&mut at) }.ok().map(|()| at)
}

/// Returns at once, always: a hit-test's answer comes later ([`on_answer`]).
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    SAW.set(true);
    if code == HC_ACTION as i32 {
        // SAFETY: with HC_ACTION, `lparam` points at this event's MSLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        crate::zones::at(wparam.0 as u32, event.pt.x, event.pt.y);
        match wparam.0 as u32 {
            WM_LBUTTONDOWN => pressed(event),
            WM_MOUSEMOVE => moved(event),
            WM_LBUTTONUP => {
                *RELEASE.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((Instant::now(), event.pt));
                // Let go before a drag: only a click, which changes nothing (M7.1-R1).
                PRESSED_ARMED.set(None);
                released(event.pt);
            }
            _ => {}
        }
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}

/// A title-bar double-click, by Windows' own rule ([`is_double_click`]) and hit-test.
fn pressed(event: &MSLLHOOKSTRUCT) {
    let at = event.pt;
    // SAFETY: plain queries.
    let under = unsafe { WindowFromPoint(at) };
    // SAFETY: plain query.
    let window = unsafe { GetAncestor(under, GA_ROOT) };
    PRESSED_ARMED.set(None);
    *HELD.lock().unwrap_or_else(PoisonError::into_inner) = None;
    if window.is_invalid() || ours(window) {
        PRESSED.set(None);
        return;
    }
    *PRESS.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((window.0 as isize, Instant::now(), at));
    let click = Click {
        at_ms: event.time,
        x: at.x,
        y: at.y,
        window: window.0 as isize,
    };
    let first = PRESSED.replace(Some(click));
    // SAFETY: plain queries.
    let (limit, width, height) = unsafe {
        (
            GetDoubleClickTime(),
            GetSystemMetrics(SM_CXDOUBLECLK),
            GetSystemMetrics(SM_CYDOUBLECLK),
        )
    };
    if !first.is_some_and(|first| is_double_click(first, click, limit, width, height)) {
        // A double-click's second press is Windows' maximize, never a drag-away.
        if let Some(armed) = armed_as(window) {
            *HELD.lock().unwrap_or_else(PoisonError::into_inner) = Some(armed);
            pressed_armed(under, window, at);
        }
        return;
    }
    // A third press starts a new pair, as in Windows.
    PRESSED.set(None);
    // SAFETY: plain query; zoomed, a double-click restores (no Fill), and an app's own full screen has no caption (M7.1-R3).
    if unsafe { IsZoomed(window) }.as_bool() {
        return;
    }
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    let read = unsafe { GetWindowRect(window, &mut rect) }.is_ok();
    *SNAPPED.lock().unwrap_or_else(PoisonError::into_inner) =
        (read && is_snapped(window)).then(|| (window.0 as isize, Instant::now(), from_win(rect)));
    ask_caption(next_ticket(), under, window, at, Ask::DoubleClick);
}

fn armed_as(window: HWND) -> Option<Armed> {
    let armed = ARMED.lock().unwrap_or_else(PoisonError::into_inner);
    armed
        .iter()
        .find(|a| a.window == window.0 as isize)
        .copied()
}

/// Only noted, and its hit-test asked: nothing changes unless it becomes a drag ([`moved`]).
fn pressed_armed(under: HWND, window: HWND, at: POINT) {
    let ticket = next_ticket();
    // SAFETY: plain queries.
    let drag = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
    // Before the ask: a send that fails is answered at once.
    PRESSED_ARMED.set(Some(Press {
        ticket,
        window,
        at,
        drag,
        caption: None,
    }));
    ask_caption(ticket, under, window, at, Ask::Press);
}

fn next_ticket() -> usize {
    NEXT_TICKET.replace(NEXT_TICKET.get().wrapping_add(1))
}

/// Asks `under`, then `window` (its root), if `at` is on a caption; never waits ([`answered`]).
fn ask_caption(id: usize, under: HWND, window: HWND, at: POINT, ask: Ask) {
    let same_window = under == window;
    let asked = Instant::now();
    if ask == Ask::DoubleClick {
        ASKED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, window.0 as isize, asked));
    }
    TICKETS.with_borrow_mut(|tickets| {
        tickets.push(Ticket {
            id,
            window,
            asked,
            same_window,
            hits: Hits::default(),
            ask,
        });
    });
    // The window under the pointer first: Explorer's title bar is a child; only it says caption.
    let child_asked = send_hit_test(under, at, id, false);
    let root_asked = same_window || send_hit_test(window, at, id, true);
    if !child_asked {
        answered(id, false, Hit::Missing);
    }
    if !root_asked {
        answered(id, true, Hit::Missing);
    }
}

/// `WM_NCHITTEST`, not waited for: [`on_answer`] runs when this thread next pumps.
fn send_hit_test(window: HWND, at: POINT, id: usize, root: bool) -> bool {
    // MAKELPARAM(x, y): screen x in the low word, y in the high word.
    let point = ((u32::from(at.y as u16) << 16) | u32::from(at.x as u16)) as isize;
    // The ticket and which window: [`on_answer`] gets it back.
    let data = (id << 1) | usize::from(root);
    // SAFETY: plain call; `on_answer` matches SENDASYNCPROC and lives as long as the exe.
    unsafe {
        SendMessageCallbackW(
            window,
            WM_NCHITTEST,
            WPARAM(0),
            LPARAM(point),
            Some(on_answer),
            data,
        )
    }
    .is_ok()
}

/// Run by `GetMessageW` on the hook thread, never inside the hook: one window's answer.
unsafe extern "system" fn on_answer(_window: HWND, _message: u32, data: usize, result: LRESULT) {
    let hit = if result.0 == HTCAPTION as isize {
        Hit::Caption
    } else {
        Hit::Other
    };
    answered(data >> 1, data & 1 == 1, hit);
}

/// Resolved ([`resolve`]) or too late ([`HIT_LIFE`]): the ticket ends; a closed one is ignored.
fn answered(id: usize, root: bool, hit: Hit) {
    let ended = TICKETS.with_borrow_mut(|tickets| {
        let at = tickets.iter().position(|t| t.id == id)?;
        let ticket = &mut tickets[at];
        let slot = if root {
            &mut ticket.hits.root
        } else {
            &mut ticket.hits.child
        };
        *slot = Some(hit);
        let late = ticket.asked.elapsed() >= HIT_LIFE;
        let caption = match (late, ticket.ask) {
            (true, _) => false,
            (false, Ask::DoubleClick) => resolve(ticket.hits, ticket.same_window)?,
            (false, Ask::Press) => press_caption(ticket.hits, ticket.same_window)?,
        };
        Some((tickets.swap_remove(at), caption, late))
    });
    let Some((ticket, caption, late)) = ended else {
        return;
    };
    if late {
        log!(
            "fill: hit-test on hwnd={:#x} answered after {} ms; {}",
            ticket.window.0 as isize,
            ticket.asked.elapsed().as_millis(),
            ticket.ask.missed()
        );
    } else {
        match ticket.ask {
            Ask::DoubleClick if caption => {
                note(Gesture::TitleDoubleClick, ticket.window, ticket.asked);
            }
            Ask::DoubleClick => {}
            Ask::Press => press_answered(ticket.id, caption),
        }
    }
    // Only now: a main thread that saw it open sees its gesture too ([`hit_pending`]).
    forget(ticket.id);
}

/// Each check: hit-tests unanswered for [`HIT_LIFE`] (hung or gone) are dropped, said once each.
fn drop_unanswered() {
    let old = TICKETS.with_borrow_mut(|tickets| {
        let mut old = Vec::new();
        tickets.retain_mut(|t| {
            let keep = t.asked.elapsed() < HIT_LIFE;
            if !keep {
                old.push((t.id, t.window, t.asked, t.ask));
            }
            keep
        });
        old
    });
    for (id, window, asked, ask) in old {
        forget(id);
        log!(
            "fill: hit-test on hwnd={:#x} unanswered after {} ms; {}",
            window.0 as isize,
            asked.elapsed().as_millis(),
            ask.missed()
        );
    }
}

/// The main thread no longer waits for ticket `id`.
fn forget(id: usize) {
    ASKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|&(open, ..)| open != id);
}

/// A caption drag let go at its monitor's top edge: Windows maximizes it after this returns.
fn released(at: POINT) {
    let at_top = monitor_info(
        // SAFETY: plain query.
        unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) },
    )
    .is_some_and(|m| at.y.abs_diff(m.rcMonitor.top) <= 1);
    if !at_top {
        return;
    }
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    if let Some(window) = move_loop(front).flatten()
        && !window.is_invalid()
        && !ours(window)
    {
        note(Gesture::DragToTop, window, Instant::now());
    }
}

/// The menus, move loop and focus of `hwnd`'s thread; `None` if unread. Nothing is sent to the app.
pub fn gui_info(hwnd: HWND) -> Option<GUITHREADINFO> {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `gui` outlives them.
    let known = unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        // Not the thread that runs a console window: 0, the foreground's, is asked instead.
        let asked = if is_console(&anim::class_of(hwnd)) {
            0
        } else {
            thread
        };
        thread != 0 && GetGUIThreadInfo(asked, &mut gui).is_ok()
    };
    known.then_some(gui)
}

/// The root window that the move or size loop of `hwnd`'s thread is on: `Some(None)` no loop; `None` not known.
fn move_loop(hwnd: HWND) -> Option<Option<HWND>> {
    let gui = gui_info(hwnd)?;
    let moving = gui.flags.0 & GUI_INMOVESIZE.0 != 0;
    // SAFETY: plain query.
    Some(moving.then(|| unsafe { GetAncestor(gui.hwndMoveSize, GA_ROOT) }))
}

/// The armed press's hit-test answered; a later press has its own ticket, so this one is ignored.
fn press_answered(ticket: usize, caption: bool) {
    if let Some(press) = PRESSED_ARMED.get().filter(|p| p.ticket == ticket) {
        PRESSED_ARMED.set(Some(Press {
            caption: Some(caption),
            ..press
        }));
    }
}

/// The first move past the drag rectangle: a caption drag of an armed window gets its size back.
fn moved(event: &MSLLHOOKSTRUCT) {
    let Some(press) = PRESSED_ARMED.get() else {
        return;
    };
    let (from, at) = ((press.at.x, press.at.y), (event.pt.x, event.pt.y));
    if !past_drag_rect(from, at, press.drag.0, press.drag.1) {
        return;
    }
    // Once per press, whatever comes of it.
    PRESSED_ARMED.set(None);
    if press.caption != Some(true) {
        return;
    }
    let window = press.window;
    // SAFETY: plain queries.
    let (held, zoomed, enabled) = unsafe {
        // The physical button that is the left one now.
        let left = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        (
            GetAsyncKeyState(i32::from(left.0)) < 0,
            IsZoomed(window).as_bool(),
            IsWindowEnabled(window).as_bool(),
        )
    };
    let looping = move_loop(window).map(|on| on == Some(window));
    // Not taken: still filled, it stays armed (a modal dialog's owner, a held press).
    if !may_drag_away(press.caption, held, zoomed, enabled, looping) {
        return;
    }
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    if unsafe { GetWindowRect(window, &mut rect) }.is_err() {
        return;
    }
    let rects = {
        let mut armed = ARMED.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(at) = armed.iter().position(|a| a.window == window.0 as isize) else {
            return;
        };
        let rects = drag_away_rects(&armed[at], from_win(rect), from);
        if rects.is_some() {
            // Fires once: the main thread arms it again only if it is filled again.
            armed.swap_remove(at);
        }
        rects
    };
    let Some((frame, to)) = rects else {
        return;
    };
    // Posted, so it lands before its move loop (V2c).
    if move_window(window, to).is_ok() {
        let main = HWND(MAIN.load(Ordering::Relaxed) as *mut _);
        // A 64-bit lParam (x64 only) holds the frame; the main thread forgets the Fill.
        let frame = LPARAM(pack_frame(frame) as isize);
        // SAFETY: posting to wingspan's window; a failure leaves the Fill to the flag's rules.
        let _ = unsafe { PostMessageW(main, WM_FILL_DRAG, WPARAM(window.0 as usize), frame) };
    }
}

/// `at`: when the gesture happened (a double-click's second press, not its hit-test's answer).
fn note(gesture: Gesture, window: HWND, at: Instant) {
    let mut gestures = GESTURES.lock().unwrap_or_else(PoisonError::into_inner);
    note_gesture(&mut gestures, window.0 as isize, gesture, at);
}

fn ours(window: HWND) -> bool {
    let mut pid = 0;
    // SAFETY: plain queries; `pid` outlives them.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// What [`apply`] asked for: `to` for the log, the frame to [`correct`] to, how to come back.
pub struct Applied {
    pub to: Rect,
    pub settle: Option<Rect>,
    pub remember: Option<Back>,
    /// Filled (not put back): the window's filled flag from now on (M7.1-R6).
    pub filled: bool,
}

/// Asks, never waits: normal in its work area, or back as `remembered` says ([`fill_plan`]); `seen`: [`normal_place`] with `before`.
pub fn apply(
    hwnd: HWND,
    before: Option<Rect>,
    seen: Option<Bounds>,
    remembered: Option<Back>,
    by_placement: bool,
    filled: bool,
) -> Result<Applied, String> {
    // SAFETY: plain query.
    if !unsafe { IsZoomed(hwnd) }.as_bool() {
        return Err("no longer maximized".to_owned());
    }
    // SAFETY: plain query.
    let monitor = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
        .ok_or("no monitor")?;
    let work = from_win(monitor.rcWork);
    let placement = placement_of(hwnd)?;
    let held = from_win(placement.rcNormalPosition);
    let before = frame_before(before.map(bounds), seen, held);
    let snapped = before.map(|frame| {
        if within_a_pixel(frame, work) {
            work
        } else {
            frame
        }
    });
    let normal = to_screen(held);
    let border = border(hwnd);
    let fresh = back_to(
        before,
        held,
        standard_frame(normal, border),
        work,
        by_placement,
    );
    let framed = |frame| to_workspace(window_for(frame, before.map(|b| (normal, b)), border));
    let plan = fill_plan(filled, snapped, work, fresh, remembered);
    let (window, settle, remember) = match plan {
        // Its own place again, exactly: nothing to correct.
        Plan::Back(Back::Placement(place)) => (place, None, None),
        Plan::Back(Back::Frame(frame)) => (framed(frame), Some(frame), None),
        Plan::Fill(to, remember) => (framed(to), Some(to), remember),
    };
    // Not activated: an opening window may fill in the background.
    set_place(hwnd, placement, window, SW_SHOWNOACTIVATE.0 as u32)?;
    Ok(Applied {
        to: rect(settle.unwrap_or_else(|| to_screen(window))),
        settle: settle.map(rect),
        remember,
        filled: matches!(plan, Plan::Fill(..)),
    })
}

/// The Fill seen done at `frame`: borders guessed wrong leave it off; one posted move fixes it. False: it has moved since.
pub fn correct(hwnd: HWND, target: Rect, frame: Rect) -> bool {
    let mut window = RECT::default();
    // SAFETY: plain queries; `window` outlives them. An app that maximized again keeps that.
    let movable = unsafe { !IsZoomed(hwnd).as_bool() && GetWindowRect(hwnd, &mut window).is_ok() };
    if !movable {
        return true;
    }
    // The same frame before and after its rect was read: the two belong together.
    if anim::frame_bounds(hwnd) != Some(frame) {
        return false;
    }
    let to = frame_to_window(bounds(target), from_win(window), bounds(frame));
    // A failure leaves the window filled within its borders' error.
    let _ = move_window(hwnd, to);
    true
}

/// What [`cover_monitor`] asked for: the visible frame, the old place (workspace coordinates), the monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Covered {
    pub frame: Bounds,
    pub back: Bounds,
    pub monitor: Bounds,
    /// Maximized when covered: an enter that fails maximizes it again, else puts it back (P4).
    pub maximized: bool,
    /// Where `back` came from: `normal` (its restore rect) or `measured` (its rect then), for the log.
    pub back_from: &'static str,
    /// A restore under way when covered: how long the cover waited for it, and whether it landed.
    pub waited: Option<(Duration, bool)>,
}

/// Normal, its frame on its monitor's `rcMonitor`; old place = its restore rect if maximized, else its rect.
pub fn cover_monitor(hwnd: HWND) -> Result<Covered, String> {
    // SAFETY: plain query.
    let monitor = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
        .ok_or("no monitor")?;
    let target = from_win(monitor.rcMonitor);
    let work = from_win(monitor.rcWork);
    let holding =
        |m: Option<(Bounds, Bounds)>| m.is_some_and(|(w, f)| covers(w, work) || covers(f, work));
    let started = Instant::now();
    let mut waited = None;
    // One placement says maximized and holds its restore rect; read apart, a restore between them gave the maximized rect.
    let (placement, measured) = loop {
        let placement = placement_of(hwnd)?;
        let normal = placement.showCmd != SW_SHOWMAXIMIZED.0 as u32
            && placement.showCmd != SW_SHOWMINIMIZED.0 as u32;
        let measured = if normal { measure(hwnd) } else { None };
        // Normal at the maximized rect: a restore under way; till it lands its normal rect reads as that too.
        let restoring = normal
            && (holding(measured) || covers(to_screen(from_win(placement.rcNormalPosition)), work));
        let spent = started.elapsed();
        if restoring && spent < RESTORE_LANDS {
            waited = Some((spent, false));
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        if let Some(w) = waited.as_mut() {
            *w = (spent, !restoring);
        }
        break (placement, measured);
    };
    let maximized = placement.showCmd == SW_SHOWMAXIMIZED.0 as u32;
    // Holding the work area is a restore that never landed (or a normal window that size): its normal place is kept.
    let (back, back_from) = match measured {
        Some((window, _)) if !holding(measured) => (to_workspace(window), "measured"),
        _ => (from_win(placement.rcNormalPosition), "normal"),
    };
    // Right at once: moved to the exact screen later, a window without borders flashes the taskbar.
    let border = maximized
        .then(|| measure(hwnd))
        .flatten()
        .and_then(|(window, frame)| {
            border_from_maximized(window, frame, client_size(hwnd)?, target)
        })
        .unwrap_or_else(|| border(hwnd));
    let window = to_workspace(window_for(target, measured, border));
    set_place(hwnd, placement, window, SW_SHOWNOACTIVATE.0 as u32)?;
    Ok(Covered {
        frame: target,
        back,
        monitor: target,
        maximized,
        back_from,
        waited,
    })
}

/// Its old place exactly (`rcNormalPosition` = `back`), normal, not activated; nothing to correct.
pub fn put_back(hwnd: HWND, back: Bounds) -> Result<(), String> {
    place(hwnd, back, SW_SHOWNOACTIVATE.0 as u32)
}

/// Minimized still, restoring to `back`.
pub fn restore_to(hwnd: HWND, back: Bounds) -> Result<(), String> {
    place(hwnd, back, SW_SHOWMINNOACTIVE.0 as u32)
}

/// Maximized, restoring to `back` (show-all, the start's replay); a minimized one stays minimized (`false`).
pub fn maximize_back(hwnd: HWND, back: Bounds) -> Result<bool, String> {
    // SAFETY: plain query.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return restore_to(hwnd, back).map(|()| false);
    }
    place(hwnd, back, SW_MAXIMIZE.0 as u32).map(|()| true)
}

fn place(hwnd: HWND, back: Bounds, show: u32) -> Result<(), String> {
    set_place(hwnd, placement_of(hwnd)?, back, show)
}

/// Its normal place `at` (workspace coordinates), shown as `show`; `was`: its placement until now.
fn set_place(hwnd: HWND, was: WINDOWPLACEMENT, at: Bounds, show: u32) -> Result<(), String> {
    let put = |was: WINDOWPLACEMENT, at: Bounds| {
        let placement = WINDOWPLACEMENT {
            rcNormalPosition: to_win(at),
            showCmd: show,
            // Posted to the window's thread: a busy or hung app never holds up wingspan.
            flags: was.flags | WPF_ASYNCWINDOWPLACEMENT,
            ..was
        };
        // SAFETY: plain call; `placement` outlives it.
        unsafe { SetWindowPlacement(hwnd, &placement) }
            .map_err(|e| format!("SetWindowPlacement: {e}"))
    };
    let to = to_screen(at);
    in_its_pixels(hwnd, to, |to| put(placement_of(hwnd)?, to_workspace(to)))
        .unwrap_or_else(|| put(was, at))?;
    let was_normal =
        was.showCmd != SW_SHOWMAXIMIZED.0 as u32 && was.showCmd != SW_SHOWMINIMIZED.0 as u32;
    let to_normal = show == SW_SHOWNOACTIVATE.0 as u32;
    if told_twice(was_normal, to_normal) || (to_normal && is_console(&anim::class_of(hwnd))) {
        // Right behind the placement; a window already there stays as it is.
        let _ = move_window(hwnd, to);
    }
    Ok(())
}

/// Its window rect becomes `to`, posted to its thread (never waits).
fn move_window(hwnd: HWND, to: Bounds) -> windows::core::Result<()> {
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    if is_console(&anim::class_of(hwnd)) {
        // Told, not asked: it would refuse.
        flags |= SWP_NOSENDCHANGING;
    }
    let place = |to: Bounds| {
        // SAFETY: plain call.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND::default(),
                to.left,
                to.top,
                to.right - to.left,
                to.bottom - to.top,
                flags,
            )
        }
    };
    in_its_pixels(hwnd, to, place).unwrap_or_else(|| place(to))
}

/// `f` with `at` in the own pixels of a window that Windows scales (else `None`): in ours each corner takes the scale of the screen it is on.
pub fn in_its_pixels<T>(hwnd: HWND, at: Bounds, f: impl FnOnce(Bounds) -> T) -> Option<T> {
    // SAFETY: plain query; the RECT outlives it.
    let screen = unsafe { MonitorFromRect(&to_win(at), MONITOR_DEFAULTTONEAREST) };
    let (ours, its) = scaled(hwnd, screen)?;
    // SAFETY: the window's own awareness for this thread, taken back below.
    let was = unsafe { SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd)) };
    let done = f(on_one_scale(at, ours, its));
    // SAFETY: as above.
    unsafe { SetThreadDpiAwarenessContext(was) };
    Some(done)
}

/// `screen` in our pixels and in those of a window that Windows scales; `None` if it is per-monitor aware.
fn scaled(hwnd: HWND, screen: HMONITOR) -> Option<(Bounds, Bounds)> {
    // SAFETY: plain queries.
    let (its, awareness) = unsafe {
        let its = GetWindowDpiAwarenessContext(hwnd);
        (its, GetAwarenessFromDpiAwarenessContext(its))
    };
    if awareness != DPI_AWARENESS_UNAWARE && awareness != DPI_AWARENESS_SYSTEM_AWARE {
        return None;
    }
    let ours = monitor_info(screen)?;
    // SAFETY: the window's own awareness for this thread, taken back at once.
    let its = unsafe {
        let was = SetThreadDpiAwarenessContext(its);
        let seen = monitor_info(screen);
        SetThreadDpiAwarenessContext(was);
        seen?
    };
    Some((from_win(ours.rcMonitor), from_win(its.rcMonitor)))
}

fn placement_of(hwnd: HWND) -> Result<WINDOWPLACEMENT, String> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .map_err(|e| format!("GetWindowPlacement: {e}"))?;
    Ok(placement)
}

/// Its `rcNormalPosition` now: where it is, or for a snapped or maximized window where it was before.
pub fn normal_place(hwnd: HWND) -> Option<Bounds> {
    placement_of(hwnd)
        .ok()
        .map(|p| from_win(p.rcNormalPosition))
}

/// Its window rect and visible frame now, in screen coordinates.
pub fn measure(hwnd: HWND) -> Option<(Bounds, Bounds)> {
    let frame = anim::frame_bounds(hwnd).map(bounds)?;
    let mut window = RECT::default();
    // SAFETY: plain query; `window` outlives it.
    unsafe { GetWindowRect(hwnd, &mut window) }.ok()?;
    Some((from_win(window), frame))
}

fn client_size(hwnd: HWND) -> Option<(i32, i32)> {
    let mut client = RECT::default();
    // SAFETY: plain query; `client` outlives it.
    unsafe { GetClientRect(hwnd, &mut client) }.ok()?;
    Some((client.right, client.bottom))
}

/// A workspace window rect (an old place) as the visible frame it gives, with the borders it has now.
pub fn frame_of(hwnd: HWND, place: Bounds) -> Option<Bounds> {
    let (window, frame) = measure(hwnd)?;
    let at = to_screen(place);
    Some(Bounds {
        left: at.left + frame.left - window.left,
        top: at.top + frame.top - window.top,
        right: at.right + frame.right - window.right,
        bottom: at.bottom + frame.bottom - window.bottom,
    })
}

/// A title drag or border resize of it is under way (its thread is in the move/size loop).
pub fn in_move_size(hwnd: HWND) -> bool {
    move_loop(hwnd).flatten() == Some(hwnd)
}

/// Its monitor's `rcMonitor` and `rcWork`.
pub fn screen_of(hwnd: HWND) -> Option<(Bounds, Bounds)> {
    // SAFETY: plain query.
    let m = monitor_info(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })?;
    Some((from_win(m.rcMonitor), from_win(m.rcWork)))
}

/// Moves it so its frame is `frame`, posted (never waits); a maximized window stays so.
pub fn move_frame(hwnd: HWND, frame: Bounds) {
    let Some(now) = anim::frame_bounds(hwnd) else {
        return;
    };
    if bounds(now) != frame {
        correct(hwnd, rect(frame), now);
    }
}

/// `WINDOWPLACEMENT` is in workspace coordinates: Windows offsets a rect by its own screen's bars.
fn workspace_offset(at: Bounds) -> (i32, i32) {
    // SAFETY: plain query; the RECT outlives it.
    monitor_info(unsafe { MonitorFromRect(&to_win(at), MONITOR_DEFAULTTONEAREST) })
        .map_or((0, 0), |m| {
            crate::decide::workspace_offset(from_win(m.rcMonitor), from_win(m.rcWork))
        })
}

/// A `WINDOWPLACEMENT` rect on screen.
pub fn to_screen(workspace: Bounds) -> Bounds {
    let (dx, dy) = workspace_offset(workspace);
    shift(workspace, dx, dy)
}

/// A screen rect as `WINDOWPLACEMENT` wants it.
pub fn to_workspace(screen: Bounds) -> Bounds {
    let (dx, dy) = workspace_offset(screen);
    shift(screen, -dx, -dy)
}

fn shift(b: Bounds, x: i32, y: i32) -> Bounds {
    Bounds {
        left: b.left + x,
        top: b.top + y,
        right: b.right + x,
        bottom: b.bottom + y,
    }
}

/// Invisible resize border of a standard frame: left, right and bottom; the caption has none.
fn border(hwnd: HWND) -> i32 {
    // SAFETY: plain queries.
    let (border, screen) = unsafe {
        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96,
            dpi => dpi,
        };
        (
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi)
                + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi),
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
        )
    };
    // In its own pixels so far: Windows scales it with the window.
    scaled(hwnd, screen).map_or(border, |(ours, its)| {
        let at = Bounds {
            right: its.left + border,
            ..its
        };
        let at = on_one_scale(at, its, ours);
        at.right - at.left
    })
}

fn monitor_info(monitor: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `info` outlives it.
    unsafe { GetMonitorInfoW(monitor, &mut info) }
        .as_bool()
        .then_some(info)
}

pub(crate) fn bounds(r: Rect) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn rect(b: Bounds) -> Rect {
    Rect {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}

fn from_win(r: RECT) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn to_win(b: Bounds) -> RECT {
    RECT {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}
