#![cfg_attr(not(test), windows_subsystem = "windows")]

//! wingspan: a hidden window and a message loop until `WM_CLOSE` (quit, rule 8) or `WM_ENDSESSION`.

/// A plain return; the process may linger 10 to 20 s after the last line (VM, Explorer starved).
#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let code = run();
    std::process::ExitCode::from(code as u8)
}

/// Everything up to the last log line; returns the exit code. Only wingspan passes arguments.
#[cfg(windows)]
fn run() -> u32 {
    use windows::Win32::UI::HiDpi::{
        AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        GetThreadDpiAwarenessContext,
    };
    use wingspan::autostart::{self, HANDOVER_ARG, LOGIN_ARG};
    use wingspan::keeper::{self, KEEPER_ARG};
    use wingspan::{
        arrival, fill, keys, log, overview, reader, taskbar, taskview, titlebar, touchpad, tray,
        update, watch,
    };

    // First: the keeper's replay runs the hooks too (P8).
    register_hooks();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|arg| arg == KEEPER_ARG) {
        return match args.get(1).and_then(|pid| pid.to_str()?.parse().ok()) {
            Some(parent) => keeper::run(parent) as u32,
            None => 2,
        };
    }
    let login = args.iter().any(|arg| arg == LOGIN_ARG);
    let handed_over = args.iter().any(|arg| arg == HANDOVER_ARG);
    let updated = update::updated_from(&args).filter(|_| handed_over);
    let failed = update::failed_from(&args).filter(|_| handed_over);

    if updated.is_some() || failed.is_some() {
        // The starter may hold the mutex until windows are home; say "runs" first or it rolls back.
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
        // One copy only (PRD section 6), checked before the log opens, sparing the first's log.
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
    // The MTA first: the tray menu would make this thread an STA, whose shell calls run messages that re-enter `spaces`.
    // SAFETY: plain call; the thread stays in the MTA for the life of the process.
    if let Err(e) = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
    }
    .ok()
    {
        log!("com: not in the MTA: {e}");
    }
    // Shut down first at a sign-out: wingspan's show-all runs before the apps' windows go.
    // SAFETY: plain call.
    if let Err(e) =
        unsafe { windows::Win32::System::Threading::SetProcessShutdownParameters(0x3FF, 0) }
    {
        log!("session: shutdown order not set: {e}");
    }
    // Before anything looks at where wingspan runs from.
    update::tidy_at_start(failed.is_some());
    // SAFETY: plain queries. Rule 5 needs real pixels: the manifest asks for per-monitor DPI.
    let aware = unsafe {
        AreDpiAwarenessContextsEqual(
            GetThreadDpiAwarenessContext(),
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        )
    };
    if !aware.as_bool() {
        log!("dpi: not per-monitor aware (no manifest?); rectangles may be scaled");
    }
    // The registry follows the settings file; a copy other than the installed one hands over, ends.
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
    // Rule 7's start or idle till the API answers (PRD section 4); the tray's thread waits for Explorer.
    let code = match window::run(|window| {
        // A crash's leftover marks go before anything can hide a taskbar.
        taskbar::start(window);
        taskbar::recover();
        autostart::set_window(window);
        arrival::set_window(window);
        titlebar::start(window);
        fill::start(window);
        keys::start(window);
        reader::start();
        overview::start(window);
        touchpad::start(window);
        // Before any cloak: folding old desktops in hides windows already.
        keeper::start(window);
        watch::start(window, login);
        taskview::start(window);
        tray::install(window);
        update::start(window);
        update::started(updated.as_deref(), failed);
        // A failed update is offered again.
        tray::refresh_picture();
    }) {
        Ok(()) => 0,
        Err(e) => {
            log!("error: {e}");
            1
        }
    };
    // Every taskbar back as it was, if quit's show-all did not already (idle, a session's end).
    taskbar::stop();
    // However the loop ended (after a quit or the session's end it was stopped already).
    taskview::stop();
    overview::stop();
    reader::stop();
    watch::stop();
    touchpad::stop();
    keys::stop();
    titlebar::stop();
    fill::stop();
    // A first-run yes: hand over only now, after rule 8, off the event engine; an update wins.
    if autostart::hands_over_at_quit() {
        if let Some(busy) = update::holds_start_at_login() {
            log!("hand-over: not done: {busy}; the installed copy starts at the next sign-in");
        } else if !autostart::hand_over(release) {
            log!("hand-over: not done; the installed copy starts at the next sign-in");
        }
    }
    // Quit for an update: wait for the new version, or put the version before back and restart it.
    update::finish_hand_over();
    log!("quit: wingspan's window is gone");
    log!("quit");
    code
}

/// Every module's `spaces` hooks (M9, M11 add theirs here); wingspan and the keeper both call it first.
#[cfg(windows)]
fn register_hooks() {
    use wingspan::layout::SpacesEvent;
    use wingspan::{spaces, titlebar};

    // The taskbar and new windows follow `spaces`, by hooks only: worker and timers start with wingspan's window, which the keeper never makes; its `after_replay` unmarks a dead wingspan's marks.
    wingspan::taskbar::wire();
    wingspan::arrival::wire();
    // M11: the title bar is hidden once a full screen settles, let go on its leave, back first in show-all.
    spaces::subscribe(|event| {
        if let SpacesEvent::FullScreenSettled { hwnd, back, .. } = event {
            // A refusal is logged (`caption skip … reason=…`); the window stays at M8's rect.
            let _ = titlebar::conceal(*hwnd, *back);
        }
    });
    spaces::before_leave(titlebar::forget);
    spaces::before_show_all(|_| titlebar::release_all());
    // Its reveal, hide, slide and bottom-pixel moves are never the user's.
    spaces::set_geometry_owner(titlebar::owns_geometry);
}

/// A test build says so first (see `update`), then the version.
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
    static INSTANCE: std::cell::RefCell<Instance> = const { std::cell::RefCell::new(Instance(None)) };
}

#[cfg(windows)]
fn hold(instance: Instance) {
    INSTANCE.set(instance);
}

/// Before a hand-over starts the next copy, and on a quit for an update once every window is home.
#[cfg(windows)]
fn release() {
    INSTANCE.with_borrow_mut(Instance::release);
}

/// After [`release`]; false if another copy took the mutex meanwhile.
#[cfg(windows)]
fn hold_again() -> bool {
    INSTANCE.with_borrow_mut(Instance::hold)
}

/// The single-instance mutex (PRD section 6), held until the process ends or a hand-over lets go.
#[cfg(windows)]
struct Instance(Option<windows::Win32::Foundation::HANDLE>);

#[cfg(windows)]
impl Instance {
    /// `None` if another wingspan has it; any failure (such as access denied) means one exists.
    fn take() -> Option<Instance> {
        use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::core::HSTRING;

        // Bound here, so nothing is freed between the call and reading its last error.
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

    /// It has no other handle, so it goes at once and a copy started now takes it without waiting.
    fn release(&mut self) {
        use windows::Win32::Foundation::CloseHandle;

        if let Some(handle) = self.0.take() {
            // SAFETY: the handle `take` opened, closed once.
            let _ = unsafe { CloseHandle(handle) };
        }
    }

    /// After [`Instance::release`]; false if another copy took it meanwhile.
    fn hold(&mut self) -> bool {
        if self.0.is_none() {
            match Instance::take() {
                Some(again) => *self = again,
                None => return false,
            }
        }
        true
    }

    /// Polls every 100 ms up to `limit`; the predecessor frees it once all is home, or by exiting.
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
    use windows::Win32::System::RemoteDesktop::{
        NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostQuitMessage, RegisterClassW, SPI_SETWORKAREA, WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE,
        WM_DPICHANGED, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUERYENDSESSION, WM_SETTINGCHANGE,
        WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP, WTS_SESSION_LOCK,
    };
    use windows::core::w;

    /// Top-level (gets `TaskbarCreated`, session messages), never shown; a tool window, no Alt+Tab.
    pub fn run(ready: impl FnOnce(HWND)) -> Result<(), String> {
        // SAFETY: the class and window name are static strings; `proc` matches WNDPROC.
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
        // SAFETY: plain call; without the news the hooks' own checks still find a lost hook.
        let _ = unsafe { WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION) };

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
        // The taskbar's reveal and re-mark timers; it sees `TaskbarCreated` and passes it on.
        if wingspan::taskbar::handle(hwnd, msg, wparam) {
            return LRESULT(0);
        }
        // A new window on a full-screen space: its normal space shown, or its own entered.
        if wingspan::arrival::handle(hwnd, msg, wparam, lparam) {
            return LRESULT(0);
        }
        // The tray's clicks, commands, new taskbar; the first-run question's answer.
        if wingspan::tray::handle(hwnd, msg, wparam, lparam)
            || wingspan::autostart::handle(hwnd, msg, wparam)
        {
            return LRESULT(0);
        }
        match msg {
            // Quit (rule 8): every window shown, then end the loop; if busy, `WM_CLOSE` comes again.
            WM_CLOSE => {
                // The overview goes before anything else.
                wingspan::overview::close_now("quit");
                // An update in the worker's hands finishes first (it posts `WM_CLOSE` again then).
                if wingspan::update::puts_off_quit() {
                    return LRESULT(0);
                }
                // Every hidden caption back on screen first; it never waits, and again is a no-op.
                wingspan::titlebar::release_all();
                if wingspan::watch::shutdown() {
                    let handing_over = wingspan::update::hands_over_at_quit();
                    // Ended before a hand-over (it must not hold the old exe); kept if windows are still listed.
                    wingspan::keeper::stop(handing_over);
                    // For an update the mutex goes first: Explorer may be slow to drop the icon.
                    if handing_over {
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
            // Shutdown or sign-out may go ahead, every window shown first (wingspan may still run on).
            WM_QUERYENDSESSION => {
                wingspan::watch::show_all("session end");
                LRESULT(1)
            }
            // Session end (rule 8): exit without clean-up; the next start cleans up (rule 7).
            WM_ENDSESSION if wparam.0 != 0 => {
                wingspan::log!("session ends: exit without cleaning up");
                // Hidden captions first: Restart Manager may close wingspan while the session goes on.
                wingspan::titlebar::release_all();
                // Except an update's swap: the old version goes back first, for the next sign-in.
                wingspan::update::session_ends();
                wingspan::watch::stop();
                // SAFETY: our own window, on its own thread.
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                wingspan::tray::remove();
                // SAFETY: plain call; no more session news for a window that goes.
                let _ = unsafe { WTSUnRegisterSessionNotification(hwnd) };
                // SAFETY: plain call on the window's thread.
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            // Settings reload; the look, the animation watchdog, `spaces`' timers (`watch::on_timer`).
            WM_TIMER if wparam.0 == wingspan::settings::RELOAD_TIMER => {
                wingspan::settings::on_timer();
                LRESULT(0)
            }
            // The update checks' timer, and the news of their thread.
            WM_TIMER if wparam.0 == wingspan::update::UPDATE_TIMER => {
                wingspan::update::on_timer();
                LRESULT(0)
            }
            // M11's settle re-check (Ruling A).
            WM_TIMER if wparam.0 == wingspan::titlebar::SETTLE_TIMER => {
                wingspan::titlebar::on_settle();
                LRESULT(0)
            }
            // M11's tick: the pointer at a hidden bar, and the slides.
            WM_TIMER if wparam.0 == wingspan::titlebar::TITLEBAR_TIMER => {
                wingspan::titlebar::on_timer();
                LRESULT(0)
            }
            // The mouse hook saw the pointer cross a zone (`zones::at`).
            wingspan::zones::WM_ZONE => {
                wingspan::titlebar::on_zone(wparam, lparam);
                LRESULT(0)
            }
            // The question about old Windows desktops was answered.
            wingspan::ask::WM_FOLD => {
                wingspan::watch::on_fold_answer(wparam.0 == 1);
                LRESULT(0)
            }
            wingspan::update::WM_UPDATE => {
                wingspan::update::on_news();
                wingspan::tray::refresh_picture();
                LRESULT(0)
            }
            // The keeper died: started again, at most once a minute.
            wingspan::keeper::WM_KEEPER_ENDED => {
                wingspan::keeper::on_ended();
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == wingspan::keeper::RESPAWN_TIMER => {
                wingspan::keeper::on_timer();
                LRESULT(0)
            }
            // A Task View being closed (`taskview`).
            WM_TIMER if wparam.0 == wingspan::taskview::TIMER => {
                wingspan::taskview::on_timer();
                LRESULT(0)
            }
            WM_TIMER => {
                wingspan::watch::on_timer(wparam.0);
                LRESULT(0)
            }
            // Screens added, removed or moved: the overview closes, hidden captions next, then `spaces` reads them again (ruling 15).
            WM_DISPLAYCHANGE => {
                wingspan::overview::close_now("display");
                wingspan::titlebar::on_display_change();
                wingspan::watch::display_changed(true);
                // SAFETY: default handling, as for every other message.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // A scaling change moves windows too, and need not come with a display change.
            WM_SETTINGCHANGE | WM_DPICHANGED => {
                let scaled = msg == WM_DPICHANGED;
                if scaled || wparam.0 as u32 == SPI_SETWORKAREA.0 {
                    wingspan::watch::display_changed(scaled);
                }
                // SAFETY: default handling, as for every other message.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // The animation thread's news (see `anim::WM_ANIM`).
            wingspan::anim::WM_ANIM => {
                wingspan::watch::on_anim(wparam.0, lparam.0);
                LRESULT(0)
            }
            // The mouse hook gave a filled window its size back as its title was dragged.
            wingspan::fill::WM_FILL_DRAG => {
                wingspan::watch::on_dragged(wparam.0, lparam.0);
                LRESULT(0)
            }
            // A chord the keyboard hook took.
            wingspan::keys::WM_KEYS => {
                use wingspan::triggers::{Chord, word};
                wingspan::keys::read_one();
                match Chord::from_wparam(wparam.0) {
                    Some(chord) if wingspan::keys::came_too_late(false) => {
                        wingspan::log!("keys: {} dropped: it waited too long", word(chord));
                    }
                    Some(chord @ (Chord::Mission | Chord::AppWindows)) => {
                        wingspan::overview::toggle(chord, "keys");
                    }
                    Some(
                        chord @ (Chord::SpaceLeft
                        | Chord::SpaceRight
                        | Chord::LeaveFullScreen
                        | Chord::KeepFullScreen),
                    ) => wingspan::watch::on_chord(chord),
                    None => {}
                }
                LRESULT(0)
            }
            // A swipe on the touchpad that Windows leaves alone.
            wingspan::touchpad::WM_SWIPE => {
                use wingspan::{overview, touchpad, triggers::Chord, watch};
                let way = touchpad::Way::from_wparam(wparam.0);
                match way.and_then(|way| touchpad::asks(way, overview::open_mode())) {
                    Some(chord) if wingspan::keys::came_too_late(false) => {
                        let word = wingspan::triggers::word(chord);
                        wingspan::log!("touchpad: {word} dropped: it waited too long");
                    }
                    Some(chord @ (Chord::SpaceLeft | Chord::SpaceRight)) => watch::on_chord(chord),
                    Some(chord) if overview::armed() => overview::toggle(chord, "touchpad"),
                    _ => {}
                }
                LRESULT(0)
            }
            // The keyboard hook asks whether this thread still handles its messages.
            wingspan::keys::WM_ASKED => {
                wingspan::keys::answered();
                LRESULT(0)
            }
            wingspan::keys::WM_ROUTED => {
                let key = wingspan::triggers::Routed::from_wparam(wparam.0);
                if !wingspan::keys::came_too_late(key.up) {
                    wingspan::overview::on_key(key);
                }
                LRESULT(0)
            }
            // Alt+Tab went to Windows' switcher: the overview closes, and the pick decides the foreground.
            wingspan::keys::WM_HANDED => {
                wingspan::overview::close_now("alt-tab");
                LRESULT(0)
            }
            // The overview thread's news: asks to apply, snapshots wanted.
            wingspan::overview::WM_OVERVIEW => {
                wingspan::overview::on_news();
                LRESULT(0)
            }
            // Unlock and resume: both hooks are set again; a lock closes the overview.
            WM_WTSSESSION_CHANGE | WM_POWERBROADCAST => {
                if msg == WM_WTSSESSION_CHANGE && wparam.0 as u32 == WTS_SESSION_LOCK {
                    wingspan::overview::close_now("lock");
                }
                wingspan::fill::on_session(msg, wparam.0);
                wingspan::keys::on_session(msg, wparam.0);
                // SAFETY: default handling, as for every other message.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            // SAFETY: default handling for every other message.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
