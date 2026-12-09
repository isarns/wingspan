#![cfg_attr(not(test), windows_subsystem = "windows")]

//! wingspan: a background program with no window of its own. It runs a
//! plain message loop until its hidden `wingspan` window gets `WM_CLOSE`
//! (quit: rule 8 sends every tracked window home first) or `WM_ENDSESSION`
//! (the session ends: it exits without cleaning up).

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
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::core::w;
    use wingspan::{log, watch};

    // Real pixels, before any window, monitor or hook call: without it, on
    // a display scaled to 125 % or 150 % Windows hands wingspan scaled,
    // rounded rectangles, and rule 5's "the window's rectangle is its
    // monitor's" would rest on two roundings agreeing. A failure is logged
    // once the log is open, and otherwise ignored.
    // SAFETY: plain call with a constant.
    let dpi_aware =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };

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
    if let Err(e) = dpi_aware {
        log!("dpi: not per-monitor aware: {e}; rectangles may be scaled");
    }
    // The start (rule 7), or idle until the desktop API answers (PRD
    // section 4, "Hidden API unreachable": no hooks, so maximize behaves as
    // stock Windows): see `watch::start`.
    let code = match window::run(watch::start) {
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

/// The hidden message-only window and the message loop.
#[cfg(windows)]
mod window {
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, MSG, PostQuitMessage, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_CLOSE, WM_DESTROY, WM_ENDSESSION, WM_QUERYENDSESSION, WM_TIMER, WNDCLASSW,
    };
    use windows::core::w;

    /// Creates the window, calls `ready` with it, then runs the message
    /// loop until the window is destroyed (see `proc`).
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
                WINDOW_EX_STYLE::default(),
                w!("wingspan"),
                w!("wingspan"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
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
            // Shutdown or sign-out may go ahead. (Windows sends these to
            // top-level windows only, so this message-only window gets them
            // only when someone sends them to it; otherwise Windows simply
            // ends the process at the end of the session, which cleans
            // nothing up either.)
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
