#![cfg_attr(not(test), windows_subsystem = "windows")]

//! wingspan: a background program whose only window is hidden. Its tray
//! icon is all the user sees of it. It runs a plain message loop until its
//! hidden `wingspan` window gets `WM_CLOSE` (quit, also the tray's `Quit`:
//! rule 8 sends every tracked window home first) or `WM_ENDSESSION` (the
//! session ends: it exits without cleaning up).

/// A plain return is enough: measured in the test VM, the process is gone
/// well within a second of its last log line (`ExitProcess` and
/// `TerminateProcess` were not needed).
#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let code = run();
    std::process::ExitCode::from(code as u8)
}

/// Everything up to the last log line; returns the exit code.
#[cfg(windows)]
fn run() -> u32 {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext,
    };
    use windows::core::w;
    use wingspan::{log, tray, watch};

    // One copy only (PRD section 6). The handle stays open until the process
    // ends. Any failure, typically access denied to a copy running as
    // administrator, also means another copy exists. Checked before the log
    // is opened, so a second copy leaves the first one's log alone.
    // SAFETY: plain call with a static name.
    let mutex = unsafe { CreateMutexW(None, false, w!(r"Local\wingspan-single-instance")) };
    // SAFETY: reads this thread's last error, set by the call above.
    if mutex.is_err() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return 0;
    }

    log::init();
    log!("wingspan {} started", env!("CARGO_PKG_VERSION"));
    // Real pixels: the exe's manifest makes wingspan per-monitor DPI aware
    // before its first instruction. Without it (an exe built with no
    // resources), on a display scaled to 125 % or 150 % Windows would hand
    // wingspan scaled, rounded rectangles, and rule 5's "the window's
    // rectangle is its monitor's" would rest on two roundings agreeing.
    // SAFETY: plain queries.
    let aware = unsafe {
        AreDpiAwarenessContextsEqual(
            GetThreadDpiAwarenessContext(),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
    };
    if !aware.as_bool() {
        log!("dpi: not per-monitor aware (no manifest?); rectangles may be scaled");
    }
    // The start (rule 7), or idle until the desktop API answers (PRD
    // section 4, "Hidden API unreachable": no hooks, so maximize behaves as
    // stock Windows): see `watch::start`. Then the tray icon.
    let code = match window::run(|window| {
        watch::start(window);
        if let Err(e) = tray::install(window) {
            log!("tray: not installed: {e}; trying again when the taskbar comes back");
        }
    }) {
        Ok(()) => 0,
        Err(e) => {
            log!("error: {e}");
            1
        }
    };
    // However the loop ended: nothing is watched any more (after a quit or
    // the end of the session, it was stopped already).
    watch::stop();
    log!("quit");
    code
}

#[cfg(not(windows))]
fn main() {
    eprintln!("wingspan runs on Windows 11 only");
    std::process::exit(1);
}

/// The hidden window and the message loop.
#[cfg(windows)]
mod window {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostQuitMessage, RegisterClassW, WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_QUERYENDSESSION,
        WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;

    /// Creates the window, calls `ready` with it, then runs the message
    /// loop until the window is destroyed (see `proc`).
    ///
    /// The window is top-level (so Windows sends it `TaskbarCreated` and the
    /// end-of-session messages) but never shown, and a tool window: no
    /// taskbar button, not in Alt+Tab. Its class and title are `wingspan`.
    /// wingspan never handles it as a user's window: its window events are
    /// not hooked (they come from this process), and a hidden window does
    /// not count (see `watch`).
    pub fn run(ready: impl FnOnce(HWND)) -> Result<(), String> {
        // SAFETY: the class and window name are static strings; `proc`
        // matches WNDPROC.
        let window = unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: w!("wingspan"),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(format!(
                    "register window class: {}",
                    windows::core::Error::from_win32()
                ));
            }
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("wingspan"),
                w!("wingspan"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                HWND::default(),
                None,
                instance,
                None,
            )
            .map_err(|e| format!("create window: {e}"))?
        };

        ready(window);

        let mut msg = MSG::default();
        loop {
            // SAFETY: `msg` outlives the call.
            match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
                0 => return Ok(()),
                -1 => {
                    return Err(format!(
                        "message loop: {}",
                        windows::core::Error::from_win32()
                    ));
                }
                // SAFETY: dispatches the message GetMessageW just filled in.
                _ => unsafe {
                    DispatchMessageW(&msg);
                },
            }
        }
    }

    extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // The tray icon's clicks, the menu's commands, a new taskbar.
        if wingspan::tray::handle(hwnd, msg, wparam, lparam) {
            return LRESULT(0);
        }
        match msg {
            // Quit (rule 8): every tracked window home first, then end the
            // loop. If a window is being handled right now, the quit runs
            // right after it and posts `WM_CLOSE` again.
            WM_CLOSE => {
                if wingspan::watch::shutdown() {
                    // SAFETY: our own window, on its own thread.
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            // Shutdown or sign-out may go ahead.
            WM_QUERYENDSESSION => LRESULT(1),
            // The session ends (rule 8): exit without cleaning up; the next
            // start removes what is left (rule 7).
            WM_ENDSESSION if wparam.0 != 0 => {
                wingspan::log!("session ends: exit without cleaning up");
                wingspan::watch::stop();
                // SAFETY: our own window, on its own thread.
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                wingspan::tray::remove();
                // SAFETY: plain call on the window's thread.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // The settings file's reload; the late reorder and the look at
            // the desktop API (see `watch::on_timer`).
            WM_TIMER if wparam.0 == wingspan::settings::RELOAD_TIMER => {
                wingspan::settings::on_timer();
                LRESULT(0)
            }
            WM_TIMER => {
                wingspan::watch::on_timer(wparam.0);
                LRESULT(0)
            }
            // SAFETY: default handling for every other message.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
