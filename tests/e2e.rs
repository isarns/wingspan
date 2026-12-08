//! End-to-end driver: starts the real `wingspan.exe` in a Windows desktop
//! session, opens and drives its own test windows the way a user would, and
//! checks the outcome through the virtual-desktop API.
//!
//! ```text
//! e2e.exe --app C:\ws\wingspan.exe [--only <substring>] [--pause-in-task-view <secs>] [--list]
//! ```
//!
//! Prints `PASS <name>` or `FAIL <name>: <reason>` per scenario (indented
//! notes may come before it), then `e2e: <passed> passed, <failed> failed`.
//! The exit code is the number of failures. Run with no arguments at all, as
//! a plain `cargo test` does, it runs nothing and exits 0; any other run
//! without a usable `--app` is an error (exit 1).
//!
//! `--pause-in-task-view <secs>` holds Task View open for that long in
//! `maximize_by_api_enters` while the window has its own desktop, for a
//! screenshot. `--window <title>` is internal: the driver starts a copy of
//! itself with it to host one test window in another process.
//!
//! Writing a scenario: a `fn(&Ctx) -> Result<(), String>` added to
//! [`driver::SCENARIOS`]. `reset()` runs before and after each one. The one
//! after it fails the scenario if it had to stop a wingspan or remove a
//! desktop carrying the wingspan marker, or if wingspan logged a panic; a
//! key or mouse button left held down fails it too. Every scenario that
//! starts wingspan ends with `finish`, which checks the desktops itself.
//! Helpers panic when the driver itself cannot do its job (the scenario then
//! fails with that message); scenarios check outcomes with `ensure!`. Wait
//! for outcomes with `wait_until`/`wait_for`, never with a fixed sleep.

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
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::{Arc, Mutex, Once, PoisonError, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_TIMEOUT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        COLOR_WINDOW, ClientToScreen, GetMonitorInfoW, HBRUSH, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        GetCurrentThreadId, OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess,
        WaitForSingleObject,
    };
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetDoubleClickTime, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
        KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput, VIRTUAL_KEY,
        VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MENU, VK_RBUTTON,
        VK_RIGHT, VK_RWIN, VK_SHIFT, VK_TAB, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, FindWindowExW,
        FindWindowW, GA_ROOT, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow,
        GetMessageW, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId, HTCAPTION,
        HWND_MESSAGE, HWND_TOP, IDC_ARROW, IsIconic, IsWindowVisible, IsZoomed, LoadCursorW, MSG,
        PostMessageW, PostQuitMessage, PostThreadMessageW, RegisterClassW, SC_MAXIMIZE,
        SC_MINIMIZE, SC_RESTORE, SHOW_WINDOW_CMD, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
        SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
        SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageW,
        SetCursorPos, SetWindowPos, ShowWindow, TITLEBARINFOEX, TranslateMessage, WINDOW_EX_STYLE,
        WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_DESTROY, WM_GETTITLEBARINFOEX, WM_NCHITTEST, WM_QUIT,
        WM_SYSCOMMAND, WNDCLASSW, WS_OVERLAPPEDWINDOW, WindowFromPoint,
    };
    use windows::core::{GUID, HSTRING, PCWSTR, w};
    use wingspan::decide::{is_own_desktop_name, own_desktop_name};

    /// How long a freshly started wingspan may take to log `ready:`. The x64
    /// exe runs emulated on the ARM64 VM; a new exe's first start is slow.
    const READY_TIMEOUT: Duration = Duration::from_secs(10);
    /// How long anything else may take before the driver gives up on it.
    const TIMEOUT: Duration = Duration::from_secs(5);
    /// How long the driver watches for something that must not happen.
    const OBSERVE: Duration = Duration::from_secs(2);
    /// How long a window wingspan just focused must keep the focus.
    const FOCUS_HOLD: Duration = Duration::from_millis(300);

    const USAGE: &str = "usage: e2e --app <path-to-wingspan.exe> [--only <substring>] [--pause-in-task-view <secs>] [--list]";

    pub struct Ctx {
        /// The wingspan.exe under test.
        pub app: PathBuf,
        /// `--pause-in-task-view`: how long to hold Task View open.
        pub task_view: Option<Duration>,
    }

    type Scenario = fn(&Ctx) -> Result<(), String>;

    pub const SCENARIOS: &[(&str, Scenario)] = &[
        ("starts_and_quits", starts_and_quits),
        ("second_copy_exits", second_copy_exits),
        ("marker_round_trip", marker_round_trip),
        ("driver_controls_windows", driver_controls_windows),
        ("maximize_by_api_enters", maximize_by_api_enters),
        ("maximize_by_win_up", maximize_by_win_up),
        (
            "maximize_by_title_double_click",
            maximize_by_title_double_click,
        ),
        ("maximize_by_button_click", maximize_by_button_click),
        ("maximize_by_drag_to_top", maximize_by_drag_to_top),
        ("restore_returns_home", restore_returns_home),
        ("restore_by_win_down", restore_by_win_down),
        (
            "restore_by_title_double_click",
            restore_by_title_double_click,
        ),
        ("close_returns_home", close_returns_home),
        ("hide_returns_home", hide_returns_home),
        ("own_desktop_is_right_of_home", own_desktop_is_right_of_home),
        (
            "background_maximize_is_ignored",
            background_maximize_is_ignored,
        ),
        (
            "already_tracked_is_not_entered_twice",
            already_tracked_is_not_entered_twice,
        ),
        ("quick_toggle_settles_home", quick_toggle_settles_home),
        (
            "close_during_enter_leaves_nothing",
            close_during_enter_leaves_nothing,
        ),
        (
            "own_desktop_removed_during_enter",
            own_desktop_removed_during_enter,
        ),
        (
            "forget_when_own_desktop_removed",
            forget_when_own_desktop_removed,
        ),
        ("two_windows_either_order", two_windows_either_order),
        (
            "background_restore_does_not_pull_user",
            background_restore_does_not_pull_user,
        ),
        ("user_click_during_leave_wins", user_click_during_leave_wins),
        ("log_tells_the_story", log_tells_the_story),
    ];

    // ---------------------------------------------------------------- runner

    /// The command line, parsed.
    #[derive(Default)]
    struct Options {
        app: Option<PathBuf>,
        only: Option<String>,
        task_view: Option<Duration>,
        window: Option<String>,
        list: bool,
        /// Anything else, such as the test-name filters `cargo test` passes on.
        other: Vec<String>,
    }

    /// The value after `flag`; a missing value, or another flag in its
    /// place, is an error.
    fn value(
        args: &mut impl Iterator<Item = String>,
        flag: &str,
        what: &str,
    ) -> Result<String, String> {
        args.next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| format!("{flag} needs {what}"))
    }

    fn parse(args: Vec<String>) -> Result<Options, String> {
        let mut options = Options::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--app" => {
                    options.app = Some(PathBuf::from(value(
                        &mut args,
                        "--app",
                        "the path to wingspan.exe",
                    )?));
                }
                "--only" => options.only = Some(value(&mut args, "--only", "a substring")?),
                "--pause-in-task-view" => {
                    let secs = value(&mut args, "--pause-in-task-view", "seconds")?;
                    let secs = secs.parse().map_err(|_| {
                        format!("--pause-in-task-view needs whole seconds, not {secs:?}")
                    })?;
                    options.task_view = Some(Duration::from_secs(secs));
                }
                "--window" => options.window = Some(value(&mut args, "--window", "a title")?),
                "--list" => options.list = true,
                _ => options.other.push(arg),
            }
        }
        Ok(options)
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.is_empty() {
            println!("e2e: no --app given; nothing to run");
            println!("{USAGE}");
            return 0;
        }
        let options = match parse(args) {
            Ok(options) => options,
            Err(e) => {
                println!("e2e: {e}");
                println!("{USAGE}");
                return 1;
            }
        };
        if let Some(title) = &options.window {
            return host_window(title);
        }
        if options.list {
            for (name, _) in SCENARIOS {
                println!("{name}");
            }
            return 0;
        }
        let Some(app) = options.app else {
            if options.only.is_some() || options.task_view.is_some() {
                println!("e2e: no --app given");
                println!("{USAGE}");
                return 1;
            }
            // Only arguments `cargo test` passed along: nothing was asked of us.
            println!("e2e: no --app given; nothing to run");
            return 0;
        };
        if !options.other.is_empty() {
            println!("e2e: unknown arguments {:?}", options.other);
            println!("{USAGE}");
            return 1;
        }
        if !app.is_file() {
            println!("e2e: --app {}: no such file", app.display());
            return 1;
        }
        let ctx = Ctx {
            app,
            task_view: options.task_view,
        };
        record_panics();

        let only = options.only;
        let chosen: Vec<_> = SCENARIOS
            .iter()
            .filter(|(name, _)| only.as_deref().is_none_or(|o| name.contains(o)))
            .collect();
        if chosen.is_empty() {
            println!("e2e: no scenario name contains {only:?}");
            return 1;
        }
        let (mut passed, mut failed) = (0, 0);
        for (name, scenario) in chosen {
            let shell = shell_at_start();
            SHELL_RESTART_EXPECTED.store(false, Ordering::Relaxed);
            let outcome = guarded(|| {
                reset();
                scenario(&ctx)
            });
            let held = release_held_input();
            let restarted = shell_restarted(shell);
            let cleanup = guarded(after_scenario);

            let mut problems = Vec::new();
            if let Err(reason) = outcome {
                problems.push(reason);
            }
            if !held.is_empty() {
                problems.push(format!("left held down: {}", held.join(", ")));
            }
            if let Some(restarted) = restarted {
                problems.push(restarted);
            }
            if let Err(reason) = cleanup {
                problems.push(format!("cleanup: {reason}"));
            }
            if problems.is_empty() {
                passed += 1;
                println!("PASS {name}");
            } else {
                failed += 1;
                println!("FAIL {name}: {}", problems.join("; "));
            }
        }
        println!("e2e: {passed} passed, {failed} failed");
        failed
    }

    /// The cleanup after a scenario: `reset`, failing on what a passing
    /// scenario cannot have left behind.
    fn after_scenario() -> Result<(), String> {
        let left = reset();
        let mut problems = Vec::new();
        if left.wingspan {
            problems.push("had to stop a wingspan that was still running".to_owned());
        }
        if left.marked > 0 {
            problems.push(format!(
                "had to remove {} desktops carrying the wingspan marker",
                left.marked
            ));
        }
        if let Some(panic) = log_lines().into_iter().find(|l| l.starts_with("panic:")) {
            problems.push(format!("wingspan logged {panic:?}"));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// The shell's explorer.exe: the process that owns the taskbar.
    fn shell_pid() -> Option<u32> {
        // SAFETY: plain query with a static class name.
        unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }
            .ok()
            .map(window_pid)
    }

    /// The shell when a scenario starts, after waiting a while for a shell
    /// that is just restarting.
    fn shell_at_start() -> Option<u32> {
        let mut shell = None;
        wait_until(READY_TIMEOUT, || {
            shell = shell_pid();
            shell.is_some()
        });
        shell
    }

    /// Set by a scenario that restarts Explorer on purpose.
    static SHELL_RESTART_EXPECTED: AtomicBool = AtomicBool::new(false);

    /// Tells the watchdog that this scenario restarts Explorer on purpose.
    #[allow(dead_code)] // for the stress scenarios of later tasks
    pub fn expect_shell_restart() {
        SHELL_RESTART_EXPECTED.store(true, Ordering::Relaxed);
    }

    /// The watchdog: a complaint if the shell's explorer.exe is not the one
    /// the scenario started with (it crashed and Windows restarted it), or
    /// there is no taskbar.
    fn shell_restarted(at_start: Option<u32>) -> Option<String> {
        let now = shell_pid();
        (!SHELL_RESTART_EXPECTED.load(Ordering::Relaxed) && (now.is_none() || now != at_start))
            .then(|| {
                format!("explorer.exe restarted during this scenario (shell pid {at_start:?}, now {now:?})")
            })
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

    /// Polls `check` until it passes or `timeout` passes; then the error is
    /// its last complaint.
    pub fn wait_for<T>(
        timeout: Duration,
        mut check: impl FnMut() -> Result<T, String>,
    ) -> Result<T, String> {
        let end = Instant::now() + timeout;
        loop {
            match check() {
                Ok(value) => return Ok(value),
                Err(e) if Instant::now() >= end => {
                    return Err(format!("{e} (still, after {timeout:?})"));
                }
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// Checks that `check` keeps passing for all of `period`.
    pub fn holds(
        period: Duration,
        mut check: impl FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        let started = Instant::now();
        while started.elapsed() < period {
            check().map_err(|e| format!("{e} (after {} ms)", started.elapsed().as_millis()))?;
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// `check` passes within [`TIMEOUT`] and then keeps passing for [`OBSERVE`].
    fn settles(mut check: impl FnMut() -> Result<(), String>) -> Result<(), String> {
        wait_for(TIMEOUT, &mut check)?;
        holds(OBSERVE, check)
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

    /// The foreground window, described for an error message.
    fn foreground_text() -> String {
        let window = foreground();
        if window.is_invalid() {
            "none".to_owned()
        } else {
            format!("{:#x} {:?}", window.0 as usize, class_name(window))
        }
    }

    /// What wingspan should call the test windows' app: this exe has no
    /// version resource, so its file name without the extension.
    fn test_app_name() -> String {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| panic!("the driver's own exe name"))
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

    /// A desktop's name; empty if it has none or is gone.
    fn name_of(desktop: GUID) -> String {
        winvd::get_desktop(desktop).get_name().unwrap_or_default()
    }

    /// Every desktop whose name carries the wingspan marker.
    fn marked() -> Vec<GUID> {
        desktops()
            .into_iter()
            .filter(|&d| is_own_desktop_name(&name_of(d)))
            .collect()
    }

    /// Desktops for an error message: the first block of each GUID.
    fn order(list: &[GUID]) -> String {
        let ids: Vec<String> = list.iter().map(|g| format!("{:08X}", g.data1)).collect();
        format!("[{}]", ids.join(" "))
    }

    /// Switches to `desktop` and waits until it is on screen.
    fn go_to(desktop: GUID) {
        winvd::switch_desktop(desktop).unwrap_or_else(|e| panic!("switch desktop: {e:?}"));
        if !wait_until(TIMEOUT, || current() == desktop) {
            panic!("switch desktop: {:08X} not on screen", desktop.data1);
        }
    }

    /// What `reset` had to clean up that only a misbehaving wingspan leaves.
    pub struct Leftovers {
        /// A wingspan was running.
        pub wingspan: bool,
        /// Desktops carrying the wingspan marker.
        pub marked: usize,
    }

    /// Back to a known state: no wingspan running, no test windows, only the
    /// first desktop, and that desktop on screen.
    pub fn reset() -> Leftovers {
        let running = app_window();
        if let Some(window) = running {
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
        let marked = all
            .iter()
            .filter(|&&d| is_own_desktop_name(&name_of(d)))
            .count();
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
        Leftovers {
            wingspan: running.is_some(),
            marked,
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

    /// Every test window that exists, from this run or an earlier one, in
    /// this process or another.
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

    /// Who runs a test window's message pump.
    enum Owner {
        /// A thread of the driver.
        Thread(JoinHandle<()>),
        /// A copy of the driver started with `--window`.
        Process(Child),
    }

    impl Owner {
        fn finished(&mut self) -> bool {
            match self {
                Owner::Thread(pump) => pump.is_finished(),
                Owner::Process(child) => !matches!(child.try_wait(), Ok(None)),
            }
        }

        /// Waits for the pump to end after the window was asked to close.
        fn wait(mut self) -> bool {
            if !wait_until(TIMEOUT, || self.finished()) {
                if let Owner::Process(child) = &mut self {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return false;
            }
            match self {
                Owner::Thread(pump) => {
                    let _ = pump.join();
                }
                Owner::Process(mut child) => {
                    let _ = child.wait();
                }
            }
            true
        }
    }

    /// A plain resizable top-level window with a caption and maximize box,
    /// with its own message pump. Closed on drop.
    pub struct TestWindow {
        hwnd: HWND,
        title: String,
        owner: Option<Owner>,
    }

    impl TestWindow {
        /// Opens the window on a thread of the driver and brings it to the
        /// foreground the way a user would: by clicking it.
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
                owner: Some(Owner::Thread(pump)),
            };
            window.activate();
            window
        }

        /// Like [`TestWindow::open`], but the window lives in another
        /// process, so this one no longer owns the foreground once it is
        /// clicked.
        pub fn open_in_process(title: &str) -> TestWindow {
            let exe = std::env::current_exe().unwrap_or_else(|e| panic!("own exe: {e}"));
            let mut child = Command::new(exe)
                .args(["--window", title])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap_or_else(|e| panic!("open {title:?} in a process: {e}"));
            let pid = child.id();
            let mut hwnd = None;
            if !wait_until(TIMEOUT, || {
                hwnd = test_windows().into_iter().find(|&w| window_pid(w) == pid);
                hwnd.is_some()
            }) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("open {title:?} in a process: no window appeared");
            }
            let window = TestWindow {
                hwnd: hwnd.unwrap_or_default(),
                title: title.to_owned(),
                owner: Some(Owner::Process(child)),
            };
            window.activate();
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

        /// `ShowWindow` from the driver's thread: a program changing its
        /// own window.
        pub fn show(&self, command: SHOW_WINDOW_CMD) {
            // SAFETY: a window of this test; a stale handle just fails.
            let _ = unsafe { ShowWindow(self.hwnd, command) };
        }

        /// What a hide-to-tray app does instead of closing.
        pub fn hide(&self) {
            self.show(SW_HIDE);
        }

        /// What the close button does; returns once the window is destroyed.
        pub fn close(&mut self) {
            if let Some(owner) = self.owner.take() {
                // SAFETY: posting to a window of this test.
                let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                if !owner.wait() {
                    panic!("close {:?}: window still open", self.title);
                }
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

        /// The window's rectangle on screen.
        pub fn rect(&self) -> RECT {
            let mut rect = RECT::default();
            // SAFETY: plain query; `rect` outlives the call.
            unsafe { GetWindowRect(self.hwnd, &mut rect) }
                .unwrap_or_else(|e| panic!("rect of {:?}: {e}", self.title));
            rect
        }

        fn syscommand(&self, command: u32) {
            // SAFETY: a window of this test; its thread is always pumping.
            unsafe {
                SendMessageW(
                    self.hwnd,
                    WM_SYSCOMMAND,
                    WPARAM(command as usize),
                    LPARAM(0),
                )
            };
        }

        /// The title bar and its buttons, in screen coordinates.
        fn title_bar(&self) -> TITLEBARINFOEX {
            let mut info = TITLEBARINFOEX {
                cbSize: size_of::<TITLEBARINFOEX>() as u32,
                ..Default::default()
            };
            // SAFETY: a window of this test; `info` outlives the synchronous call.
            unsafe {
                SendMessageW(
                    self.hwnd,
                    WM_GETTITLEBARINFOEX,
                    WPARAM(0),
                    LPARAM(&mut info as *mut TITLEBARINFOEX as isize),
                )
            };
            info
        }

        /// A point on the caption, clear of the icon, the title's start and
        /// the buttons.
        pub fn caption_point(&self) -> POINT {
            let bar = self.title_bar();
            let minimize_button = bar.rgrect[2];
            let point = POINT {
                x: (bar.rcTitleBar.left + minimize_button.left) / 2,
                y: (bar.rcTitleBar.top + bar.rcTitleBar.bottom) / 2,
            };
            self.expect_at(point, Some(HTCAPTION), "caption");
            point
        }

        /// The middle of the maximize button.
        pub fn maximize_button(&self) -> POINT {
            let button = self.title_bar().rgrect[3];
            let point = POINT {
                x: (button.left + button.right) / 2,
                y: (button.top + button.bottom) / 2,
            };
            // No hit-test check here: a `WM_NCHITTEST` sent from another
            // thread answers with the classic, narrower button layout
            // (measured: maximize at x 724..757 while Windows draws it, and a
            // real click finds it, at 700..746, as reported above).
            self.expect_at(point, None, "maximize button");
            point
        }

        /// Panics unless `point` is on this window, uncovered, and (if
        /// `part` is given) the window says it is that part of it (a
        /// `WM_NCHITTEST` code).
        fn expect_at(&self, point: POINT, part: Option<u32>, what: &str) {
            // Screen x in the low word, y in the high word.
            let lparam = ((point.y as isize) << 16) | (point.x as isize & 0xFFFF);
            // SAFETY: a window of this test; plain queries.
            let (hit, on_top) = unsafe {
                (
                    SendMessageW(self.hwnd, WM_NCHITTEST, WPARAM(0), LPARAM(lparam)).0,
                    GetAncestor(WindowFromPoint(point), GA_ROOT) == self.hwnd,
                )
            };
            if part.is_some_and(|part| hit != part as isize) || !on_top {
                panic!(
                    "{:?}: {what} at ({}, {}) hit-tests as {hit}, want {part:?}; uncovered: {on_top}",
                    self.title, point.x, point.y
                );
            }
        }

        /// Moves and sizes the window, without activating it or changing
        /// its place in front or behind others.
        pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
            // SAFETY: a window of this test.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            }
            .unwrap_or_else(|e| panic!("place {:?}: {e}", self.title));
        }

        /// The middle of the client area, on screen.
        pub fn client_middle(&self) -> POINT {
            let mut client = RECT::default();
            // SAFETY: a window of this test; `client` and `point` outlive the calls.
            unsafe {
                GetClientRect(self.hwnd, &mut client)
                    .unwrap_or_else(|e| panic!("client rect of {:?}: {e}", self.title));
                let mut point = POINT {
                    x: client.right / 2,
                    y: client.bottom / 2,
                };
                let _ = ClientToScreen(self.hwnd, &mut point);
                point
            }
        }

        /// The edge of the window's monitor.
        pub fn monitor(&self) -> RECT {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: plain queries; `info` outlives the call.
            let found = unsafe {
                GetMonitorInfoW(
                    MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                    &mut info,
                )
            };
            if !found.as_bool() {
                panic!("monitor of {:?}: not found", self.title);
            }
            info.rcMonitor
        }

        /// Panics unless this window has the keyboard focus, so keys sent
        /// next reach it.
        fn expect_focused(&self) {
            if foreground() != self.hwnd {
                panic!(
                    "{:?} is not the foreground window (foreground: {})",
                    self.title,
                    foreground_text()
                );
            }
        }

        /// Brings the window to the foreground the way a user does: a left
        /// click on a part of its client area that nothing covers (the
        /// middle if it is free, else near a corner). The driver does not
        /// own the foreground, so `SetForegroundWindow` would be refused;
        /// real input is what lets the window take it.
        pub fn activate(&self) {
            let mut client = RECT::default();
            // SAFETY: a window of this test; `client` outlives the call.
            unsafe { GetClientRect(self.hwnd, &mut client) }
                .unwrap_or_else(|e| panic!("click {:?}: client rect: {e}", self.title));
            let (width, height, inset) = (client.right, client.bottom, 12);
            let spots = [
                (width / 2, height / 2),
                (inset, inset),
                (width - inset, inset),
                (inset, height - inset),
                (width - inset, height - inset),
            ];
            let on_screen = |(x, y): (i32, i32)| {
                let mut point = POINT { x, y };
                // SAFETY: a window of this test; `point` outlives the call.
                let _ = unsafe { ClientToScreen(self.hwnd, &mut point) };
                point
            };
            let uncovered = |point: &POINT| {
                // SAFETY: plain queries.
                unsafe { GetAncestor(WindowFromPoint(*point), GA_ROOT) == self.hwnd }
            };
            for _ in 0..3 {
                // SAFETY: z-order change of a window of this test, no activation.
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
                let mut point = None;
                wait_until(TIMEOUT, || {
                    point = spots.into_iter().map(on_screen).find(uncovered);
                    point.is_some()
                });
                let Some(point) = point else {
                    continue;
                };
                // SAFETY: plain input call.
                unsafe { SetCursorPos(point.x, point.y) }
                    .unwrap_or_else(|e| panic!("click {:?}: move cursor: {e}", self.title));
                send(
                    &[mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)],
                    "click",
                );
                if wait_until(TIMEOUT, || foreground() == self.hwnd) {
                    return;
                }
            }
            // SAFETY: plain query.
            let covering = unsafe { GetAncestor(WindowFromPoint(on_screen(spots[0])), GA_ROOT) };
            panic!(
                "click {:?} ({:#x}): not the foreground window after 3 clicks (foreground: {}, over its middle: {:#x} {:?})",
                self.title,
                self.hwnd.0 as usize,
                foreground_text(),
                covering.0 as usize,
                class_name(covering)
            );
        }

        // How a user maximizes and restores, with real input.

        pub fn win_up(&self) {
            self.expect_focused();
            chord(&[VK_LWIN, VK_UP]);
        }

        pub fn win_down(&self) {
            self.expect_focused();
            chord(&[VK_LWIN, VK_DOWN]);
        }

        pub fn double_click_title(&self) {
            double_click_at(self.caption_point());
        }

        pub fn click_maximize_button(&self) {
            click_at(self.maximize_button());
        }

        /// Drags the caption to the very top edge of the monitor, well left
        /// of the middle where Windows 11 offers its snap layouts.
        pub fn drag_to_top(&self) {
            let monitor = self.monitor();
            let top = POINT {
                x: monitor.left + (monitor.right - monitor.left) / 5,
                y: monitor.top,
            };
            drag(self.caption_point(), top);
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // Like `close`, but never panics: this may run while unwinding.
            if let Some(owner) = self.owner.take() {
                // SAFETY: posting to a window of this test.
                let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                owner.wait();
            }
        }
    }

    /// `--window <title>`: hosts one test window until it is closed.
    fn host_window(title: &str) -> i32 {
        match create_window(title) {
            Ok(_) => {
                pump_messages();
                0
            }
            Err(e) => {
                println!("e2e --window: {e}");
                1
            }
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

    // ------------------------------------------------------------------ input

    /// Sends `inputs` as one batch; panics if Windows took fewer.
    fn send(inputs: &[INPUT], what: &str) {
        if !try_send(inputs) {
            panic!(
                "{what}: SendInput refused (desktop locked?): {}",
                windows::core::Error::from_win32()
            );
        }
    }

    fn try_send(inputs: &[INPUT]) -> bool {
        // SAFETY: plain input call.
        let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
        sent as usize == inputs.len()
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

    /// The pointer moved to `point` (screen pixels), with `flags` (buttons)
    /// happening there.
    fn mouse_at(point: POINT, flags: MOUSE_EVENT_FLAGS) -> INPUT {
        // SAFETY: plain queries.
        let (left, top, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        // Absolute input runs from 0 to 65535 across the virtual screen.
        let scale = |value: i32, origin: i32, size: i32| {
            (i64::from(value - origin) * 65535 / i64::from((size - 1).max(1))) as i32
        };
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: scale(point.x, left, width),
                    dy: scale(point.y, top, height),
                    dwFlags: flags
                        | MOUSEEVENTF_MOVE
                        | MOUSEEVENTF_ABSOLUTE
                        | MOUSEEVENTF_VIRTUALDESK,
                    ..Default::default()
                },
            },
        }
    }

    fn click_at(point: POINT) {
        send(
            &[
                mouse_at(point, MOUSE_EVENT_FLAGS(0)),
                mouse_at(point, MOUSEEVENTF_LEFTDOWN),
                mouse_at(point, MOUSEEVENTF_LEFTUP),
            ],
            "click",
        );
    }

    /// Two clicks well inside the double-click time.
    fn double_click_at(point: POINT) {
        // SAFETY: plain query.
        let limit = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
        let gap = (limit / 4).min(Duration::from_millis(50));
        click_at(point);
        thread::sleep(gap);
        click_at(point);
    }

    /// Presses the left button at `from`, moves to `to` in small steps,
    /// waits there, and lets go. The button is let go even if a move fails.
    fn drag(from: POINT, to: POINT) {
        send(&[mouse_at(from, MOUSE_EVENT_FLAGS(0))], "drag");
        thread::sleep(Duration::from_millis(50));
        send(&[mouse_at(from, MOUSEEVENTF_LEFTDOWN)], "drag");
        thread::sleep(Duration::from_millis(100));
        const STEPS: i32 = 25;
        let mut moved = true;
        for step in 1..=STEPS {
            let at = POINT {
                x: from.x + (to.x - from.x) * step / STEPS,
                y: from.y + (to.y - from.y) * step / STEPS,
            };
            moved = try_send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))]);
            if !moved {
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        // Long enough at the edge for Snap to show where the window will go.
        thread::sleep(Duration::from_millis(500));
        send(&[mouse_at(to, MOUSEEVENTF_LEFTUP)], "drag");
        if !moved {
            panic!("drag: SendInput refused a move");
        }
    }

    fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if [VK_LWIN, VK_RWIN, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT].contains(&vk) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        }
    }

    /// Presses `keys` in order and lets go of them in reverse, as one batch,
    /// so nothing can stay held down in between.
    fn chord(keys: &[VIRTUAL_KEY]) {
        let mut inputs: Vec<INPUT> = keys.iter().map(|&k| key(k, false)).collect();
        inputs.extend(keys.iter().rev().map(|&k| key(k, true)));
        send(&inputs, "keys");
    }

    /// Lets go of every modifier key and mouse button that is held down and
    /// names them: a scenario must never leave one held.
    fn release_held_input() -> Vec<&'static str> {
        const WATCHED: [(VIRTUAL_KEY, &str); 7] = [
            (VK_LWIN, "Win"),
            (VK_RWIN, "right Win"),
            (VK_SHIFT, "Shift"),
            (VK_CONTROL, "Ctrl"),
            (VK_MENU, "Alt"),
            (VK_LBUTTON, "left mouse button"),
            (VK_RBUTTON, "right mouse button"),
        ];
        let mut held = Vec::new();
        for (vk, name) in WATCHED {
            // SAFETY: plain query; the high bit means "down now".
            if unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0 {
                held.push(name);
                let release = match vk {
                    VK_LBUTTON => mouse(MOUSEEVENTF_LEFTUP),
                    VK_RBUTTON => mouse(MOUSEEVENTF_RIGHTUP),
                    _ => key(vk, true),
                };
                let _ = try_send(&[release]);
            }
        }
        held
    }

    /// A user busy in another window: a click at `point` every few
    /// milliseconds, on a thread of its own, until dropped.
    struct BusyUser {
        stop: Arc<AtomicBool>,
        clicker: Option<JoinHandle<()>>,
    }

    impl BusyUser {
        fn start(point: POINT) -> BusyUser {
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = Arc::clone(&stop);
            let clicker = thread::spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    let _ = try_send(&[
                        mouse_at(point, MOUSEEVENTF_LEFTDOWN),
                        mouse_at(point, MOUSEEVENTF_LEFTUP),
                    ]);
                    thread::sleep(Duration::from_millis(5));
                }
            });
            BusyUser {
                stop,
                clicker: Some(clicker),
            }
        }
    }

    impl Drop for BusyUser {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(clicker) = self.clicker.take() {
                let _ = clicker.join();
            }
        }
    }

    /// Every window that became the foreground window while it ran, in
    /// order: an `EVENT_SYSTEM_FOREGROUND` hook on a thread of its own, so
    /// even a moment in the foreground is seen. One at a time.
    struct ForegroundLog {
        thread: u32,
        pump: Option<JoinHandle<()>>,
    }

    static FOREGROUNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

    unsafe extern "system" fn on_foreground(
        _hook: HWINEVENTHOOK,
        _event: u32,
        hwnd: HWND,
        _object: i32,
        _child: i32,
        _thread: u32,
        _time: u32,
    ) {
        FOREGROUNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(hwnd.0 as isize);
    }

    impl ForegroundLog {
        fn start() -> ForegroundLog {
            FOREGROUNDS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            let (sent, received) = mpsc::channel();
            let pump = thread::spawn(move || {
                // SAFETY: `on_foreground` matches WINEVENTPROC; this thread
                // pumps messages until it is told to quit.
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        None,
                        Some(on_foreground),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    )
                };
                // SAFETY: plain query.
                let _ = sent.send((unsafe { GetCurrentThreadId() }, !hook.is_invalid()));
                pump_messages();
                // SAFETY: the hook this thread set.
                let _ = unsafe { UnhookWinEvent(hook) };
            });
            match received.recv_timeout(TIMEOUT) {
                Ok((thread, true)) => ForegroundLog {
                    thread,
                    pump: Some(pump),
                },
                Ok((_, false)) => panic!("foreground log: SetWinEventHook failed"),
                Err(e) => panic!("foreground log: {e}"),
            }
        }

        /// Stops recording and returns what it saw.
        fn stop(mut self) -> Vec<HWND> {
            self.end();
            std::mem::take(&mut *FOREGROUNDS.lock().unwrap_or_else(PoisonError::into_inner))
                .into_iter()
                .map(|h| HWND(h as *mut _))
                .collect()
        }

        fn end(&mut self) {
            if let Some(pump) = self.pump.take() {
                // SAFETY: posting to a thread of this driver.
                let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
                let _ = pump.join();
            }
        }
    }

    impl Drop for ForegroundLog {
        fn drop(&mut self) {
            self.end();
        }
    }

    // ----------------------------------------------------- scenario checks

    /// How the log names a window: `hwnd=0x…`.
    fn log_id(w: &TestWindow) -> String {
        format!("hwnd={:#x}", w.hwnd().0 as usize)
    }

    /// The log lines starting with `verb` (`enter`, `leave`, `forget`)
    /// about the window logged as `id` (`enter failed …` lines count as
    /// `enter`).
    fn logged(verb: &str, id: &str) -> Vec<String> {
        log_lines()
            .into_iter()
            .filter(|l| l.split(' ').next() == Some(verb) && l.split(' ').any(|t| t == id))
            .collect()
    }

    /// Where a scenario begins: the desktop on screen (home for the windows
    /// it opens) and every desktop, in order.
    struct Start {
        home: GUID,
        desktops: Vec<GUID>,
    }

    impl Start {
        fn now() -> Start {
            Start {
                home: current(),
                desktops: desktops(),
            }
        }
    }

    /// Waits for `w` to have its own desktop: one new desktop, right of
    /// `home`, named after the app, on screen, holding `w` maximized and
    /// focused. `before` lists the desktops just before the maximize.
    fn entered(w: &TestWindow, home: GUID, before: &[GUID]) -> Result<GUID, String> {
        let name = own_desktop_name(&test_app_name());
        wait_for(TIMEOUT, || {
            ensure!(w.is_maximized(), "the window is not maximized");
            let now = desktops();
            let new: Vec<GUID> = now
                .iter()
                .copied()
                .filter(|d| !before.contains(d))
                .collect();
            let [own] = new[..] else {
                return Err(format!("{} new desktops, want 1", new.len()));
            };
            let mut want = before.to_vec();
            let home_at = want.iter().position(|&d| d == home).ok_or("home is gone")?;
            want.insert(home_at + 1, own);
            ensure!(
                now == want,
                "desktops {}, want {} (home {:08X})",
                order(&now),
                order(&want),
                home.data1
            );
            ensure!(
                desktop_of(w.hwnd()) == Some(own),
                "the window is not on its own desktop"
            );
            ensure!(current() == own, "its own desktop is not on screen");
            let named = name_of(own);
            ensure!(
                named == name,
                "own desktop is named {named:?}, want {name:?}"
            );
            ensure!(
                foreground() == w.hwnd(),
                "the window is not focused (foreground: {})",
                foreground_text()
            );
            Ok(own)
        })
        .and_then(|own| keeps_focus(w).map(|()| own))
    }

    /// The focus stays on `w` for a moment: nothing (the shell after a
    /// switch, or wingspan itself) takes it away right after.
    fn keeps_focus(w: &TestWindow) -> Result<(), String> {
        holds(FOCUS_HOLD, || {
            ensure!(
                foreground() == w.hwnd(),
                "the window lost the focus (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
    }

    /// Waits for `w` to be back: restored, on `home`, home on screen, `w`
    /// focused, the desktops exactly `want`, and `w` at `rect` if given.
    fn back_home(
        w: &TestWindow,
        home: GUID,
        want: &[GUID],
        rect: Option<RECT>,
    ) -> Result<(), String> {
        wait_for(TIMEOUT, || {
            ensure!(!w.is_maximized(), "the window is still maximized");
            let now = desktops();
            ensure!(
                now == want,
                "desktops {}, want {}",
                order(&now),
                order(want)
            );
            ensure!(
                desktop_of(w.hwnd()) == Some(home),
                "the window is not on home"
            );
            ensure!(current() == home, "home is not on screen");
            if let Some(rect) = rect {
                let at = w.rect();
                ensure!(at == rect, "the window is at {at:?}, want {rect:?}");
            }
            ensure!(
                foreground() == w.hwnd(),
                "the window is not focused (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
        .and_then(|()| keeps_focus(w))
    }

    /// The end of every scenario that ran wingspan: the desktops are those
    /// it started with, none carries the wingspan marker, home is on screen.
    fn finish(s: &Start) -> Result<(), String> {
        wait_for(TIMEOUT, || at_start(s)).map_err(|e| format!("at the end: {e}"))
    }

    fn at_start(s: &Start) -> Result<(), String> {
        let now = desktops();
        ensure!(
            now == s.desktops,
            "desktops {}, want {}",
            order(&now),
            order(&s.desktops)
        );
        let marked = marked();
        ensure!(
            marked.is_empty(),
            "{} desktops carry the wingspan marker",
            marked.len()
        );
        ensure!(current() == s.home, "home is not on screen");
        Ok(())
    }

    // ------------------------------------------------------------- scenarios

    /// wingspan starts, says it is ready, and quits within a second of being
    /// asked, leaving no process behind.
    fn starts_and_quits(ctx: &Ctx) -> Result<(), String> {
        let s = Start::now();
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
        finish(&s)
    }

    /// A second wingspan exits 0 at once and leaves the first one (and its
    /// log) alone.
    fn second_copy_exits(ctx: &Ctx) -> Result<(), String> {
        let s = Start::now();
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
        finish(&s)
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

    fn maximize_by_api(w: &TestWindow) {
        w.show(SW_MAXIMIZE);
    }

    fn restore_by_api(w: &TestWindow) {
        w.show(SW_RESTORE);
    }

    /// Maximizes a fresh window with `maximize`, expects its own desktop,
    /// restores it with `restore`, and expects it back home (at its old
    /// rectangle if `same_rect`).
    fn round_trip(
        ctx: &Ctx,
        title: &str,
        maximize: fn(&TestWindow),
        restore: fn(&TestWindow),
        same_rect: bool,
    ) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open(title);
        let rect = w.rect();
        maximize(&w);
        entered(&w, s.home, &s.desktops).map_err(|e| format!("after the maximize: {e}"))?;
        restore(&w);
        back_home(&w, s.home, &s.desktops, same_rect.then_some(rect))
            .map_err(|e| format!("after the restore: {e}"))?;
        finish(&s)
    }

    /// A program maximizes its focused window: it gets its own desktop.
    fn maximize_by_api_enters(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open("e2e maximize");
        let rect = w.rect();
        maximize_by_api(&w);
        entered(&w, s.home, &s.desktops)?;
        if let Some(pause) = ctx.task_view {
            chord(&[VK_LWIN, VK_TAB]);
            thread::sleep(pause);
            chord(&[VK_ESCAPE]);
            if !wait_until(TIMEOUT, || foreground() == w.hwnd()) {
                w.activate();
            }
        }
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, Some(rect))
            .map_err(|e| format!("after the restore: {e}"))?;
        finish(&s)
    }

    fn maximize_by_win_up(ctx: &Ctx) -> Result<(), String> {
        round_trip(ctx, "e2e win up", TestWindow::win_up, restore_by_api, true)
    }

    fn maximize_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
        round_trip(
            ctx,
            "e2e title double click",
            TestWindow::double_click_title,
            restore_by_api,
            true,
        )
    }

    fn maximize_by_button_click(ctx: &Ctx) -> Result<(), String> {
        round_trip(
            ctx,
            "e2e button",
            TestWindow::click_maximize_button,
            restore_by_api,
            true,
        )
    }

    /// Dragging moves the window, so it does not come back to its old place.
    fn maximize_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
        round_trip(
            ctx,
            "e2e drag",
            TestWindow::drag_to_top,
            restore_by_api,
            false,
        )
    }

    fn restore_returns_home(ctx: &Ctx) -> Result<(), String> {
        round_trip(ctx, "e2e restore", maximize_by_api, restore_by_api, true)
    }

    fn restore_by_win_down(ctx: &Ctx) -> Result<(), String> {
        round_trip(
            ctx,
            "e2e win down",
            maximize_by_api,
            TestWindow::win_down,
            true,
        )
    }

    fn restore_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
        round_trip(
            ctx,
            "e2e restore double click",
            maximize_by_api,
            TestWindow::double_click_title,
            true,
        )
    }

    fn close_returns_home(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let mut w = TestWindow::open("e2e close");
        maximize_by_api(&w);
        entered(&w, s.home, &s.desktops)?;
        w.close();
        finish(&s)
    }

    /// A hide-to-tray app hides its window instead of closing it.
    fn hide_returns_home(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open("e2e hide");
        maximize_by_api(&w);
        entered(&w, s.home, &s.desktops)?;
        w.hide();
        finish(&s)
    }

    /// Home in the middle of three desktops: the own desktop goes right
    /// after it, and the others keep their order throughout.
    fn own_desktop_is_right_of_home(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let first = current();
        let create = || {
            winvd::create_desktop()
                .and_then(|d| d.get_id())
                .unwrap_or_else(|e| panic!("create desktop: {e:?}"))
        };
        let (middle, last) = (create(), create());
        go_to(middle);
        let s = Start::now();
        ensure!(
            s.desktops == [first, middle, last],
            "set-up: desktops {}",
            order(&s.desktops)
        );

        let w = TestWindow::open("e2e middle");
        ensure!(
            desktop_of(w.hwnd()) == Some(middle),
            "set-up: the window did not open on the middle desktop"
        );
        maximize_by_api(&w);
        // `entered` checks the order: [first, middle, own, last].
        let own = entered(&w, middle, &s.desktops)?;
        let index = |d: GUID| winvd::get_desktop(d).get_index();
        ensure!(
            index(own) == Ok(2) && index(last) == Ok(3),
            "indexes: own {:?}, last {:?}",
            index(own),
            index(last)
        );
        restore_by_api(&w);
        back_home(&w, middle, &s.desktops, None)?;
        finish(&s)
    }

    /// A window that maximizes itself while another program has the
    /// foreground is left alone.
    fn background_maximize_is_ignored(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let a = TestWindow::open("e2e A");
        let b = TestWindow::open_in_process("e2e B");
        ensure!(
            foreground() == b.hwnd(),
            "set-up: B is not in the foreground"
        );

        maximize_by_api(&a);
        ensure!(
            wait_until(TIMEOUT, || a.is_maximized()),
            "set-up: A did not maximize"
        );
        ensure!(
            foreground() != a.hwnd(),
            "set-up: A took the foreground, so this is no background maximize"
        );
        holds(OBSERVE, || {
            at_start(&s)?;
            ensure!(desktop_of(a.hwnd()) == Some(s.home), "A left home");
            Ok(())
        })?;
        ensure!(
            !log_lines().iter().any(|l| l.starts_with("enter")),
            "wingspan logged an enter"
        );
        finish(&s)
    }

    /// Maximizing a tracked window again, or minimizing and un-minimizing
    /// it, makes no second desktop.
    fn already_tracked_is_not_entered_twice(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open("e2e twice");
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops)?;
        let one_extra = || {
            let now = desktops();
            ensure!(
                now.len() == s.desktops.len() + 1,
                "{} desktops, want {}",
                now.len(),
                s.desktops.len() + 1
            );
            ensure!(
                desktop_of(w.hwnd()) == Some(own),
                "the window left its own desktop"
            );
            ensure!(marked() == [own], "marked desktops: {}", order(&marked()));
            Ok(())
        };

        maximize_by_api(&w);
        holds(OBSERVE, one_extra).map_err(|e| format!("after a second maximize: {e}"))?;
        w.minimize();
        ensure!(
            wait_until(TIMEOUT, || w.is_minimized()),
            "the window did not minimize"
        );
        holds(OBSERVE, one_extra).map_err(|e| format!("while minimized: {e}"))?;
        w.restore();
        ensure!(
            wait_until(TIMEOUT, || !w.is_minimized() && w.is_maximized()),
            "the window did not come back maximized"
        );
        holds(OBSERVE, one_extra).map_err(|e| format!("after un-minimizing: {e}"))?;

        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None)?;
        finish(&s)
    }

    /// Maximize and restore back to back, ten times; then, for a run of
    /// delays, a restore while wingspan is still giving the window its own
    /// desktop (the own desktop has appeared). Every time it ends at home
    /// with no extra desktop, and the log shows the enter was under way.
    fn quick_toggle_settles_home(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let at_home = |w: &TestWindow| {
            at_start(&s)?;
            ensure!(!w.is_maximized(), "the window is maximized");
            ensure!(
                desktop_of(w.hwnd()) == Some(s.home),
                "the window is not on home"
            );
            Ok(())
        };

        let w = TestWindow::open("e2e toggle");
        for _ in 0..10 {
            w.maximize();
            w.restore();
        }
        settles(|| at_home(&w)).map_err(|e| format!("after 10 toggles: {e}"))?;

        for delay in [0, 10, 30, 60, 120, 250] {
            let w = TestWindow::open(&format!("e2e toggle {delay}"));
            maximize_by_api(&w);
            ensure!(
                wait_until(TIMEOUT, || desktops().len() > s.desktops.len()),
                "delay {delay}: no own desktop appeared"
            );
            thread::sleep(Duration::from_millis(delay));
            restore_by_api(&w);
            settles(|| at_home(&w))
                .map_err(|e| format!("restored {delay} ms after the own desktop appeared: {e}"))?;
            let id = log_id(&w);
            ensure!(
                !logged("enter", &id).is_empty(),
                "delay {delay}: no enter line for {id}; log: {:?}",
                log_lines()
            );
        }
        finish(&s)
    }

    /// The window closes at various moments while wingspan gives it its own
    /// desktop: nothing is left over and the user ends on home.
    fn close_during_enter_leaves_nothing(ctx: &Ctx) -> Result<(), String> {
        let mut app = App::start(&ctx.app);
        let s = Start::now();
        for delay in [0, 25, 50, 100, 200, 300, 500] {
            let mut w = TestWindow::open(&format!("e2e close {delay}"));
            maximize_by_api(&w);
            thread::sleep(Duration::from_millis(delay));
            w.close();
            settles(|| at_start(&s))
                .map_err(|e| format!("closed {delay} ms after the maximize: {e}"))?;
        }
        let enters = log_lines()
            .into_iter()
            .filter(|l| l.split(' ').next() == Some("enter"))
            .count();
        note(format!("enter lines (done or failed): {enters}"));
        ensure!(enters > 0, "no enter was ever under way: {:?}", log_lines());
        ensure!(app.is_running(), "wingspan stopped");
        finish(&s)
    }

    /// The new desktop disappears at various moments while wingspan sets it
    /// up: the window ends on home, nothing is left over, and the window's
    /// later restore changes nothing.
    fn own_desktop_removed_during_enter(ctx: &Ctx) -> Result<(), String> {
        let mut app = App::start(&ctx.app);
        let s = Start::now();
        let mut outcomes = Vec::new();
        for delay in [0, 10, 30, 60, 120, 250] {
            let w = TestWindow::open(&format!("e2e removed {delay}"));
            maximize_by_api(&w);
            let mut new = None;
            ensure!(
                wait_until(TIMEOUT, || {
                    new = desktops().into_iter().find(|d| !s.desktops.contains(d));
                    new.is_some()
                }),
                "delay {delay}: no own desktop appeared"
            );
            thread::sleep(Duration::from_millis(delay));
            let removed = new.map(|own| winvd::remove_desktop(own, s.home));
            outcomes.push(format!("{delay} ms: {removed:?}"));

            let on_home = || {
                at_start(&s)?;
                ensure!(w.is_visible(), "the window is hidden");
                ensure!(!w.is_minimized(), "the window is minimized");
                ensure!(
                    desktop_of(w.hwnd()) == Some(s.home),
                    "the window is not on home"
                );
                Ok(())
            };
            settles(on_home).map_err(|e| format!("removed {delay} ms after it appeared: {e}"))?;
            restore_by_api(&w);
            ensure!(
                wait_until(TIMEOUT, || !w.is_maximized()),
                "delay {delay}: the window did not restore"
            );
            holds(OBSERVE, on_home)
                .map_err(|e| format!("removed {delay} ms after it appeared, then restored: {e}"))?;
        }
        note(format!("removals: {}", outcomes.join(", ")));
        ensure!(app.is_running(), "wingspan stopped");
        finish(&s)
    }

    /// Someone else removes the own desktop after the enter has finished
    /// (Windows takes the window and the user home): wingspan forgets the
    /// window (rule 6) instead of leaving, so its restore moves nothing.
    fn forget_when_own_desktop_removed(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open("e2e forget");
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops)?;
        winvd::remove_desktop(own, s.home).map_err(|e| format!("remove the own desktop: {e:?}"))?;
        let on_home = || {
            at_start(&s)?;
            ensure!(
                desktop_of(w.hwnd()) == Some(s.home),
                "the window is not on home"
            );
            Ok(())
        };
        wait_for(TIMEOUT, on_home).map_err(|e| format!("after the removal: {e}"))?;

        restore_by_api(&w);
        ensure!(
            wait_until(TIMEOUT, || !w.is_maximized()),
            "the window did not restore"
        );
        let id = log_id(&w);
        wait_for(TIMEOUT, || {
            ensure!(!logged("forget", &id).is_empty(), "no forget line for {id}");
            Ok(())
        })?;
        holds(OBSERVE, || {
            on_home()?;
            let leaves = logged("leave", &id);
            ensure!(leaves.is_empty(), "wingspan left instead: {leaves:?}");
            Ok(())
        })?;
        finish(&s)
    }

    /// Waits for `w` to be restored on `home`, with the desktops exactly
    /// `want`, while the user is left alone: `on_screen` stays on screen
    /// and `focused` keeps the focus, then and for a while after.
    fn sent_home_quietly(
        w: &TestWindow,
        home: GUID,
        want: &[GUID],
        on_screen: GUID,
        focused: HWND,
    ) -> Result<(), String> {
        settles(|| {
            ensure!(!w.is_maximized(), "the window is still maximized");
            let now = desktops();
            ensure!(
                now == want,
                "desktops {}, want {}",
                order(&now),
                order(want)
            );
            ensure!(
                desktop_of(w.hwnd()) == Some(home),
                "the window is not on home"
            );
            ensure!(
                current() == on_screen,
                "the user was taken to another desktop"
            );
            ensure!(
                foreground() == focused,
                "the focus moved (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
    }

    /// Two windows with their own desktops at once, restored in either
    /// order: both end on home with no extra desktop. A window restored
    /// while the user looks at the other one's desktop goes home quietly.
    fn two_windows_either_order(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let home = s.home;
        let a = TestWindow::open("e2e A");

        // A then B maximized; A restored first. B's own desktop goes right
        // of home, so it pushes A's one place right.
        maximize_by_api(&a);
        entered(&a, home, &s.desktops).map_err(|e| format!("A: {e}"))?;
        go_to(home);
        let b = TestWindow::open("e2e B");
        let with_a = desktops();
        maximize_by_api(&b);
        let own_b = entered(&b, home, &with_a).map_err(|e| format!("B: {e}"))?;
        a.show(SW_SHOWNOACTIVATE);
        let only_b = inserted_after(&s.desktops, home, own_b);
        sent_home_quietly(&a, home, &only_b, own_b, b.hwnd())
            .map_err(|e| format!("A restored first: {e}"))?;
        ensure!(
            desktop_of(b.hwnd()) == Some(own_b) && b.is_maximized(),
            "B left its own desktop when A was restored"
        );
        restore_by_api(&b);
        back_home(&b, home, &s.desktops, None).map_err(|e| format!("B restored second: {e}"))?;
        ensure!(desktop_of(a.hwnd()) == Some(home), "A is not on home");

        // Again, B restored first.
        a.activate();
        maximize_by_api(&a);
        let own_a = entered(&a, home, &s.desktops).map_err(|e| format!("A again: {e}"))?;
        go_to(home);
        b.activate();
        let with_a = desktops();
        maximize_by_api(&b);
        entered(&b, home, &with_a).map_err(|e| format!("B again: {e}"))?;
        restore_by_api(&b);
        let only_a = inserted_after(&s.desktops, home, own_a);
        back_home(&b, home, &only_a, None).map_err(|e| format!("B restored first: {e}"))?;
        ensure!(
            desktop_of(a.hwnd()) == Some(own_a) && a.is_maximized(),
            "A left its own desktop when B was restored"
        );
        a.show(SW_SHOWNOACTIVATE);
        sent_home_quietly(&a, home, &s.desktops, home, b.hwnd())
            .map_err(|e| format!("A restored second: {e}"))?;
        ensure!(desktop_of(b.hwnd()) == Some(home), "B is not on home");
        finish(&s)
    }

    /// A tracked window restores itself while the user works in another
    /// window on a third desktop: it goes home and its own desktop goes
    /// away, but the user stays where they are, with their focus.
    fn background_restore_does_not_pull_user(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let a = TestWindow::open("e2e A");
        maximize_by_api(&a);
        let own = entered(&a, s.home, &s.desktops)?;
        let third = winvd::create_desktop()
            .and_then(|d| d.get_id())
            .map_err(|e| format!("create the third desktop: {e:?}"))?;
        go_to(third);
        let c = TestWindow::open_in_process("e2e C");
        ensure!(
            foreground() == c.hwnd() && desktop_of(c.hwnd()) == Some(third),
            "set-up: C is not focused on the third desktop"
        );

        let seen = ForegroundLog::start();
        a.show(SW_SHOWNOACTIVATE);
        let want: Vec<GUID> = desktops().into_iter().filter(|&d| d != own).collect();
        sent_home_quietly(&a, s.home, &want, third, c.hwnd())?;
        let foregrounds = seen.stop();
        ensure!(
            !foregrounds.contains(&a.hwnd()),
            "A was in the foreground for a moment: {foregrounds:?}"
        );
        let id = log_id(&a);
        let leaves = logged("leave", &id);
        let want_line = format!("leave {id} reason=restore visible=false");
        ensure!(
            leaves == [want_line.clone()],
            "leave lines {leaves:?}, want [{want_line:?}]"
        );

        go_to(s.home);
        winvd::remove_desktop(third, s.home)
            .map_err(|e| format!("remove the third desktop: {e:?}"))?;
        finish(&s)
    }

    /// A tracked window restores itself while the user looks at its own
    /// desktop and keeps clicking in W, another program's window pinned to
    /// all desktops. wingspan brings the window home and takes the user
    /// along, but since the user is busy it does not ask for the focus
    /// (even a refused request flashes the window into the foreground): W
    /// keeps it, and wingspan logs that it left the focus to the user.
    fn user_click_during_leave_wins(ctx: &Ctx) -> Result<(), String> {
        let _app = App::start(&ctx.app);
        let s = Start::now();
        let a = TestWindow::open("e2e A");
        let normal = a.rect();
        maximize_by_api(&a);
        entered(&a, s.home, &s.desktops)?;

        let w = TestWindow::open_in_process("e2e W");
        let monitor = w.monitor();
        w.place(monitor.left, monitor.bottom - 400, 150, 300);
        let spot = w.client_middle();
        ensure!(
            spot.x < normal.left,
            "set-up: W's middle ({}, {}) is inside A's restored place {normal:?}",
            spot.x,
            spot.y
        );
        winvd::pin_window(w.hwnd()).map_err(|e| format!("pin W: {e:?}"))?;
        ensure!(
            foreground() == w.hwnd(),
            "set-up: W is not in the foreground"
        );

        a.show(SW_SHOWNOACTIVATE);
        let user = BusyUser::start(spot);
        let id = log_id(&a);
        let left = wait_for(TIMEOUT, || {
            logged("leave", &id)
                .pop()
                .ok_or_else(|| format!("no leave line for {id}"))
        });
        drop(user);
        let left = left?;
        holds(OBSERVE, || {
            ensure!(
                foreground() == w.hwnd(),
                "W lost the focus (foreground: {})",
                foreground_text()
            );
            Ok(())
        })?;
        // Windows itself may put A in front for a moment as it switches
        // desktops (then wingspan finds A already in front); what must
        // never happen is wingspan getting the focus by asking for it.
        let yielded = format!("leave {id} reason=restore visible=true focus=yielded");
        let windows_did = format!("leave {id} reason=restore visible=true");
        ensure!(
            left == yielded || left == windows_did,
            "leave line {left:?}, want {yielded:?} (or, if Windows put A in front itself, {windows_did:?})"
        );
        if left == windows_did {
            note("Windows put A in front during the switch this time");
        }

        winvd::unpin_window(w.hwnd()).map_err(|e| format!("unpin W: {e:?}"))?;
        finish(&s)
    }

    /// `list` with `own` inserted right after `home`.
    fn inserted_after(list: &[GUID], home: GUID, own: GUID) -> Vec<GUID> {
        let mut out = list.to_vec();
        let at = out
            .iter()
            .position(|&d| d == home)
            .map_or(out.len(), |i| i + 1);
        out.insert(at, own);
        out
    }

    /// One maximize and restore leave exactly one `enter` and one `leave`
    /// line for the window in the log, and no failure.
    fn log_tells_the_story(ctx: &Ctx) -> Result<(), String> {
        let mut app = App::start(&ctx.app);
        let s = Start::now();
        let w = TestWindow::open("e2e log");
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops)?;
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None)?;
        finish(&s)?;
        ensure!(app.is_running(), "wingspan stopped");

        let lines = log_lines();
        let id = log_id(&w);
        let (enters, leaves) = (logged("enter", &id), logged("leave", &id));
        ensure!(
            enters.len() == 1 && leaves.len() == 1,
            "{} enter and {} leave lines for {id}; log: {lines:?}",
            enters.len(),
            leaves.len()
        );
        let want = format!(
            "enter {id} app={} home={:?} own={own:?}",
            test_app_name(),
            s.home
        );
        ensure!(
            enters[0] == want,
            "enter line {:?}, want {want:?}",
            enters[0]
        );
        let want = format!("leave {id} reason=restore visible=true");
        ensure!(
            leaves[0] == want,
            "leave line {:?}, want {want:?}",
            leaves[0]
        );
        let enter_at = lines.iter().position(|l| *l == enters[0]);
        let leave_at = lines.iter().position(|l| *l == leaves[0]);
        ensure!(
            enter_at < leave_at,
            "the leave line comes before the enter line"
        );
        let failed: Vec<&String> = lines.iter().filter(|l| l.contains("failed")).collect();
        ensure!(failed.is_empty(), "failures logged: {failed:?}");
        Ok(())
    }
}
