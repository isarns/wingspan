//! Fill: which maximize a Fill gesture asked for (a mouse hook), and filling a maximized window.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId, SetThreadPriority,
    THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GetAncestor, GetCursorPos,
    GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetSystemMetrics, GetWindowPlacement,
    GetWindowRect, GetWindowThreadProcessId, HC_ACTION, HHOOK, HTCAPTION, IsZoomed, MSG,
    MSLLHOOKSTRUCT, PBT_APMRESUMEAUTOMATIC, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    SM_CXDOUBLECLK, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SM_CYDOUBLECLK, SMTO_ABORTIFHUNG,
    SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageTimeoutW,
    SetTimer, SetWindowPlacement, SetWindowPos, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_MOUSE_LL, WINDOWPLACEMENT, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_NCHITTEST,
    WM_POWERBROADCAST, WM_QUIT, WM_TIMER, WM_WTSSESSION_CHANGE, WPF_ASYNCWINDOWPLACEMENT,
    WTS_SESSION_UNLOCK, WindowFromPoint,
};

use crate::decide::{
    Back, Bounds, Click, Gesture, Plan, back_to, fill_plan, frame_to_window, gesture_on, hook_lost,
    is_double_click, note_gesture, rearm, standard_frame, window_for, within_a_pixel,
};
use crate::log;
use crate::motion::Rect;

/// Fill gestures, the latest per root window, with when the hook saw each ([`note_gesture`]).
static GESTURES: Mutex<Vec<(isize, Gesture, Instant)>> = Mutex::new(Vec::new());

/// The last left-button press: on which root window, when the hook saw it.
static PRESS: Mutex<Option<(isize, Instant)>> = Mutex::new(None);

/// The hook thread's id (for `WM_QUIT`) and handle, while it runs.
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

/// How long the hook waits for each window it asks to hit-test a double-click's second press.
const HIT_TEST_MS: u32 = 50;

/// How often the hook thread checks that Windows has not removed its hook.
const CHECK_MS: u32 = 3000;

/// Posted to the hook thread: set the hook again; `wParam` says why ([`AGAIN`]).
const WM_SET_AGAIN: u32 = WM_APP + 7;

/// Why the hook is set again, as `WM_SET_AGAIN`'s `wParam` gives it.
const AGAIN: [&str; 3] = [
    "lost; set again",
    "set again after unlock",
    "set again after resume",
];

thread_local! {
    /// On the hook thread: the press a next one may make a double-click with.
    static PRESSED: Cell<Option<Click>> = const { Cell::new(None) };
    /// On the hook thread: the hook was called since the last check.
    static SAW: Cell<bool> = const { Cell::new(false) };
}

/// Without the hook every maximize is full screen (today's behaviour); a failure is logged once.
pub fn start(window: HWND) {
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
                // SAFETY: plain call; without the news the check still finds a lost hook.
                let _ = unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) };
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
    let Some((id, handle)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    // SAFETY: posting to the hook thread, which has a message queue.
    if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
        let _ = handle.join();
    }
}

/// See [`crate::decide::trigger_for`].
pub fn gesture(window: isize) -> Option<(Gesture, Instant)> {
    gesture_on(
        &GESTURES.lock().unwrap_or_else(PoisonError::into_inner),
        window,
    )
}

/// See [`crate::decide::just_filled`].
pub fn last_press(window: isize) -> Option<Instant> {
    PRESS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .filter(|&(on, _)| on == window)
        .map(|(_, at)| at)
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

/// Before wingspan's window goes: no more session news for it.
pub fn closing(window: HWND) {
    // SAFETY: plain call; it fails harmlessly if the window never asked.
    let _ = unsafe { WTSUnRegisterSessionNotification(window) };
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
        // As Windows removes a hook that took too long: without a word.
        // SAFETY: the hook this thread set.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    // SAFETY: plain call; a thread timer: its `WM_TIMER` comes to this loop.
    let _ = unsafe { SetTimer(None, 0, CHECK_MS, None) };
    // SAFETY: plain query.
    let _ = sent.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut was = cursor_at();
    let mut armed = true;
    // The hook is called from inside GetMessageW.
    // SAFETY: `msg` outlives each call.
    let ended = loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => break None,
            -1 => break Some(windows::core::Error::from_win32()),
            _ => {}
        }
        match msg.message {
            WM_TIMER => {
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
                hook = set_again(hook, why, &mut tries).0;
            }
            _ => {}
        }
    };
    // SAFETY: the hook this thread set.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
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

/// Returns at once except on a double-click's second press, which waits for at most two hit-tests.
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    SAW.set(true);
    if code == HC_ACTION as i32 {
        // SAFETY: with HC_ACTION, `lparam` points at this event's MSLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        match wparam.0 as u32 {
            WM_LBUTTONDOWN => pressed(event),
            WM_LBUTTONUP => released(event.pt),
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
    if window.is_invalid() || ours(window) {
        PRESSED.set(None);
        return;
    }
    *PRESS.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((window.0 as isize, Instant::now()));
    let click = Click {
        at_ms: event.time,
        x: at.x,
        y: at.y,
        window: window.0 as isize,
    };
    let Some(first) = PRESSED.replace(Some(click)) else {
        return;
    };
    // SAFETY: plain queries.
    let (limit, width, height) = unsafe {
        (
            GetDoubleClickTime(),
            GetSystemMetrics(SM_CXDOUBLECLK),
            GetSystemMetrics(SM_CYDOUBLECLK),
        )
    };
    if !is_double_click(first, click, limit, width, height) {
        return;
    }
    // A third press starts a new pair, as in Windows.
    PRESSED.set(None);
    // There a double-click restores: no Fill to note, no window to wait on.
    // SAFETY: plain query.
    if unsafe { IsZoomed(window) }.as_bool() || crate::watch::fullscreen(window) {
        return;
    }
    // The window under the pointer first: Explorer's title bar is a child; only it says caption.
    if on_caption(under, at) || (under != window && on_caption(window, at)) {
        note(Gesture::TitleDoubleClick, window);
    }
}

fn on_caption(window: HWND, at: POINT) -> bool {
    // MAKELPARAM(x, y): screen x in the low word, y in the high word.
    let point = ((u32::from(at.y as u16) << 16) | u32::from(at.x as u16)) as isize;
    let mut hit = 0usize;
    // SAFETY: plain call; `hit` outlives it.
    let answered = unsafe {
        SendMessageTimeoutW(
            window,
            WM_NCHITTEST,
            WPARAM(0),
            LPARAM(point),
            SMTO_ABORTIFHUNG,
            HIT_TEST_MS,
            Some(&mut hit),
        )
    };
    answered.0 != 0 && hit == HTCAPTION as usize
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
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `gui` outlives them.
    let moving = unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        thread != 0 && GetGUIThreadInfo(thread, &mut gui).is_ok()
    } && gui.flags.0 & GUI_INMOVESIZE.0 != 0;
    if !moving {
        return;
    }
    // SAFETY: plain query.
    let window = unsafe { GetAncestor(gui.hwndMoveSize, GA_ROOT) };
    if !window.is_invalid() && !ours(window) {
        note(Gesture::DragToTop, window);
    }
}

fn note(gesture: Gesture, window: HWND) {
    let mut gestures = GESTURES.lock().unwrap_or_else(PoisonError::into_inner);
    note_gesture(&mut gestures, window.0 as isize, gesture, Instant::now());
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

/// Asks, never waits: normal in its work area, or back as `remembered` says ([`fill_plan`]).
pub fn apply(
    hwnd: HWND,
    before: Option<Rect>,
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
    let before = before.map(bounds);
    let snapped = before.map(|frame| {
        if within_a_pixel(frame, work) {
            work
        } else {
            frame
        }
    });

    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .map_err(|e| format!("GetWindowPlacement: {e}"))?;
    let (dx, dy) = workspace_offset();
    let held = from_win(placement.rcNormalPosition);
    let normal = shift(held, dx, dy);
    let border = border(hwnd);
    let fresh = back_to(
        before,
        held,
        standard_frame(normal, border),
        work,
        by_placement,
    );
    let framed = |frame| {
        shift(
            window_for(frame, before.map(|b| (normal, b)), border),
            -dx,
            -dy,
        )
    };
    let plan = fill_plan(filled, snapped, work, fresh, remembered);
    let (window, settle, remember) = match plan {
        // Its own place again, exactly: nothing to correct.
        Plan::Back(Back::Placement(place)) => (place, None, None),
        Plan::Back(Back::Frame(frame)) => (framed(frame), Some(frame), None),
        Plan::Fill(to, remember) => (framed(to), Some(to), remember),
    };
    placement.rcNormalPosition = to_win(window);
    // Not activated: an opening window may fill in the background.
    placement.showCmd = SW_SHOWNOACTIVATE.0 as u32;
    // Posted to the window's thread: a busy or hung app never holds up wingspan.
    placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: plain call; `placement` outlives it.
    unsafe { SetWindowPlacement(hwnd, &placement) }
        .map_err(|e| format!("SetWindowPlacement: {e}"))?;
    Ok(Applied {
        to: rect(settle.unwrap_or_else(|| shift(window, dx, dy))),
        settle: settle.map(rect),
        remember,
        filled: matches!(plan, Plan::Fill(..)),
    })
}

/// The Fill seen done at `frame`: borders guessed wrong leave it off; one posted move fixes it.
pub fn correct(hwnd: HWND, target: Rect, frame: Rect) {
    let (target, frame) = (bounds(target), bounds(frame));
    let mut window = RECT::default();
    // SAFETY: plain queries; `window` outlives them. An app that maximized again keeps that.
    let movable = unsafe { !IsZoomed(hwnd).as_bool() && GetWindowRect(hwnd, &mut window).is_ok() };
    if !movable {
        return;
    }
    let to = frame_to_window(target, from_win(window), frame);
    // SAFETY: plain call; a failure leaves the window filled within its borders' error.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            HWND::default(),
            to.left,
            to.top,
            to.right - to.left,
            to.bottom - to.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
}

/// `WINDOWPLACEMENT` is in workspace coordinates: screen ones less the primary monitor's taskbar.
fn workspace_offset() -> (i32, i32) {
    // SAFETY: plain query.
    monitor_info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }).map_or(
        (0, 0),
        |m| {
            (
                m.rcWork.left - m.rcMonitor.left,
                m.rcWork.top - m.rcMonitor.top,
            )
        },
    )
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
    unsafe {
        let dpi = match GetDpiForWindow(hwnd) {
            0 => 96,
            dpi => dpi,
        };
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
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
