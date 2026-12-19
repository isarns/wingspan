//! Life-cycle scenarios: rule 7, rule 8, crash, session end, elevated windows, Explorer away.

use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SW_SHOWNOACTIVATE, SendMessageW, WM_APP, WM_ENDSESSION, WM_QUERYENDSESSION,
};
use windows::core::GUID;
use wingspan::decide::own_desktop_name;
use wingspan::settings::Animation;

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_core::*;
use crate::scenarios_rules::*;
use crate::windows::*;

/// How soon after `WM_CLOSE` wingspan must be gone, rule 8 included.
pub const QUIT_WITHIN: Duration = Duration::from_secs(2);

/// [`QUIT_WITHIN`] after an overlay: times `--patience` under `--animation mac` (slow VM switches).
pub fn quit_within() -> Duration {
    if defaults().animation == Animation::Mac {
        patient(QUIT_WITHIN)
    } else {
        QUIT_WITHIN
    }
}

/// For Explorer to come back once started: taskbar shown and the desktop API answering.
const SHELL_TIMEOUT: Duration = Duration::from_secs(30);

/// wingspan looks every 10 s while it waits for Explorer, then catches up.
const CATCH_UP: Duration = Duration::from_secs(30);

/// The log's desktop API errors for Explorer away or starting (`StepError::shell_away`).
const SHELL_AWAY: [&str; 5] = [
    "ClassNotRegistered",
    "RpcServerNotAvailable",
    "ComObjectNotConnected",
    "0x80004001",
    "0x80010108",
];

/// The log lines that start with `start`.
pub fn lines_starting(start: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with(start))
        .collect()
}

/// Creates a desktop (at the end of the row) named `name`.
fn new_named_desktop(name: &str) -> Result<GUID, String> {
    let desktop = new_desktop()?;
    winvd::get_desktop(desktop)
        .set_name(name)
        .map_err(|e| format!("name a desktop: {e:?}"))?;
    ensure!(
        wait_until(TIMEOUT, || winvd::get_desktop(desktop)
            .get_name()
            .is_ok_and(|n| n == name)),
        "set-up: the new desktop does not read back its name"
    );
    Ok(desktop)
}

/// Desktops as at the start, none marked, home on screen, each window on home and still maximized.
pub fn all_home_maximized(s: &Start, windows: &[(&str, &TestWindow)]) -> Result<(), String> {
    at_start(s)?;
    for (name, w) in windows {
        ensure!(
            desktop_of(w.hwnd()) == Some(s.home),
            "{name} is not on home"
        );
        ensure!(w.is_maximized(), "{name} is no longer maximized");
    }
    Ok(())
}

/// [`all_home_maximized`] after a start: each window filled, as one maximized at the start is.
pub fn all_home_filled(s: &Start, windows: &[(&str, &TestWindow)]) -> Result<(), String> {
    at_start(s)?;
    for (name, w) in windows {
        ensure!(
            desktop_of(w.hwnd()) == Some(s.home),
            "{name} is not on home"
        );
        ensure!(!w.is_maximized(), "{name} is maximized, not filled");
        let (frame, work) = (w.frame(), w.work_area());
        ensure!(
            near(frame, work),
            "{name}'s frame is {frame:?}, want the work area {work:?}"
        );
    }
    Ok(())
}

/// The one leave line for `w`, which must start with `want`.
pub fn one_leave(w: &TestWindow, want: &str) -> Result<String, String> {
    let leaves = logged("leave", &log_id(w));
    ensure!(
        leaves.len() == 1 && leaves[0].starts_with(want),
        "leave lines {leaves:?}, want one starting {want:?}"
    );
    Ok(leaves[0].clone())
}

/// Explorer stopped on purpose while this lives; dropped (a failed scenario), it restarts it.
pub struct ShellDown {
    up: bool,
}

impl ShellDown {
    /// Waits until the taskbar and the desktop API are gone; tells the watchdog it is on purpose.
    pub fn kill() -> Result<ShellDown, String> {
        expect_shell_restart();
        let down = ShellDown { up: false };
        let killed = Command::new("taskkill")
            .args(["/f", "/im", "explorer.exe"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("taskkill explorer.exe: {e}"))?;
        ensure!(killed.success(), "taskkill /f /im explorer.exe: {killed}");
        ensure!(
            wait_until(TIMEOUT, || shell_pid().is_none()
                && on_fresh_thread(|| winvd::get_desktop_count().is_err())),
            "set-up: Explorer's taskbar or the desktop API is still there"
        );
        Ok(down)
    }

    /// Starts Explorer again (see [`start_shell`]).
    pub fn start(mut self) -> Result<ShellBack, String> {
        self.up = true;
        start_shell()
    }
}

impl Drop for ShellDown {
    fn drop(&mut self) {
        if !self.up
            && let Ok(back) = start_shell()
        {
            note(format!("started again after the scenario: {back}"));
        }
    }
}

/// How Explorer came back after [`start_shell`] started it.
pub struct ShellBack {
    /// When it was back (see [`shell_back`]).
    pub at: Instant,
    /// From the start until it was back.
    pub back: Duration,
    /// From then until it had settled (see [`shell_settled`]).
    pub settled: Duration,
}

impl std::fmt::Display for ShellBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Explorer back in {} ms, settled {} ms after that",
            self.back.as_millis(),
            self.settled.as_millis()
        )
    }
}

/// Unless one runs already (Windows may restart it, and a second start would open a folder window).
fn start_shell() -> Result<ShellBack, String> {
    let started = Instant::now();
    if shell_pid().is_none() {
        spawn_shell()?;
    }
    wait_for(SHELL_TIMEOUT, || on_fresh_thread(shell_back))?;
    let at = Instant::now();
    let settled = on_fresh_thread(shell_settled)?;
    Ok(ShellBack {
        at,
        back: at.duration_since(started),
        settled,
    })
}

/// No handle inherited: the shell outlives the driver, and would keep its output file locked.
fn spawn_shell() -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
    use windows::Win32::System::Threading::{
        CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows::core::{PCWSTR, PWSTR};
    let mut command: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let mut windows = [0u16; 261];
    // SAFETY: the buffer's length goes with it; the answer is NUL-terminated when it fits.
    let len = unsafe { GetWindowsDirectoryW(Some(&mut windows)) } as usize;
    // Run in the Windows folder, as at sign-in: else it keeps the driver's working folder in use.
    let folder = if (1..windows.len()).contains(&len) {
        PCWSTR(windows.as_ptr())
    } else {
        PCWSTR::null()
    };
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut started = PROCESS_INFORMATION::default();
    // SAFETY: a writable NUL-terminated command line; both handles it returns are closed here.
    unsafe {
        CreateProcessW(
            PCWSTR::null(),
            PWSTR(command.as_mut_ptr()),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            folder,
            &startup,
            &mut started,
        )
        .map_err(|e| format!("start explorer.exe: {e}"))?;
        let _ = CloseHandle(started.hThread);
        let _ = CloseHandle(started.hProcess);
    }
    Ok(())
}

/// A busy guest's Explorer answers slowly long after its taskbar is back: 30 quick answers needed.
fn shell_settled() -> Result<Duration, String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL,
    };
    use windows::core::{PCWSTR, w};
    let began = Instant::now();
    let mut fast = 0;
    while began.elapsed() < Duration::from_secs(120) {
        let call = Instant::now();
        let api = winvd::get_desktop_count().is_ok() && call.elapsed() < Duration::from_millis(100);
        // SAFETY: plain calls; a missing taskbar just fails.
        let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }
            .ok()
            // SAFETY: a message with no pointers, with a timeout.
            .is_some_and(|tray| unsafe {
                SendMessageTimeoutW(
                    tray,
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    100,
                    None,
                )
                .0 != 0
            });
        fast = if api && taskbar { fast + 1 } else { 0 };
        if fast >= 30 {
            return Ok(began.elapsed());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("Explorer did not settle within 120 s".into())
}

/// For ~200 ms after the API answers, moves fail `WindowNotFound` (VM): wait till it knows all.
fn shell_back() -> Result<(), String> {
    ensure!(shell_pid().is_some(), "no taskbar");
    winvd::get_desktop_count().map_err(|e| format!("desktop API: {e:?}"))?;
    for w in test_windows() {
        winvd::is_pinned_window(w)
            .map_err(|e| format!("test window {:#x}: {e:?}", w.0 as usize))?;
    }
    Ok(())
}

/// Stops Explorer and starts it again (see [`start_shell`]).
pub fn restart_shell() -> Result<ShellBack, String> {
    ShellDown::kill()?.start()
}

/// Rule 7: two marked leftovers with a gap; each goes, the desktop left of it taking its windows.
pub fn startup_sweeps_leftovers(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    ensure!(
        s.desktops == [s.home],
        "set-up: {} desktops, want only home",
        s.desktops.len()
    );
    let name = own_desktop_name("Left over");
    let first = new_named_desktop(&name)?;
    let plain = new_desktop()?;
    let last = new_named_desktop(&name)?;
    let w = TestWindow::open("e2e left over");
    winvd::move_window_to_desktop(last, &w.hwnd())
        .map_err(|e| format!("move the window to the last leftover: {e:?}"))?;
    ensure!(
        wait_until(TIMEOUT, || desktop_of(w.hwnd()) == Some(last)),
        "set-up: the window did not move to the last leftover"
    );
    go_to(first);
    ensure!(
        marked() == [first, last],
        "set-up: marked desktops {}, want the two leftovers",
        order(&marked())
    );

    let _app = App::start(&ctx.app);
    let after = [s.home, plain];
    wait_for(TIMEOUT, || {
        let now = desktops();
        ensure!(
            now == after,
            "desktops {}, want {}",
            order(&now),
            order(&after)
        );
        ensure!(
            current() == s.home,
            "the user is not on home, left of the leftover they were on"
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(plain),
            "the window is not on the plain desktop left of its leftover"
        );
        Ok(())
    })?;
    go_to(plain);
    ensure!(
        wait_until(TIMEOUT, || w.is_visible() && !is_cloaked(w.hwnd())),
        "the window does not show on its new desktop"
    );

    let lines = log_lines();
    let removed: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].starts_with("leftover removed"))
        .collect();
    let ready = lines.iter().position(|l| l.starts_with("ready:"));
    ensure!(
        removed.len() == 2 && removed.iter().all(|&at| Some(at) < ready),
        "want two `leftover removed` lines before `ready:`: {lines:?}"
    );
    ensure!(
        lines.get(ready.unwrap_or(0)).map(String::as_str) == Some("ready: 2 desktops"),
        "ready line {:?}, want \"ready: 2 desktops\"",
        ready.map(|at| &lines[at])
    );
    note(lines[removed[0]].clone());
    go_to(s.home);
    winvd::remove_desktop(plain, s.home).map_err(|e| format!("remove the plain desktop: {e:?}"))?;
    finish(&s)
}

/// Rule 7's second half: minimized at the start, it comes back maximized and is not acted on.
pub fn existing_maximized_is_not_entered(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let w = TestWindow::open("e2e existing maximized");
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize"
    );
    w.minimize();
    ensure!(
        wait_until(TIMEOUT, || w.is_minimized()),
        "set-up: the window did not minimize"
    );
    let _app = App::start(&ctx.app);
    w.restore();
    ensure!(
        wait_until(TIMEOUT, || !w.is_minimized() && w.is_maximized()),
        "set-up: the window did not come back maximized"
    );
    if foreground() != w.hwnd() {
        w.activate();
    }
    let id = log_id(&w);
    holds(OBSERVE, || {
        ensure!(w.is_maximized(), "the window is not maximized");
        let filled = logged("fill", &id);
        ensure!(filled.is_empty(), "wingspan filled it: {filled:?}");
        Ok(())
    })
    .map_err(|e| format!("back from minimized: {e}"))?;
    left_alone(&s, &w, 0).map_err(|e| format!("back from minimized: {e}"))?;
    still_enters(&s, &w)?;
    finish(&s)
}

/// Maximized on another desktop when wingspan starts: filled there; it and the user stay put.
pub fn start_fills_windows_on_other_desktops(ctx: &Ctx) -> Result<(), String> {
    let home = current();
    let other = new_desktop()?;
    go_to(other);
    let w = TestWindow::open_helper(
        "e2e maximized on another desktop",
        &Helper {
            flags: &["--show-maximized"],
            ..Helper::default()
        },
    );
    ensure!(
        w.is_maximized(),
        "set-up: the window did not open maximized"
    );
    ensure!(
        desktop_of(w.hwnd()) == Some(other),
        "set-up: the window did not open on the other desktop"
    );
    go_to(home);
    let s = Start::now();
    ensure!(
        s.desktops == [home, other],
        "set-up: desktops {}, want {}",
        order(&s.desktops),
        order(&[home, other])
    );
    ensure!(
        wait_until(TIMEOUT, || is_cloaked(w.hwnd())),
        "set-up: the window still shows on home"
    );
    let work = w.work_area();
    let _app = App::start(&ctx.app);
    let id = log_id(&w);
    // What tells whether wingspan saw it at all (`maximized at start`) and what it did.
    let story = || {
        let lines: Vec<String> = log_lines()
            .into_iter()
            .filter(|l| l.starts_with("ready:") || l.split(' ').any(|t| t == id))
            .collect();
        format!(
            "; maximized {}, on {:?} (other {:08X}), cloaked {}, frame {:?}, work area {}; log lines: {lines:?}",
            w.is_maximized(),
            desktop_of(w.hwnd()).map(|d| format!("{:08X}", d.data1)),
            other.data1,
            is_cloaked(w.hwnd()),
            frame_of(w.hwnd()).map(rect_text),
            rect_text(work)
        )
    };
    let in_place = || {
        ensure!(!w.is_maximized(), "the window is still maximized");
        let frame = frame_of(w.hwnd()).ok_or("DWM gives no frame for it")?;
        ensure!(
            near(frame, work),
            "the window's frame is {}, want the work area {}",
            rect_text(frame),
            rect_text(work)
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(other),
            "the window left its own desktop"
        );
        Ok(())
    };
    settles(|| {
        in_place()?;
        at_start(&s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let fills = logged("fill", &id);
        ensure!(fills.len() == 1, "fill lines {fills:?}, want one");
        Ok(())
    })
    .map_err(|e| format!("from home: {e}{}", story()))?;
    // Filled as the user will see it there.
    go_to(other);
    wait_for(TIMEOUT, || {
        ensure!(
            w.is_visible() && !is_cloaked(w.hwnd()),
            "the window does not show on its desktop"
        );
        in_place()
    })
    .map_err(|e| format!("on its desktop: {e}{}", story()))?;
    go_to(home);
    finish(&s)
}

pub fn quit_sends_everything_home(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e quit A");
    maximize_by_api(&a);
    entered(&a, s.home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    go_to(s.home);
    let b = TestWindow::open("e2e quit B");
    let with_a = desktops();
    // `open` waited past its opening grace: a maximize by hand, however late wingspan sees it.
    maximize_by_api(&b);
    entered(&b, s.home, &with_a).map_err(|e| format!("B: {e}"))?;

    let pid = app.pid();
    let took = app.quit();
    ensure!(
        took < quit_within(),
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        quit_within().as_millis()
    );
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        all_home_maximized(&s, &[("A", &a), ("B", &b)])?;
        ensure!(
            foreground() == b.hwnd(),
            "B, the window the user was looking at, is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    one_leave(
        &a,
        &format!("leave {} reason=quit visible=false", log_id(&a)),
    )?;
    let line = one_leave(
        &b,
        &format!("leave {} reason=quit visible=true", log_id(&b)),
    )?;
    let lines = log_lines();
    ensure!(
        lines.last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        lines.last()
    );
    note(format!("quit took {} ms; {line}", took.as_millis()));
    finish(&s)
}

pub fn quit_elsewhere_stays_put(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e quit elsewhere A");
    maximize_by_api(&a);
    entered(&a, s.home, &s.desktops)?;
    let third = new_desktop()?;
    go_to(third);
    let c = TestWindow::open_in_process("e2e quit elsewhere C");
    ensure!(
        foreground() == c.hwnd() && desktop_of(c.hwnd()) == Some(third),
        "set-up: C is not focused on the third desktop"
    );

    let took = app.quit();
    ensure!(
        took < quit_within(),
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        quit_within().as_millis()
    );
    let want = [s.home, third];
    settles(|| {
        let now = desktops();
        ensure!(
            now == want,
            "desktops {}, want {}",
            order(&now),
            order(&want)
        );
        ensure!(marked().is_empty(), "a desktop still carries the marker");
        ensure!(
            current() == third,
            "the user was taken off the third desktop"
        );
        ensure!(
            foreground() == c.hwnd(),
            "C lost the focus (foreground: {})",
            foreground_text()
        );
        ensure!(desktop_of(a.hwnd()) == Some(s.home), "A is not on home");
        ensure!(a.is_maximized(), "A is no longer maximized");
        Ok(())
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    one_leave(
        &a,
        &format!("leave {} reason=quit visible=false", log_id(&a)),
    )?;
    go_to(s.home);
    winvd::remove_desktop(third, s.home).map_err(|e| format!("remove the third desktop: {e:?}"))?;
    finish(&s)
}

pub fn kill_then_restart_cleans(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let w = TestWindow::open("e2e killed");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    app.kill();
    holds(OBSERVE, || {
        ensure!(
            marked() == [own],
            "marked desktops {}, want the own desktop, left as it was",
            order(&marked())
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(own) && current() == own,
            "the window or the user left the own desktop"
        );
        Ok(())
    })
    .map_err(|e| format!("after the kill: {e}"))?;

    let _again = App::start(&ctx.app);
    settles(|| all_home_filled(&s, &[("the window", &w)]))
        .map_err(|e| format!("after the next start: {e}"))?;
    let removed = lines_starting("leftover removed");
    ensure!(
        removed.len() == 1 && removed[0].contains(&format!("{own:?}")),
        "leftover lines {removed:?}, want one for the own desktop {own:?}"
    );
    note(&removed[0]);
    still_enters(&s, &w).map_err(|e| format!("after the next start: {e}"))?;
    finish(&s)
}

/// Windows sends these to the hidden top-level window at a sign-out; the driver sends them.
pub fn session_end_cleans_nothing(ctx: &Ctx) -> Result<(), String> {
    /// `lParam` of both messages: the user is signing out.
    const ENDSESSION_LOGOFF: isize = 0x8000_0000;
    let s = Start::now();
    let mut app = App::start(&ctx.app);
    let w = TestWindow::open("e2e session end");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    let window = app_window()
        .filter(|&h| window_pid(h) == app.pid())
        .ok_or("wingspan's window not found")?;
    // SAFETY: plain messages to wingspan's window; no pointers.
    let allowed = unsafe {
        SendMessageW(
            window,
            WM_QUERYENDSESSION,
            WPARAM(0),
            LPARAM(ENDSESSION_LOGOFF),
        )
    };
    ensure!(allowed.0 != 0, "wingspan refused the end of the session");
    // SAFETY: as above.
    unsafe { SendMessageW(window, WM_ENDSESSION, WPARAM(1), LPARAM(ENDSESSION_LOGOFF)) };
    let took = app.ends_within(patient(TIMEOUT)).ok_or_else(|| {
        format!(
            "wingspan still runs {:?} after WM_ENDSESSION",
            patient(TIMEOUT)
        )
    })?;
    ensure!(
        marked() == [own] && desktop_of(w.hwnd()) == Some(own) && current() == own,
        "something was cleaned up: marked {}, window on its own desktop {}, user there {}",
        order(&marked()),
        desktop_of(w.hwnd()) == Some(own),
        current() == own
    );
    let lines = log_lines();
    ensure!(
        lines.iter().any(|l| l.starts_with("session ends"))
            && lines.last().map(String::as_str) == Some("quit")
            && logged("leave", &log_id(&w)).is_empty(),
        "want a `session ends` line, no leave, and `quit` last: {lines:?}"
    );
    note(format!("ended {} ms after WM_ENDSESSION", took.as_millis()));
    let _again = App::start(&ctx.app);
    wait_for(TIMEOUT, || all_home_filled(&s, &[("the window", &w)]))
        .map_err(|e| format!("after the next start: {e}"))?;
    finish(&s)
}

/// Run elevated in the desktop session by the VM harness's scheduled task `ws-elevated`.
const ELEVATED_CMD: &str = r"C:\ws\elevated.cmd";
const ELEVATED_TASK: &str = "ws-elevated";
const ELEVATED_TITLE: &str = "Elevated";

/// Runs `lines` (cmd, `\r\n` after each) as administrator in the desktop session; does not wait.
pub fn run_elevated(lines: &str) -> Result<(), String> {
    fs::write(ELEVATED_CMD, lines).map_err(|e| format!("write {ELEVATED_CMD}: {e}"))?;
    let run = Command::new("schtasks")
        .args(["/run", "/tn", ELEVATED_TASK])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("schtasks: {e}"))?;
    ensure!(
        run.success(),
        "set-up: schtasks /run /tn {ELEVATED_TASK}: {run} (the VM harness must provide the task)"
    );
    Ok(())
}

/// Windows would let wingspan move it; wingspan leaves it alone on purpose, as if excluded.
pub fn elevated_window_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    if let Some(old) = find_test_window(ELEVATED_TITLE) {
        return Err(format!(
            "set-up: an Elevated window from an earlier run is still open ({old:?})"
        ));
    }
    let e2e = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    run_elevated(&format!(
        "start \"\" \"{}\" --window {ELEVATED_TITLE} --maximize-after-ms 3000 --self-activate\r\n",
        e2e.display()
    ))?;
    let hwnd = wait_for(READY_TIMEOUT, || {
        find_test_window(ELEVATED_TITLE).ok_or_else(|| "no Elevated window".to_owned())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    let w = TestWindow::adopt(hwnd, ELEVATED_TITLE, &test_app_name());
    // SAFETY: a message the window ignores; Windows refuses it from a non-elevated program.
    let posted = unsafe { PostMessageW(hwnd, WM_APP + 2, WPARAM(0), LPARAM(0)) };
    ensure!(
        posted.is_err(),
        "set-up: the Elevated window takes messages from the driver: it is not elevated"
    );
    ensure!(
        wait_until(TIMEOUT, || foreground() == hwnd),
        "set-up: the Elevated window did not take the foreground (foreground: {})",
        foreground_text()
    );
    ensure!(
        wait_until(READY_TIMEOUT, || w.is_maximized()),
        "set-up: the Elevated window did not maximize itself"
    );
    let id = log_id(&w);
    let not_entered = || {
        let enters = logged("enter", &id);
        ensure!(
            enters.is_empty(),
            "wingspan tried to enter the elevated window: {enters:?}"
        );
        let failed = lines_starting("enter failed");
        ensure!(failed.is_empty(), "an enter failed: {failed:?}");
        Ok(())
    };
    let skipped = wait_for(TIMEOUT, || {
        not_entered()?;
        logged("skip", &id)
            .pop()
            .ok_or_else(|| format!("no skip line for {id}"))
    })?;
    ensure!(
        skipped.ends_with(" reason=elevated"),
        "the skip line names another reason: {skipped:?}"
    );
    holds(OBSERVE, || {
        not_entered()?;
        at_start(&s)?;
        ensure!(
            desktop_of(hwnd) == Some(s.home),
            "the Elevated window left home"
        );
        ensure!(
            w.is_maximized(),
            "the Elevated window is no longer maximized"
        );
        Ok(())
    })?;
    let skips = logged("skip", &id);
    ensure!(
        skips.len() == 1,
        "want exactly one skip line for {id}: {skips:?}"
    );
    note(skipped);
    ensure!(
        wait_until(SELF_CLOSE_AFTER + TIMEOUT, || find_test_window(
            ELEVATED_TITLE
        )
        .is_none()),
        "the Elevated window did not close itself"
    );
    finish(&s)
}

pub fn explorer_restart_keeps_tracking(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e restart A");
    maximize_by_api(&a);
    let own_a = entered(&a, s.home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    go_to(s.home);
    let b = TestWindow::open("e2e restart B");
    let with_a = desktops();
    maximize_by_api(&b);
    let own_b = entered(&b, s.home, &with_a).map_err(|e| format!("B: {e}"))?;
    let before = desktops();

    let away = restart_shell()?;
    wait_for(TIMEOUT, || {
        let now = desktops();
        ensure!(
            now == before,
            "desktops {}, want {} as before",
            order(&now),
            order(&before)
        );
        ensure!(
            desktop_of(a.hwnd()) == Some(own_a) && desktop_of(b.hwnd()) == Some(own_b),
            "a window is no longer on its own desktop"
        );
        Ok(())
    })
    .map_err(|e| format!("set-up, after the restart: {e}"))?;
    let on_screen = current();
    for w in [&a, &b] {
        let id = log_id(w);
        let let_go: Vec<String> = ["leave", "forget"]
            .iter()
            .flat_map(|verb| logged(verb, &id))
            .collect();
        ensure!(
            let_go.is_empty(),
            "wingspan let go of {id} during the restart: {let_go:?}"
        );
    }

    b.show(SW_SHOWNOACTIVATE);
    a.show(SW_SHOWNOACTIVATE);
    settles(|| {
        at_start(&s)?;
        for (name, w) in [("A", &a), ("B", &b)] {
            ensure!(!w.is_maximized(), "{name} is still maximized");
            ensure!(
                desktop_of(w.hwnd()) == Some(s.home),
                "{name} is not on home"
            );
        }
        Ok(())
    })
    .map_err(|e| format!("after restoring both: {e}"))?;
    for w in [&a, &b] {
        one_leave(w, &format!("leave {} reason=restore", log_id(w)))?;
    }
    note(format!(
        "{away}; on screen after it: {}",
        if on_screen == own_b {
            "B's own desktop"
        } else if on_screen == s.home {
            "home"
        } else {
            "another desktop"
        }
    ));

    a.activate();
    maximize_by_api(&a);
    entered(&a, s.home, &s.desktops).map_err(|e| format!("A, maximized again: {e}"))?;
    restore_by_api(&a);
    back_home(&a, s.home, &s.desktops, None).map_err(|e| format!("A, restored again: {e}"))?;
    finish(&s)
}

pub fn explorer_away_leaves_finish_later(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut a = TestWindow::open("e2e away A");
    maximize_by_api(&a);
    entered(&a, s.home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    go_to(s.home);
    let b = TestWindow::open("e2e away B");
    let with_a = desktops();
    maximize_by_api(&b);
    entered(&b, s.home, &with_a).map_err(|e| format!("B: {e}"))?;
    let (id_a, id_b) = (log_id(&a), log_id(&b));

    let shell = ShellDown::kill()?;
    a.close();
    restore_by_api(&b);
    ensure!(
        wait_until(TIMEOUT, || !b.is_maximized()),
        "set-up: B did not restore"
    );
    let postponed = |id: &str| {
        logged("leave", id)
            .into_iter()
            .find(|l| l.contains(" postponed: "))
            .ok_or_else(|| format!("no postponed leave line for {id}"))
    };
    let lines = wait_for(TIMEOUT, || Ok((postponed(&id_a)?, postponed(&id_b)?)))
        .map_err(|e| format!("while Explorer is away: {e}"))?;
    let back = shell.start()?;
    let caught_up = Instant::now();
    wait_for(CATCH_UP, || {
        at_start(&s)?;
        ensure!(desktop_of(b.hwnd()) == Some(s.home), "B is not on home");
        ensure!(!b.is_maximized(), "B is maximized again");
        Ok(())
    })
    .map_err(|e| format!("after Explorer is back: {e}"))?;
    let took = caught_up.elapsed();
    holds(OBSERVE, || at_start(&s)).map_err(|e| format!("after catching up: {e}"))?;
    // A catch-up as Explorer starts may log another failure (`WindowNotFound`); outcomes count.
    for id in [&id_a, &id_b] {
        let done: Vec<String> = logged("leave", id)
            .into_iter()
            .filter(|l| !l.contains(" postponed: "))
            .collect();
        ensure!(
            done.len() == 1,
            "want one finished leave line for {id}: {:?}",
            logged("leave", id)
        );
        if let Some((_, failed)) = done[0].split_once(" failed: ") {
            ensure!(
                !SHELL_AWAY.iter().any(|error| failed.contains(error)),
                "the leave for {id} finished with Explorer still away: {:?}",
                done[0]
            );
        }
    }
    note(format!(
        "{}; {}; {back}; caught up when looked at {} ms after it settled",
        lines.0,
        lines.1,
        took.as_millis()
    ));
    finish(&s)
}

pub fn starts_while_explorer_is_down(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let shell = ShellDown::kill()?;
    let _app = App::start_idle(&ctx.app);
    let back = shell.start()?;
    let waiting = Instant::now();
    let ready = wait_for(CATCH_UP, || {
        lines_starting("ready:")
            .pop()
            .ok_or_else(|| "no ready line".to_owned())
    })
    .map_err(|e| format!("after Explorer is back: {e}"))?;
    let took = waiting.elapsed();
    let lines = log_lines();
    let idle: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].starts_with("idle:"))
        .collect();
    let readies: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].starts_with("ready:"))
        .collect();
    ensure!(
        idle.len() == 1 && readies.len() == 1 && idle[0] < readies[0],
        "want one `idle:` line, then one `ready:` line: {lines:?}"
    );
    let at = |want: &str| lines.iter().position(|l| l == want);
    let unavailable = at(r#"tray: tooltip "wingspan: virtual desktops unavailable, see log""#);
    let not_installed = lines
        .iter()
        .position(|l| l.starts_with("tray: not installed: "));
    let installed = wait_for(TIMEOUT, || {
        let lines = log_lines();
        let installed: Vec<usize> = (0..lines.len())
            .filter(|&i| lines[i] == "tray: installed")
            .collect();
        match installed[..] {
            [one] => Ok(one),
            _ => Err(format!("want one `tray: installed` line: {lines:?}")),
        }
    })?;
    // Added while idle: the problem picture, then the logo once ready; added later: never a problem.
    let picture = if installed < readies[0] {
        wait_for(TIMEOUT, || {
            let lines = log_lines();
            ensure!(
                lines.get(installed + 1).map(String::as_str) == Some("tray: icon problem"),
                "want `tray: icon problem` straight after `tray: installed`: {lines:?}"
            );
            ensure!(
                lines
                    .iter()
                    .rposition(|l| l == "tray: icon working")
                    .is_some_and(|w| w > readies[0]),
                "want `tray: icon working` after `ready:`: {lines:?}"
            );
            Ok(())
        })?;
        "icon added while idle: problem picture, then the logo once ready"
    } else {
        let problem = lines_starting("tray: icon problem");
        ensure!(
            problem.is_empty(),
            "the icon added once ready showed the problem picture: {:?}",
            log_lines()
        );
        "icon added once ready: no problem picture"
    };
    let lines = log_lines();
    let running = lines
        .iter()
        .rposition(|l| l == r#"tray: tooltip "wingspan""#);
    ensure!(
        unavailable.is_some_and(|u| u < readies[0])
            && not_installed.is_some_and(|n| n < installed)
            && running.is_some_and(|r| r > readies[0] && Some(r) > unavailable),
        "want the tooltip unavailable while idle, then plain once ready, and the icon added once the taskbar is back: {lines:?}"
    );
    note(format!(
        "{}; {back}; `{ready}` seen {} ms after it settled; {picture}",
        lines[idle[0]],
        took.as_millis()
    ));
    let w = TestWindow::open("e2e after idle");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)?;
    finish(&s)
}

pub fn quit_while_idle_is_clean(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let shell = ShellDown::kill()?;
    let app = App::start_idle(&ctx.app);
    let pid = app.pid();
    let took = app.quit();
    ensure!(
        took < QUIT_WITHIN,
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        QUIT_WITHIN.as_millis()
    );
    ensure!(!process_alive(pid), "process {pid} still exists");
    let lines = log_lines();
    ensure!(
        lines.len() == 6
            && lines[0].ends_with(" started")
            && lines[1].starts_with("idle:")
            && lines[2] == r#"tray: tooltip "wingspan: virtual desktops unavailable, see log""#
            && lines[3].starts_with("tray: not installed: ")
            && lines[4] == "quit: wingspan's window is gone"
            && lines[5] == "quit",
        "want `started`, `idle: …`, the tray's two lines, the window gone, `quit` and nothing else: {lines:?}"
    );
    note(shell.start()?.to_string());
    finish(&s)
}
