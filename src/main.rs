#![cfg_attr(not(test), windows_subsystem = "windows")]

//! wingspan: a background program whose only window is hidden. Its tray
//! icon is all the user sees of it. It runs a plain message loop until its
//! hidden `wingspan` window gets `WM_CLOSE` (quit, also the tray's `Quit`:
//! rule 8 sends every tracked window home first) or `WM_ENDSESSION` (the
//! session ends: it exits without cleaning up).

/// A plain return. Nothing of wingspan's own waits after its last log line
/// (no thread is joined, nothing dropped then waits), but the process is
/// not always gone soon after it: in the test VM it has stayed alive
/// 10–20 s after that line while Explorer was starved for CPU (M4 Task 2).
#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let code = run();
    std::process::ExitCode::from(code as u8)
}

/// Everything up to the last log line; returns the exit code.
///
/// Arguments (only wingspan itself passes them): `--login`, from the `Run`
/// value (wingspan starts because the user signed in), and `--handover`,
/// from a copy that handed over to the installed one (see `autostart`),
/// or, followed by `--updated <stem>`, from the copy that installed this
/// version, or, followed by `--update-failed <version> <how>`, from the
/// copy that started the new version that did not get ready and put this
/// one back (see `update`).
#[cfg(windows)]
fn run() -> u32 {
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext,
    };
    use wingspan::autostart::{self, HANDOVER_ARG, LOGIN_ARG};
    use wingspan::{log, tray, update, watch};

    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let login = args.iter().any(|arg| arg == LOGIN_ARG);
    let handed_over = args.iter().any(|arg| arg == HANDOVER_ARG);
    let updated = update::updated_from(&args).filter(|_| handed_over);
    let failed = update::failed_from(&args).filter(|_| handed_over);

    if updated.is_some() || failed.is_some() {
        // The new version an update started, or the version before started
        // again because the new one was not ready: the copy that started it
        // may still hold the mutex (until every window is home), so it
        // waits for it. The new version says it runs first: the copy that
        // started it rolls the update back if it says nothing in time.
        log::init_appending();
        announce();
        if let Some(stem) = &updated {
            update::say_runs(stem);
        }
        let Some(instance) = Instance::take_within(update::MUTEX_WITHIN) else {
            log!(
                "hand-over: the copy that started this one still holds the single-instance mutex after {} s; this copy exits",
                update::MUTEX_WITHIN.as_secs()
            );
            log!("quit");
            return 0;
        };
        hold(instance);
        log!("hand-over: this copy has the single-instance mutex");
    } else {
        // One copy only (PRD section 6), checked before the log is opened,
        // so a second copy leaves the first one's log alone. A copy that
        // hands over lets go of the mutex before it starts the next one,
        // which therefore does not wait.
        let Some(instance) = Instance::take() else {
            if handed_over {
                log::init_appending();
                log!("hand-over: another wingspan runs; this copy exits");
            }
            return 0;
        };
        hold(instance);
        if handed_over {
            log::init_appending();
        } else {
            log::init();
        }
        announce();
    }
    if login {
        log!("at sign-in: the windows open now may still be opening");
    }
    // What an update left next to the exe (see `update::tidy_at_start`),
    // before anything looks at where wingspan runs from.
    update::tidy_at_start(failed.is_some());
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
    // Start at login: the registry follows the settings file; a copy that
    // is not the installed one hands over to it and ends here.
    if autostart::at_start(handed_over) {
        if autostart::hand_over(release) {
            log!("quit");
            return 0;
        }
        // It could not: this copy carries on, as the only one again.
        if !hold_again() {
            log!("hand-over: another wingspan started meanwhile; this copy exits");
            log!("quit");
            return 0;
        }
        log!("hand-over: not done; this copy carries on");
    }
    // The start (rule 7), or idle until the desktop API answers (PRD
    // section 4, "Hidden API unreachable": no hooks, so maximize behaves as
    // stock Windows): see `watch::start`. Then the tray icon, then the
    // update checks (the first one a while later). Then the start is done:
    // the new version an update started says it is ready (see
    // `update::started`).
    let code = match window::run(|window| {
        autostart::set_window(window);
        watch::start(window, login);
        tray::install(window);
        update::start(window);
        update::started(updated.as_deref(), failed);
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
    // A yes to the first-run question quit to hand over: rule 8 is done,
    // so the installed copy is started only now, from here, not from the
    // event engine. Not if wingspan quit for an update as well (the quit
    // waited for its swap): the version it started takes over.
    if autostart::hands_over_at_quit() {
        if let Some(busy) = update::holds_start_at_login() {
            log!("hand-over: not done: {busy}; the installed copy starts at the next sign-in");
        } else if !autostart::hand_over(release) {
            log!("hand-over: not done; the installed copy starts at the next sign-in");
        }
    }
    // Quit for the new version an update started: wait for it to be ready,
    // or put the version before back and start it again.
    update::finish_hand_over();
    log!("quit: wingspan's window is gone");
    log!("quit");
    code
}

/// The first log lines: a test build says it is one (see `update`), then
/// the version that started.
#[cfg(windows)]
fn announce() {
    use wingspan::{log, update};

    if update::TEST_BUILD {
        log!("{}", update::TEST_BUILD_LINE);
    }
    log!("wingspan {} started", update::VERSION);
}

#[cfg(windows)]
thread_local! {
    /// The single-instance mutex this copy holds (see [`Instance`]).
    static INSTANCE: std::cell::RefCell<Instance> = const { std::cell::RefCell::new(Instance(None)) };
}

/// From now on this copy holds `instance`.
#[cfg(windows)]
fn hold(instance: Instance) {
    INSTANCE.set(instance);
}

/// Lets go of the single-instance mutex (see [`Instance::release`]): a
/// hand-over does, just before it starts the next copy, and so does a
/// quit for the new version an update started, once every window is home.
#[cfg(windows)]
fn release() {
    INSTANCE.with_borrow_mut(Instance::release);
}

/// Holds the single-instance mutex again after [`release`]; false if
/// another copy took it meanwhile.
#[cfg(windows)]
fn hold_again() -> bool {
    INSTANCE.with_borrow_mut(Instance::hold)
}

/// The single-instance mutex (PRD section 6: one copy only). It is held
/// until the process ends, or until a hand-over lets go of it (see
/// [`Instance::release`]).
#[cfg(windows)]
struct Instance(Option<windows::Win32::Foundation::HANDLE>);

#[cfg(windows)]
impl Instance {
    /// Takes the mutex: `None` if another wingspan has it. Any failure,
    /// typically access denied to a copy running as administrator, also
    /// means another copy exists.
    fn take() -> Option<Instance> {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::HSTRING;

        // Bound here, so that nothing is freed between the call and the
        // read of its last error.
        let name = HSTRING::from(wingspan::update::INSTANCE_MUTEX);
        // SAFETY: plain call; the name outlives it.
        let mutex = unsafe { CreateMutexW(None, false, &name) };
        // SAFETY: reads this thread's last error, set by the call above.
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        match mutex {
            Ok(handle) if !exists => Some(Instance(Some(handle))),
            Ok(handle) => {
                // SAFETY: the handle just opened, used no more.
                let _ = unsafe { CloseHandle(handle) };
                None
            }
            Err(_) => None,
        }
    }

    /// Lets go of the mutex. It has no other handle, so it is gone at
    /// once, and a copy started now takes it without waiting for this one
    /// to end.
    fn release(&mut self) {
        use windows::Win32::Foundation::CloseHandle;

        if let Some(handle) = self.0.take() {
            // SAFETY: the handle `take` opened, closed once.
            let _ = unsafe { CloseHandle(handle) };
        }
    }

    /// Holds the mutex again after [`Instance::release`]; false if
    /// another copy took it meanwhile.
    fn hold(&mut self) -> bool {
        if self.0.is_none() {
            match Instance::take() {
                Some(again) => *self = again,
                None => return false,
            }
        }
        true
    }

    /// Takes the mutex as soon as no other wingspan has it, looking again
    /// every 100 ms, for `limit` at most: for the new version an update
    /// started, whose predecessor lets go of it once every window is home
    /// (or ends, which lets go of it too).
    fn take_within(limit: std::time::Duration) -> Option<Instance> {
        let give_up = std::time::Instant::now() + limit;
        loop {
            if let Some(instance) = Instance::take() {
                return Some(instance);
            }
            if std::time::Instant::now() >= give_up {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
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
        // The tray icon's clicks, the menu's commands, a new taskbar, the
        // icon's retry timer; the first-run question's answer.
        if wingspan::tray::handle(hwnd, msg, wparam, lparam)
            || wingspan::autostart::handle(hwnd, msg, wparam)
        {
            return LRESULT(0);
        }
        match msg {
            // Quit (rule 8): every tracked window home first, then end the
            // loop. If a window is being handled right now, the quit runs
            // right after it and posts `WM_CLOSE` again.
            WM_CLOSE => {
                // An update in the worker's hands is finished first (it
                // posts `WM_CLOSE` again then).
                if wingspan::update::puts_off_quit() {
                    return LRESULT(0);
                }
                if wingspan::watch::shutdown() {
                    // Quitting for the new version an update started: the
                    // mutex goes first, before the window and the icon go
                    // (Explorer may be slow to take the icon away), and
                    // before the process ends (which can take a while).
                    if wingspan::update::hands_over_at_quit() {
                        wingspan::log!(
                            "update: hand-over: letting go of the single-instance mutex"
                        );
                        super::release();
                    }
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
                // Except an update's swap: the version before goes back in
                // its place first, for the next sign-in.
                wingspan::update::session_ends();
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
            // The settings file's reload; the late reorder, the look at the
            // desktop API and the animation's watchdog (see
            // `watch::on_timer`).
            WM_TIMER if wparam.0 == wingspan::settings::RELOAD_TIMER => {
                wingspan::settings::on_timer();
                LRESULT(0)
            }
            // The update checks' timer, and the news of their thread.
            WM_TIMER if wparam.0 == wingspan::update::UPDATE_TIMER => {
                wingspan::update::on_timer();
                LRESULT(0)
            }
            wingspan::update::WM_UPDATE => {
                wingspan::update::on_news();
                LRESULT(0)
            }
            WM_TIMER => {
                wingspan::watch::on_timer(wparam.0);
                LRESULT(0)
            }
            // The animation thread's news (see `anim::WM_ANIM`).
            wingspan::anim::WM_ANIM => {
                wingspan::watch::on_anim(wparam.0, lparam.0);
                LRESULT(0)
            }
            // SAFETY: default handling for every other message.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
