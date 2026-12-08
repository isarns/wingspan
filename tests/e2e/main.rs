//! End-to-end driver: starts the real `wingspan.exe` in a Windows desktop
//! session, opens and drives its own test windows the way a user would, and
//! checks the outcome through the virtual-desktop API.
//!
//! ```text
//! e2e.exe --app C:\ws\wingspan.exe [--only <substring>] [--repeat <n>]
//!         [--env KEY=VALUE]... [--poll-ms <ms>] [--pause-in-task-view <secs>] [--list]
//! ```
//!
//! Prints `PASS <name>` or `FAIL <name>: <reason>` per scenario (indented
//! notes may come before it), then `e2e: <passed> passed, <failed> failed`.
//! `--repeat <n>` runs the chosen scenarios `n` times over, and the lines
//! then name the round (`PASS <name> [3/300]`). `--env KEY=VALUE` (any
//! number of times) sets a variable for every wingspan the driver starts,
//! such as `WINGSPAN_SWITCH=slide`. `--poll-ms <ms>` sets how often the
//! driver looks again while it waits for something (default 10).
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
mod checks;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod scenarios_core;
#[cfg(windows)]
mod scenarios_switches;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
mod driver {
    use std::fs;
    use std::os::windows::io::AsRawHandle;
    use std::panic::{self, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, HWND_MESSAGE, PostMessageW, WM_CLOSE,
    };
    use windows::core::{PCWSTR, w};

    use crate::checks::*;
    use crate::input::*;
    use crate::scenarios_core::*;
    use crate::scenarios_switches::*;
    use crate::windows::*;

    const USAGE: &str = "usage: e2e --app <path-to-wingspan.exe> [--only <substring>] [--repeat <n>] [--env KEY=VALUE]... [--poll-ms <ms>] [--pause-in-task-view <secs>] [--list]";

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
        (
            "late_click_is_never_overridden",
            late_click_is_never_overridden,
        ),
        ("log_tells_the_story", log_tells_the_story),
        ("driver_sees_start_menu", driver_sees_start_menu),
        ("win_held_while_entering", win_held_while_entering),
        ("mouse_moving_while_entering", mouse_moving_while_entering),
        ("restore_by_title_drag", restore_by_title_drag),
        (
            "other_window_on_own_desktop_goes_home",
            other_window_on_own_desktop_goes_home,
        ),
        ("slide_enter_arrives", slide_enter_arrives),
        ("slide_with_win_held_arrives", slide_with_win_held_arrives),
        (
            "slide_with_modifiers_held_arrives",
            slide_with_modifiers_held_arrives,
        ),
        (
            "slide_leave_during_slide_stays_home",
            slide_leave_during_slide_stays_home,
        ),
        (
            "slide_falls_back_when_not_adjacent",
            slide_falls_back_when_not_adjacent,
        ),
        ("leave_by_remove_returns_home", leave_by_remove_returns_home),
        (
            "leave_by_remove_non_adjacent_home",
            leave_by_remove_non_adjacent_home,
        ),
        (
            "move_desktop_index_is_the_new_place",
            move_desktop_index_is_the_new_place,
        ),
        (
            "reorder_is_skipped_after_quick_leave",
            reorder_is_skipped_after_quick_leave,
        ),
        (
            "late_reorder_places_two_windows",
            late_reorder_places_two_windows,
        ),
        (
            "late_reorder_leaves_placed_desktops_alone",
            late_reorder_leaves_placed_desktops_alone,
        ),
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
        repeat: Option<u32>,
        poll: Option<Duration>,
        env: Vec<(String, String)>,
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
                "--repeat" => {
                    let n = value(&mut args, "--repeat", "a count")?;
                    match n.parse() {
                        Ok(n) if n > 0 => options.repeat = Some(n),
                        _ => return Err(format!("--repeat needs a count above 0, not {n:?}")),
                    }
                }
                "--poll-ms" => {
                    let ms = value(&mut args, "--poll-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) if ms > 0 => options.poll = Some(Duration::from_millis(ms)),
                        _ => {
                            return Err(format!(
                                "--poll-ms needs milliseconds above 0, not {ms:?}"
                            ));
                        }
                    }
                }
                "--env" => {
                    let pair = value(&mut args, "--env", "KEY=VALUE")?;
                    match pair.split_once('=') {
                        Some((key, val)) if !key.is_empty() => {
                            options.env.push((key.to_owned(), val.to_owned()));
                        }
                        _ => return Err(format!("--env needs KEY=VALUE, not {pair:?}")),
                    }
                }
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
            if options.only.is_some()
                || options.task_view.is_some()
                || options.repeat.is_some()
                || options.poll.is_some()
                || !options.env.is_empty()
            {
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
        if let Some(poll) = options.poll {
            set_poll_interval(poll);
        }
        *APP_ENV.lock().unwrap_or_else(PoisonError::into_inner) = options.env;
        let rounds = options.repeat.unwrap_or(1);

        let only = options.only;
        let chosen: Vec<_> = SCENARIOS
            .iter()
            .filter(|(name, _)| only.as_deref().is_none_or(|o| name.contains(o)))
            .collect();
        if chosen.is_empty() {
            println!("e2e: no scenario name contains {only:?}");
            return 1;
        }
        let (mut passed, mut failed) = (0usize, 0usize);
        let total = rounds as usize * chosen.len();
        'rounds: for round in 1..=rounds {
            for &&(name, scenario) in &chosen {
                let name = if rounds > 1 {
                    format!("{name} [{round}/{rounds}]")
                } else {
                    name.to_owned()
                };
                match run_one(&ctx, &name, scenario) {
                    Ran::Passed => passed += 1,
                    Ran::Failed => failed += 1,
                    Ran::ShellRestarted => {
                        failed += 1;
                        // Every later scenario would only fail on the
                        // broken shell and hide what happened here.
                        println!(
                            "e2e: stopping: explorer.exe restarted; {} scenarios not run",
                            total - passed - failed
                        );
                        break 'rounds;
                    }
                }
            }
        }
        println!("e2e: {passed} passed, {failed} failed");
        failed as i32
    }

    /// How one scenario went.
    enum Ran {
        Passed,
        Failed,
        /// It failed, and Explorer restarted while it ran.
        ShellRestarted,
    }

    /// Runs one scenario between two resets and prints its line.
    fn run_one(ctx: &Ctx, name: &str, scenario: Scenario) -> Ran {
        let shell = shell_at_start();
        SHELL_RESTART_EXPECTED.store(false, Ordering::Relaxed);
        let outcome = guarded(|| {
            reset();
            scenario(ctx)
        });
        let held = release_held_input();
        let restarted = shell_restarted(shell);
        let shell_restarted = restarted.is_some();
        if shell_restarted || outcome.is_err() {
            // What wingspan did last, for finding out what went wrong (or
            // what Explorer choked on).
            for line in log_tail(20) {
                note(format!("log: {line}"));
            }
        }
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
            println!("PASS {name}");
            Ran::Passed
        } else {
            println!("FAIL {name}: {}", problems.join("; "));
            if shell_restarted {
                Ran::ShellRestarted
            } else {
                Ran::Failed
            }
        }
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
        if left.start_menu {
            problems.push("had to close the Start menu".to_owned());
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
    pub fn note(text: impl AsRef<str>) {
        println!("  {}", text.as_ref());
    }

    /// Waits up to `timeout` for the process to end.
    pub fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle belongs to `child`, which outlives the call.
        unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), millis) };
        child.try_wait().ok().flatten()
    }

    /// Whether a process with this id still runs.
    pub fn process_alive(pid: u32) -> bool {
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
    pub fn end_process(pid: u32, timeout: Duration) {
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

    // ------------------------------------------------------------------ app

    /// `--env`: variables set for every wingspan the driver starts.
    static APP_ENV: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

    /// Starts wingspan.exe without handing it the driver's console handles:
    /// a copy that outlived the driver would otherwise hold the VM job's
    /// output file open and break every later job.
    pub fn launch(path: &Path) -> std::io::Result<Child> {
        launch_with(path, &[])
    }

    /// [`launch`] with `env` set on top of `--env`'s variables.
    fn launch_with(path: &Path, env: &[(&str, &str)]) -> std::io::Result<Child> {
        let given = APP_ENV
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Command::new(path)
            .envs(given)
            .envs(env.iter().copied())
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
            App::start_with(path, &[])
        }

        /// [`App::start`] with `env` set for it, on top of (and over)
        /// `--env`'s variables: for the scenarios of one switch.
        pub fn start_with(path: &Path, env: &[(&str, &str)]) -> App {
            match fs::remove_file(wingspan::log::path()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => panic!("clear the old log: {e}"),
            }
            let child =
                launch_with(path, env).unwrap_or_else(|e| panic!("start {}: {e}", path.display()));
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
}
