#![cfg_attr(not(test), windows_subsystem = "windows")]

//! wingspan: a background program with no window of its own. It runs a
//! plain message loop until its hidden `wingspan` window gets `WM_CLOSE`.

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
    use windows::core::w;
    use wingspan::switches::Switches;
    use wingspan::{desktops, log, settings, watch};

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
    // The switches M1 compares, read once; they become settings in M3. A
    // value that is not valid text is read with its bad parts replaced, so
    // it matches no known value and is logged as ignored like any other.
    let (switches, ignored) = Switches::read(|name| {
        std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
    });
    // Idle (PRD section 4, "Hidden API unreachable"): no hooks, so maximize
    // behaves as stock Windows.
    let code = match window::run(|window| match desktops::api_ok() {
        Ok(count) => match watch::install(switches, window) {
            Ok(hooks) => {
                log!("ready: {count} desktops");
                log!("switches: {}", switches.describe());
                for message in &ignored {
                    log!("{message}");
                }
                // No window event is handled before the message loop
                // runs, so every decision sees these settings.
                watch::set_settings(&settings::start_reload(window));
                Some(hooks)
            }
            Err(e) => {
                log!("idle: window events unavailable: {e}");
                None
            }
        },
        Err(e) => {
            log!("idle: virtual desktop API unavailable: {e}");
            None
        }
    }) {
        Ok(()) => 0,
        Err(e) => {
            log!("error: {e}");
            1
        }
    };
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
        WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW,
    };
    use windows::core::w;

    /// Creates the window, calls `ready` with it, then runs the message
    /// loop until the window gets `WM_CLOSE`. What `ready` returns is kept
    /// until then.
    pub fn run<T>(ready: impl FnOnce(HWND) -> T) -> Result<(), String> {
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

        let _kept = ready(window);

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
            // Shutting down: stop watching (tracked windows stay where they
            // are; quitting from the tray, rule 8, comes later), end the loop.
            WM_CLOSE => {
                wingspan::watch::shutdown();
                // SAFETY: our own window, on its own thread.
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                // SAFETY: plain call on the window's thread.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // The settings file's reload, and the late reorder.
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
