//! End-to-end driver: starts the real `wingspan.exe` in a Windows desktop
//! session, opens and drives its own test windows the way a user would, and
//! checks the outcome through the virtual-desktop API.
//!
//! ```text
//! e2e.exe --app C:\ws\wingspan.exe [--only <substring>] [--list]
//! ```
//!
//! Prints `PASS <name>` or `FAIL <name>: <reason>` per scenario (indented
//! notes may come before it), then `e2e: <passed> passed, <failed> failed`.
//! The exit code is the number of failures. Without `--app`, as under a
//! plain `cargo test`, it runs nothing and exits 0.
//!
//! Writing a scenario: a `fn(&Ctx) -> Result<(), String>` added to
//! [`driver::SCENARIOS`]. `reset()` runs before and after each one. Helpers
//! panic when the driver itself cannot do its job (the scenario then fails
//! with that message); scenarios check outcomes with `ensure!`. Wait for
//! outcomes with `wait_until`, never with a fixed sleep.

/// Fails the scenario with a formatted reason unless `cond` holds.
#[cfg(windows)]
macro_rules! ensure {
    ($cond:expr, $($reason:tt)+) => {
        if !$cond {
            return Err(format!($($reason)+));
        }
    };
}

#[cfg(windows)]
fn main() {
    std::process::exit(driver::main());
}

#[cfg(not(windows))]
fn main() {
    println!("e2e: Windows only; nothing to run here");
}

#[cfg(windows)]
mod driver {
    use std::fs;
    use std::os::windows::io::AsRawHandle;
    use std::panic::{self, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, Once, PoisonError, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_TIMEOUT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, ClientToScreen, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
        MOUSEINPUT, SendInput,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowExW, GA_ROOT, GetAncestor,
        GetClassNameW, GetClientRect, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
        HWND_MESSAGE, HWND_TOP, IDC_ARROW, IsIconic, IsWindowVisible, IsZoomed, LoadCursorW, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE,
        SW_HIDE, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SendMessageW, SetCursorPos,
        SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY,
        WM_SYSCOMMAND, WNDCLASSW, WS_OVERLAPPEDWINDOW, WindowFromPoint,
    };
    use windows::core::{GUID, HSTRING, PCWSTR, w};
    use wingspan::decide::{is_own_desktop_name, own_desktop_name};

    /// How long a freshly started wingspan may take to log `ready:`. The x64
    /// exe runs emulated on the ARM64 VM; a new exe's first start is slow.
    const READY_TIMEOUT: Duration = Duration::from_secs(10);
    /// How long anything else may take before the driver gives up on it.
    const TIMEOUT: Duration = Duration::from_secs(5);

    pub struct Ctx {
        /// The wingspan.exe under test.
        pub app: PathBuf,
    }

    type Scenario = fn(&Ctx) -> Result<(), String>;

    pub const SCENARIOS: &[(&str, Scenario)] = &[
        ("starts_and_quits", starts_and_quits),
        ("second_copy_exits", second_copy_exits),
        ("marker_round_trip", marker_round_trip),
        ("driver_controls_windows", driver_controls_windows),
    ];

    // ---------------------------------------------------------------- runner

    pub fn main() -> i32 {
        let mut app = None;
        let mut only = None;
        let mut list = false;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--app" => app = args.next().map(PathBuf::from),
                "--only" => only = args.next(),
                "--list" => list = true,
                // `cargo test` passes its own arguments (filters, flags).
                _ => {}
            }
        }
        if list {
            for (name, _) in SCENARIOS {
                println!("{name}");
            }
            return 0;
        }
        let Some(app) = app else {
            println!("e2e: no --app given; nothing to run");
            println!("usage: e2e --app <path-to-wingspan.exe> [--only <substring>] [--list]");
            return 0;
        };
        let ctx = Ctx { app };
        record_panics();

        let (mut passed, mut failed) = (0, 0);
        let chosen: Vec<_> = SCENARIOS
            .iter()
            .filter(|(name, _)| only.as_deref().is_none_or(|o| name.contains(o)))
            .collect();
        if chosen.is_empty() {
            println!("e2e: no scenario name contains {only:?}");
            return 1;
        }
        for (name, scenario) in chosen {
            let outcome = guarded(|| {
                reset();
                scenario(&ctx)
            });
            let cleanup = guarded(|| {
                reset();
                Ok(())
            });
            match (outcome, cleanup) {
                (Ok(()), Ok(())) => {
                    passed += 1;
                    println!("PASS {name}");
                }
                (Err(reason), Ok(())) => {
                    failed += 1;
                    println!("FAIL {name}: {reason}");
                }
                (Err(reason), Err(cleanup)) => {
                    failed += 1;
                    println!("FAIL {name}: {reason}; cleanup: {cleanup}");
                }
                (Ok(()), Err(reason)) => {
                    failed += 1;
                    println!("FAIL {name}: cleanup: {reason}");
                }
            }
        }
        println!("e2e: {passed} passed, {failed} failed");
        failed
    }

    static PANIC: Mutex<Option<String>> = Mutex::new(None);

    /// Keeps the last panic's message and place instead of printing it.
    fn record_panics() {
        panic::set_hook(Box::new(|info| {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("(no message)");
            let at = info
                .location()
                .map(|l| format!(" (at {}:{})", l.file(), l.line()))
                .unwrap_or_default();
            *PANIC.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!("{message}{at}"));
        }));
    }

    /// Runs `f`, turning a panic into an error.
    fn guarded(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            let message = PANIC.lock().unwrap_or_else(PoisonError::into_inner).take();
            Err(message.unwrap_or_else(|| "panicked".to_owned()))
        })
    }

    /// An indented line of extra detail under the scenario being run.
    fn note(text: impl AsRef<str>) {
        println!("  {}", text.as_ref());
    }

    // --------------------------------------------------------------- helpers

    /// Polls `cond` until it holds (true) or `timeout` passes (false).
    pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + timeout;
        loop {
            if cond() {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The app's log, one message per line, timestamps removed.
    pub fn log_lines() -> Vec<String> {
        fs::read_to_string(wingspan::log::path())
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let line = line.trim_start();
                line.split_once(' ').map_or(line, |(_, msg)| msg).to_owned()
            })
            .collect()
    }

    /// Waits up to `timeout` for the process to end.
    fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle belongs to `child`, which outlives the call.
        unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), millis) };
        child.try_wait().ok().flatten()
    }

    /// Whether a process with this id still runs.
    fn process_alive(pid: u32) -> bool {
        // SAFETY: the handle is closed before returning.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
                return false;
            };
            let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
            let _ = CloseHandle(process);
            alive
        }
    }

    /// Waits for a process to end, killing it if it has not after `timeout`.
    fn end_process(pid: u32, timeout: Duration) {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle is closed before returning.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) {
                if WaitForSingleObject(process, millis) == WAIT_TIMEOUT {
                    let _ = TerminateProcess(process, 1);
                    WaitForSingleObject(process, millis);
                }
                let _ = CloseHandle(process);
            }
        }
    }

    fn window_pid(hwnd: HWND) -> u32 {
        let mut pid = 0;
        // SAFETY: plain query; `pid` outlives the call.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        pid
    }

    fn class_name(hwnd: HWND) -> String {
        let mut buffer = [0u16; 256];
        // SAFETY: the buffer's length is passed along with it.
        let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
        String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
    }

    /// wingspan's hidden message-only window, if a wingspan is running.
    pub fn app_window() -> Option<HWND> {
        // SAFETY: plain query with static strings.
        unsafe {
            FindWindowExW(
                HWND_MESSAGE,
                HWND::default(),
                w!("wingspan"),
                PCWSTR::null(),
            )
        }
        .ok()
    }

    pub fn foreground() -> HWND {
        // SAFETY: plain query.
        unsafe { GetForegroundWindow() }
    }

    // ---------------------------------------------------------------- desktops

    /// All desktops, left to right.
    pub fn desktops() -> Vec<GUID> {
        winvd::get_desktops()
            .and_then(|all| all.iter().map(|d| d.get_id()).collect())
            .unwrap_or_else(|e| panic!("list desktops: {e:?}"))
    }

    /// The desktop the window is on, if Windows can say.
    pub fn desktop_of(hwnd: HWND) -> Option<GUID> {
        winvd::get_desktop_by_window(hwnd)
            .and_then(|d| d.get_id())
            .ok()
    }

    /// The desktop on screen.
    pub fn current() -> GUID {
        winvd::get_current_desktop()
            .and_then(|d| d.get_id())
            .unwrap_or_else(|e| panic!("current desktop: {e:?}"))
    }

    /// Back to a known state: no wingspan running, no test windows, only the
    /// first desktop, and that desktop on screen.
    pub fn reset() {
        if let Some(window) = app_window() {
            let pid = window_pid(window);
            // SAFETY: posting to a window; a stale handle just fails.
            let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            end_process(pid, TIMEOUT);
        }

        for window in test_windows() {
            // SAFETY: as above.
            let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        if !wait_until(TIMEOUT, || test_windows().is_empty()) {
            panic!("reset: {} test windows did not close", test_windows().len());
        }

        let all = desktops();
        let Some(&first) = all.first() else {
            panic!("reset: Windows lists no desktops");
        };
        for &extra in &all[1..] {
            winvd::remove_desktop(extra, first)
                .unwrap_or_else(|e| panic!("reset: remove desktop {extra:?}: {e:?}"));
        }
        winvd::switch_desktop(first).unwrap_or_else(|e| panic!("reset: switch: {e:?}"));
        if !wait_until(TIMEOUT, || desktops() == [first] && current() == first) {
            panic!(
                "reset: still {} desktops, first on screen: {}",
                desktops().len(),
                current() == first
            );
        }
    }

    // ------------------------------------------------------------------ app

    /// Starts wingspan.exe without handing it the driver's console handles:
    /// a copy that outlived the driver would otherwise hold the VM job's
    /// output file open and break every later job.
    fn launch(path: &Path) -> std::io::Result<Child> {
        Command::new(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    /// A running wingspan.exe. Killed on drop unless it already ended.
    pub struct App {
        child: Child,
    }

    impl App {
        /// Starts wingspan and waits for its `ready:` log line.
        pub fn start(path: &Path) -> App {
            match fs::remove_file(wingspan::log::path()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => panic!("clear the old log: {e}"),
            }
            let child = launch(path).unwrap_or_else(|e| panic!("start {}: {e}", path.display()));
            let mut app = App { child };
            let settled = wait_until(READY_TIMEOUT, || {
                !app.is_running()
                    || log_lines()
                        .iter()
                        .any(|l| l.starts_with("ready:") || l.starts_with("idle:"))
            });
            let lines = log_lines();
            if let Some(idle) = lines.iter().find(|l| l.starts_with("idle:")) {
                panic!("wingspan started idle: {idle}");
            }
            if let Ok(Some(status)) = app.child.try_wait() {
                panic!("wingspan exited before it was ready ({status}); log: {lines:?}");
            }
            if !settled {
                panic!("no ready line within {READY_TIMEOUT:?}; log: {lines:?}");
            }
            app
        }

        pub fn pid(&self) -> u32 {
            self.child.id()
        }

        pub fn is_running(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        /// Asks wingspan to quit (`WM_CLOSE` to its window), waits for the
        /// process to end and returns how long that took.
        pub fn quit(mut self) -> Duration {
            let window = app_window()
                .filter(|&w| window_pid(w) == self.pid())
                .unwrap_or_else(|| panic!("quit: wingspan's window not found"));
            let asked = Instant::now();
            // SAFETY: posting to a window that exists.
            unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }
                .unwrap_or_else(|e| panic!("quit: post WM_CLOSE: {e}"));
            let ended = wait_for_exit(&mut self.child, TIMEOUT);
            let took = asked.elapsed();
            if ended.is_none() {
                panic!("quit: still running {took:?} after WM_CLOSE");
            }
            took
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            if self.is_running() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    // --------------------------------------------------------- test windows

    const TEST_CLASS: PCWSTR = w!("wingspan-e2e");

    /// Every test window that exists, from this run or an earlier one.
    fn test_windows() -> Vec<HWND> {
        let mut found = Vec::new();
        let mut after = HWND::default();
        // SAFETY: plain queries with a static class name.
        while let Ok(next) =
            unsafe { FindWindowExW(HWND::default(), after, TEST_CLASS, PCWSTR::null()) }
        {
            found.push(next);
            after = next;
        }
        found
    }

    /// A plain resizable top-level window with a caption and maximize box,
    /// owned by its own thread running a message pump. Closed on drop.
    pub struct TestWindow {
        hwnd: HWND,
        title: String,
        pump: Option<JoinHandle<()>>,
    }

    impl TestWindow {
        /// Opens the window and brings it to the foreground the way a user
        /// would: by clicking it.
        pub fn open(title: &str) -> TestWindow {
            let (sent, received) = mpsc::channel();
            let owned = title.to_owned();
            let pump = thread::spawn(move || {
                let created = create_window(&owned);
                let ok = created.is_ok();
                let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
                if ok {
                    pump_messages();
                }
            });
            let hwnd = match received.recv_timeout(TIMEOUT) {
                Ok(Ok(raw)) => HWND(raw as *mut _),
                Ok(Err(e)) => panic!("open {title:?}: {e}"),
                Err(e) => panic!("open {title:?}: {e}"),
            };
            let window = TestWindow {
                hwnd,
                title: title.to_owned(),
                pump: Some(pump),
            };
            window.click();
            window
        }

        pub fn hwnd(&self) -> HWND {
            self.hwnd
        }

        /// What the maximize button does.
        pub fn maximize(&self) {
            self.syscommand(SC_MAXIMIZE);
        }

        /// What the restore button (or a click on the taskbar button of a
        /// minimized window) does.
        pub fn restore(&self) {
            self.syscommand(SC_RESTORE);
        }

        /// What the minimize button does.
        pub fn minimize(&self) {
            self.syscommand(SC_MINIMIZE);
        }

        /// What a hide-to-tray app does instead of closing.
        pub fn hide(&self) {
            // SAFETY: our own window.
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }

        /// What the close button does; returns once the window is destroyed.
        pub fn close(&mut self) {
            if let Some(pump) = self.pump.take() {
                // SAFETY: posting to our own window.
                let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                if !wait_until(TIMEOUT, || pump.is_finished()) {
                    panic!("close {:?}: window still open", self.title);
                }
                let _ = pump.join();
            }
        }

        pub fn is_maximized(&self) -> bool {
            // SAFETY: plain query.
            unsafe { IsZoomed(self.hwnd) }.as_bool()
        }

        pub fn is_minimized(&self) -> bool {
            // SAFETY: plain query.
            unsafe { IsIconic(self.hwnd) }.as_bool()
        }

        pub fn is_visible(&self) -> bool {
            // SAFETY: plain query.
            unsafe { IsWindowVisible(self.hwnd) }.as_bool()
        }

        fn syscommand(&self, command: u32) {
            // SAFETY: our own window; its thread is always pumping.
            unsafe {
                SendMessageW(
                    self.hwnd,
                    WM_SYSCOMMAND,
                    WPARAM(command as usize),
                    LPARAM(0),
                )
            };
        }

        /// A left click in the middle of the client area, after making sure
        /// that nothing covers that point. The driver does not own the
        /// foreground, so `SetForegroundWindow` would be refused; real input
        /// is what lets the window take it.
        fn click(&self) {
            let mut client = RECT::default();
            // SAFETY: our own window; `client` and `point` outlive the calls.
            let point = unsafe {
                GetClientRect(self.hwnd, &mut client)
                    .unwrap_or_else(|e| panic!("click {:?}: client rect: {e}", self.title));
                let mut point = POINT {
                    x: client.right / 2,
                    y: client.bottom / 2,
                };
                let _ = ClientToScreen(self.hwnd, &mut point);
                point
            };
            let on_top = || {
                // SAFETY: plain queries.
                unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) == self.hwnd }
            };
            for _ in 0..3 {
                // SAFETY: z-order change of our own window, no activation.
                let _ = unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND_TOP,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                };
                if !wait_until(TIMEOUT, on_top) {
                    continue;
                }
                // SAFETY: plain input calls.
                unsafe {
                    SetCursorPos(point.x, point.y)
                        .unwrap_or_else(|e| panic!("click {:?}: move cursor: {e}", self.title));
                    let inputs = [mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)];
                    let sent = SendInput(&inputs, size_of::<INPUT>() as i32);
                    if sent != 2 {
                        panic!(
                            "click {:?}: SendInput sent {sent} of 2 (desktop locked?): {}",
                            self.title,
                            windows::core::Error::from_win32()
                        );
                    }
                }
                if wait_until(TIMEOUT, || foreground() == self.hwnd) {
                    return;
                }
            }
            // SAFETY: plain query.
            let covering = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
            panic!(
                "click {:?}: not the foreground window after 3 clicks (foreground: {:?}, at the click point: {:?})",
                self.title,
                class_name(foreground()),
                class_name(covering)
            );
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // Like `close`, but never panics: this may run while unwinding.
            if let Some(pump) = self.pump.take() {
                // SAFETY: posting to our own window.
                let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                if wait_until(TIMEOUT, || pump.is_finished()) {
                    let _ = pump.join();
                }
            }
        }
    }

    fn mouse(flags: MOUSE_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        }
    }

    /// Creates and shows a test window on the calling thread. Each new one
    /// opens a little lower and to the right of the last, so they are told
    /// apart on screen.
    fn create_window(title: &str) -> Result<HWND, String> {
        static REGISTER: Once = Once::new();
        static OFFSET: AtomicI32 = AtomicI32::new(0);
        // SAFETY: static class name; `test_window_proc` matches WNDPROC.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
            REGISTER.call_once(|| {
                let class = WNDCLASSW {
                    lpfnWndProc: Some(test_window_proc),
                    hInstance: instance.into(),
                    hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                    hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
                    lpszClassName: TEST_CLASS,
                    ..Default::default()
                };
                RegisterClassW(&class);
            });
            let step = OFFSET.fetch_add(1, Ordering::Relaxed) % 8;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                TEST_CLASS,
                &HSTRING::from(title),
                WS_OVERLAPPEDWINDOW,
                160 + 40 * step,
                120 + 30 * step,
                640,
                420,
                HWND::default(),
                None,
                instance,
                None,
            )
            .map_err(|e| format!("create window: {e}"))?;
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            Ok(hwnd)
        }
    }

    fn pump_messages() {
        let mut msg = MSG::default();
        // SAFETY: `msg` outlives each call; 0 is WM_QUIT, -1 an error.
        while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    extern "system" fn test_window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_DESTROY {
            // SAFETY: plain call on the window's own thread.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        // SAFETY: default handling, including WM_CLOSE -> DestroyWindow.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    // ------------------------------------------------------------- scenarios

    /// wingspan starts, says it is ready, and quits within a second of being
    /// asked, leaving no process behind.
    fn starts_and_quits(ctx: &Ctx) -> Result<(), String> {
        let app = App::start(&ctx.app);
        let lines = log_lines();
        let started = format!("wingspan {} started", env!("CARGO_PKG_VERSION"));
        let ready = format!("ready: {} desktops", desktops().len());
        ensure!(
            lines.first() == Some(&started),
            "first log line {:?}, want {started:?}",
            lines.first()
        );
        ensure!(
            lines.get(1) == Some(&ready),
            "second log line {:?}, want {ready:?}",
            lines.get(1)
        );

        let pid = app.pid();
        let took = app.quit();
        note(format!("quit took {} ms", took.as_millis()));
        ensure!(
            took < Duration::from_secs(1),
            "quit took {took:?}, want under 1 s"
        );
        ensure!(!process_alive(pid), "process {pid} still exists");
        ensure!(app_window().is_none(), "wingspan's window still exists");
        let lines = log_lines();
        ensure!(
            lines.last().map(String::as_str) == Some("quit"),
            "last log line {:?}, want \"quit\"",
            lines.last()
        );
        Ok(())
    }

    /// A second wingspan exits 0 at once and leaves the first one (and its
    /// log) alone.
    fn second_copy_exits(ctx: &Ctx) -> Result<(), String> {
        let mut app = App::start(&ctx.app);
        let before = fs::read_to_string(wingspan::log::path()).unwrap_or_default();

        let started = Instant::now();
        let mut second = launch(&ctx.app).map_err(|e| format!("start the second copy: {e}"))?;
        let Some(status) = wait_for_exit(&mut second, Duration::from_secs(2)) else {
            let _ = second.kill();
            let _ = second.wait();
            return Err("second copy still running after 2 s".to_owned());
        };
        note(format!(
            "second copy ended after {} ms",
            started.elapsed().as_millis()
        ));
        ensure!(status.code() == Some(0), "second copy ended with {status}");
        ensure!(app.is_running(), "the first copy stopped");

        let after = fs::read_to_string(wingspan::log::path()).unwrap_or_default();
        ensure!(
            after.starts_with(&before) && after.matches(" started").count() == 1,
            "the second copy wrote to the log: {after:?}"
        );
        app.quit();
        Ok(())
    }

    /// Windows keeps the invisible marker in a desktop name exactly.
    fn marker_round_trip(_: &Ctx) -> Result<(), String> {
        let first = current();
        let name = own_desktop_name("Probe");
        let probe = winvd::create_desktop()
            .and_then(|d| d.get_id())
            .map_err(|e| format!("create: {e:?}"))?;

        let named = winvd::get_desktop(probe).set_name(&name);
        let mut read = Err(winvd::Error::DesktopNotFound);
        if named.is_ok() {
            wait_until(Duration::from_secs(2), || {
                read = winvd::get_desktop(probe).get_name();
                read.as_ref() == Ok(&name)
            });
        }
        let listed = winvd::get_desktops().and_then(|all| {
            for desktop in all {
                if desktop.get_id()? == probe {
                    return desktop.get_name();
                }
            }
            Err(winvd::Error::DesktopNotFound)
        });
        let removed = winvd::remove_desktop(probe, first);

        named.map_err(|e| format!("set name: {e:?}"))?;
        let read = read.map_err(|e| format!("get name: {e:?}"))?;
        let units = |s: &str| {
            s.encode_utf16()
                .map(|u| format!("{u:04x}"))
                .collect::<Vec<_>>()
        };
        ensure!(
            read == name,
            "read back {read:?} ({:?}), wrote {name:?} ({:?})",
            units(&read),
            units(&name)
        );
        ensure!(is_own_desktop_name(&read), "{read:?} is not recognised");
        let listed = listed.map_err(|e| format!("get name from the list: {e:?}"))?;
        ensure!(listed == name, "listed as {listed:?}, wrote {name:?}");
        removed.map_err(|e| format!("remove: {e:?}"))?;
        ensure!(
            wait_until(TIMEOUT, || !desktops().contains(&probe)),
            "the probe desktop still exists"
        );
        Ok(())
    }

    /// The driver's own helpers do what scenarios rely on: a test window
    /// takes the foreground when opened, follows maximize/restore/minimize/
    /// hide, and `reset` clears windows and desktops.
    fn driver_controls_windows(_: &Ctx) -> Result<(), String> {
        let home = current();
        let a = TestWindow::open("e2e A");
        ensure!(foreground() == a.hwnd(), "A is not in the foreground");
        let mut b = TestWindow::open("e2e B");
        ensure!(foreground() == b.hwnd(), "B is not in the foreground");
        ensure!(desktop_of(b.hwnd()) == Some(home), "B is not on home");

        b.maximize();
        ensure!(
            wait_until(TIMEOUT, || b.is_maximized()),
            "B did not maximize"
        );
        b.restore();
        ensure!(
            wait_until(TIMEOUT, || !b.is_maximized()),
            "B did not restore"
        );
        b.minimize();
        ensure!(
            wait_until(TIMEOUT, || b.is_minimized()),
            "B did not minimize"
        );
        b.restore();
        ensure!(
            wait_until(TIMEOUT, || !b.is_minimized() && !b.is_maximized()),
            "B did not come back from minimized"
        );
        b.hide();
        ensure!(wait_until(TIMEOUT, || !b.is_visible()), "B did not hide");
        b.close();
        ensure!(!test_windows().contains(&b.hwnd()), "B did not close");

        let extra = winvd::create_desktop()
            .and_then(|d| d.get_id())
            .map_err(|e| format!("create: {e:?}"))?;
        winvd::move_window_to_desktop(extra, &a.hwnd()).map_err(|e| format!("move A: {e:?}"))?;
        ensure!(
            wait_until(TIMEOUT, || desktop_of(a.hwnd()) == Some(extra)),
            "A did not move to the new desktop"
        );

        reset();
        ensure!(
            desktops() == [home],
            "reset left {} desktops",
            desktops().len()
        );
        ensure!(
            current() == home,
            "reset did not go back to the first desktop"
        );
        ensure!(test_windows().is_empty(), "reset left test windows open");
        Ok(())
    }
}
