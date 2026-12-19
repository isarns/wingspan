//! Fill: which maximize a Fill gesture asked for (a mouse hook), and filling a maximized window.

use std::cell::Cell;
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
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GetAncestor, GetForegroundWindow,
    GetGUIThreadInfo, GetMessageW, GetSystemMetrics, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, HC_ACTION, HHOOK, HTCAPTION, IsZoomed, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SM_CXDOUBLECLK, SM_CXPADDEDBORDER,
    SM_CXSIZEFRAME, SM_CYDOUBLECLK, SMTO_ABORTIFHUNG, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOZORDER, SendMessageTimeoutW, SetWindowPlacement, SetWindowPos,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WINDOWPLACEMENT, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_NCHITTEST, WM_QUIT, WPF_ASYNCWINDOWPLACEMENT, WindowFromPoint,
};

use crate::anim;
use crate::decide::{
    Bounds, Click, Gesture, fill_rect, frame_to_window, is_double_click, standard_frame,
    window_for, within_a_pixel,
};
use crate::log;
use crate::motion::Rect;

/// The last Fill gesture: what, on which root window, when the hook saw it.
static LAST: Mutex<Option<(Gesture, isize, Instant)>> = Mutex::new(None);

/// The hook thread's id (for `WM_QUIT`) and handle, while it runs.
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

/// How long the hook waits for a window to hit-test the second press of a double-click.
const HIT_TEST_MS: u32 = 50;

thread_local! {
    /// On the hook thread: the press a next one may make a double-click with.
    static PRESSED: Cell<Option<Click>> = const { Cell::new(None) };
}

/// Without the hook every maximize is full screen (today's behaviour); a failure is logged once.
pub fn start() {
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
    let Some((id, handle)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    // SAFETY: posting to the hook thread, which has a message queue.
    if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
        let _ = handle.join();
    }
}

/// See [`crate::decide::trigger_for`].
pub fn last_gesture() -> Option<(Gesture, isize, Instant)> {
    *LAST.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sends its thread id once the hook is set (or why not), then pumps until `WM_QUIT`.
fn run(sent: Sender<Result<u32, String>>) {
    let mut msg = MSG::default();
    // SAFETY: plain calls; `msg` outlives them. The peek gives the thread its queue for `stop`.
    let hook = unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        GetModuleHandleW(None).and_then(|module| {
            SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), HINSTANCE::from(module), 0)
        })
    };
    let hook = match hook {
        Ok(hook) => hook,
        Err(e) => {
            let _ = sent.send(Err(format!("SetWindowsHookExW: {e}")));
            return;
        }
    };
    // SAFETY: plain query.
    let _ = sent.send(Ok(unsafe { GetCurrentThreadId() }));
    // The hook is called from inside GetMessageW; nothing else is posted here but `WM_QUIT`.
    // SAFETY: `msg` outlives each call.
    let ended = loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => break None,
            -1 => break Some(windows::core::Error::from_win32()),
            _ => {}
        }
    };
    // SAFETY: the hook this thread set.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    if let Some(e) = ended {
        log!("fill: hook stopped: {e}; every maximize is full screen");
    }
}

/// Returns at once except on a double-click's second press, which waits for a hit-test.
unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
    let window = unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) };
    if window.is_invalid() || ours(window) {
        PRESSED.set(None);
        return;
    }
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
    if on_caption(window, at) {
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
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((gesture, window.0 as isize, Instant::now()));
}

fn ours(window: HWND) -> bool {
    let mut pid = 0;
    // SAFETY: plain queries; `pid` outlives them.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// Asks, never waits, for it normal in its work area or `remembered`: (target, to remember).
pub fn apply(
    hwnd: HWND,
    before: Option<Rect>,
    remembered: Option<Rect>,
) -> Result<(Rect, Option<Rect>), String> {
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
    let (target, remember) = fill_rect(snapped, work, remembered.map(bounds));

    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .map_err(|e| format!("GetWindowPlacement: {e}"))?;
    let (dx, dy) = workspace_offset();
    let normal = shift(from_win(placement.rcNormalPosition), dx, dy);
    let window = window_for(target, before.map(|frame| (normal, frame)), border(hwnd));
    placement.rcNormalPosition = to_win(shift(window, -dx, -dy));
    // Not activated: an opening window may fill in the background.
    placement.showCmd = SW_SHOWNOACTIVATE.0 as u32;
    // Posted to the window's thread: a busy or hung app never holds up wingspan.
    placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: plain call; `placement` outlives it.
    unsafe { SetWindowPlacement(hwnd, &placement) }
        .map_err(|e| format!("SetWindowPlacement: {e}"))?;
    Ok((rect(target), remember.map(rect)))
}

/// Its normal place's frame (`rcNormalPosition`), standard borders assumed: the app's own size.
pub fn normal_frame(hwnd: HWND) -> Option<Rect> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }.ok()?;
    let (dx, dy) = workspace_offset();
    let window = shift(from_win(placement.rcNormalPosition), dx, dy);
    Some(rect(standard_frame(window, border(hwnd))))
}

/// The Fill seen done: borders guessed wrong leave the frame off; one posted move fixes it.
pub fn correct(hwnd: HWND, target: Rect) {
    let target = bounds(target);
    let Some(frame) = anim::frame_bounds(hwnd).map(bounds) else {
        return;
    };
    if frame == target {
        return;
    }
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

fn bounds(r: Rect) -> Bounds {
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
