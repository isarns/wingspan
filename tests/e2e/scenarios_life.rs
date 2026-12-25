//! Life-cycle scenarios: old desktops folded in (ruling 8), rule 8, crash, session end, elevated windows, Explorer away.

use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    IDCANCEL, IDOK, PostMessageW, SendMessageW, WM_APP, WM_COMMAND, WM_ENDSESSION,
    WM_QUERYENDSESSION,
};
use windows::core::GUID;
use wingspan::ask::{CONTINUE, FOLD_QUESTION, QUIT};
use wingspan::cloak::Shell;
use wingspan::decide::{FILL_SETTLE, own_desktop_name};
use wingspan::explorer;
use wingspan::layout::{Entry, Hidden};
use wingspan::settings::Animation;

use crate::checks::*;
use crate::driver::*;
use crate::input::{move_to, win_ctrl};
use crate::scenarios_autostart::{button, click_button, question_of, question_text, window_text};
use crate::scenarios_core::*;
use crate::scenarios_gates::{centre, with_a_limit};
use crate::scenarios_rules::*;
use crate::scenarios_screens::minimized;
use crate::scenarios_tray::{ICON_BACK, close_menu, icon_back, logs, open_menu};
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

/// The log lines that start with `start`.
pub fn lines_starting(start: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with(start))
        .collect()
}

/// How many windows the next start's replay must show: the journal's hidden entries, by their own pid, still hidden; a full-screen entry is maximized back, so it does not count.
pub fn to_show(listed: &[Entry]) -> usize {
    listed
        .iter()
        .filter(|e| {
            let hwnd = HWND(e.hwnd as *mut _);
            window_pid(hwnd) == e.pid
                && match e.hidden {
                    Some(Hidden::Cloak) => hidden_by_shell(hwnd),
                    Some(Hidden::Minimize) => true,
                    None => false,
                }
        })
        .count()
}

/// The one `start: journal: <n> shown` line, and its `n`.
pub fn journal_shown() -> Result<(String, usize), String> {
    let replayed = lines_starting("start: journal: ");
    let [line] = &replayed[..] else {
        return Err(format!(
            "want one `start: journal: <n> shown` line: {:?}",
            log_lines()
        ));
    };
    let n = line
        .strip_prefix("start: journal: ")
        .and_then(|rest| rest.strip_suffix(" shown"))
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("want `start: journal: <n> shown`: {line:?}"))?;
    Ok((line.clone(), n))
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

/// As at the start, each window shown and maximized, restoring to `old` (its rect before full screen).
pub fn shown_maximized(s: &Start, windows: &[(&str, &TestWindow, RECT)]) -> Result<(), String> {
    at_start(s)?;
    for (name, w, old) in windows {
        ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
        ensure!(w.is_maximized(), "{name} is not maximized");
        let normal = w.normal_rect();
        ensure!(
            near(normal, *old),
            "{name} restores to {normal:?}, want {old:?} as before full screen"
        );
    }
    Ok(())
}

/// The last `show all: <why>: <n> shown, <m> maximized` line.
pub fn show_all_line(why: &str) -> Result<String, String> {
    let start = format!("show all: {why}: ");
    lines_starting(&start)
        .pop()
        .ok_or_else(|| format!("no `{start}…` line: {:?}", log_lines()))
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
        let pid = shell_pid().ok_or("set-up: no taskbar, so no Explorer to stop")?;
        let killed = Command::new("taskkill")
            .args(["/f", "/pid", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("taskkill Explorer: {e}"))?;
        ensure!(
            killed.success(),
            "taskkill /f /pid {pid} (Explorer): {killed}"
        );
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

/// Moves `w` to `desktop` with winvd and waits till Windows says it is there.
fn move_to_desktop(w: &TestWindow, desktop: GUID) -> Result<(), String> {
    winvd::move_window_to_desktop(desktop, &w.hwnd())
        .map_err(|e| format!("set-up: move {}: {e:?}", named(w.hwnd())))?;
    ensure!(
        wait_until(TIMEOUT, || desktop_of(w.hwnd()) == Some(desktop)),
        "set-up: {} did not move to the other desktop",
        named(w.hwnd())
    );
    Ok(())
}

/// The screen's last `spaces:` line, if it lists `n` normal spaces with the first shown.
fn normal_spaces(device: &str, n: usize) -> Result<Strip, String> {
    let strip = strip_of(device).ok_or_else(|| format!("no `spaces: {device}` line"))?;
    ensure!(
        strip.spaces.len() == n
            && strip.spaces.iter().all(|&(_, full)| !full)
            && strip.shown == strip.spaces[0].0,
        "the last `spaces: {device}` line says {strip:?}, want {n} normal spaces, the first shown"
    );
    Ok(strip)
}

/// The slide focused `w` (the top window of the space it showed).
fn focused(w: &TestWindow, name: &str) -> Result<(), String> {
    ensure!(
        foreground() == w.hwnd(),
        "{name} is not focused (foreground: {})",
        foreground_text()
    );
    Ok(())
}

/// `line` is logged before `ready:`.
fn before_ready(line: &str) -> Result<(), String> {
    let lines = log_lines();
    let ready = lines.iter().position(|l| l.starts_with("ready:"));
    let at = lines.iter().position(|l| l == line);
    ensure!(
        at.is_some() && at < ready,
        "want {line:?} before `ready:`: {lines:?}"
    );
    Ok(())
}

/// wingspan `pid`'s question about old desktops, if it shows with its own words on the buttons.
fn fold_question_of(pid: u32) -> Option<HWND> {
    question_of(pid).filter(|&dialog| {
        [(IDOK, CONTINUE), (IDCANCEL, QUIT)]
            .iter()
            .all(|&(id, name)| button(dialog, id.0).map(window_text).as_deref() == Some(name))
    })
}

/// Presses Continue, by message: the scenarios with old desktops are about what comes after.
pub fn continue_if_asked(pid: u32) {
    if let Some(dialog) = fold_question_of(pid) {
        // SAFETY: a message with no pointers; a stale handle just fails.
        let _ = unsafe { PostMessageW(dialog, WM_COMMAND, WPARAM(IDOK.0 as usize), LPARAM(0)) };
    }
}

/// A window on a desktop named by the user, and wingspan started: its question, with nothing touched meanwhile.
fn asked_about_a_named_desktop(ctx: &Ctx) -> Result<(App, TestWindow, GUID, HWND), String> {
    let s = Start::now();
    let w = TestWindow::open("e2e asked first");
    let yours = new_named_desktop("Work")?;
    move_to_desktop(&w, yours)?;
    fresh_folders(Some(&default_settings()));
    let app = App::launch_here(&ctx.app, &[]);
    let dialog = wait_for(READY_TIMEOUT, || {
        fold_question_of(app.pid()).ok_or_else(|| "no question about the desktops".to_owned())
    })?;
    shoot("question");
    let said = question_text(dialog);
    ensure!(said == FOLD_QUESTION, "the question says {said:?}");
    holds(Duration::from_secs(3), || {
        ensure!(
            desktops() == [s.desktop, yours] && desktop_of(w.hwnd()) == Some(yours),
            "a desktop or its window went before the answer"
        );
        let lines = log_lines();
        ensure!(
            !lines
                .iter()
                .any(|l| l.starts_with("ready:") || l.starts_with("migrate:")),
            "it went on before the answer: {lines:?}"
        );
        Ok(())
    })?;
    Ok((app, w, yours, dialog))
}

/// Quit: wingspan ends by itself; the desktop, its name and its window are as they were.
pub fn startup_asks_and_quit_keeps_desktops(ctx: &Ctx) -> Result<(), String> {
    let (mut app, w, yours, dialog) = asked_about_a_named_desktop(ctx)?;
    click_button(dialog, IDCANCEL.0, QUIT)?;
    app.ends_within(quit_within())
        .ok_or("wingspan still runs after Quit")?;
    logs("desktops: quit")?;
    ensure!(desktops().contains(&yours), "the desktop is gone");
    let name = winvd::get_desktop(yours).get_name();
    ensure!(name.as_deref() == Ok("Work"), "it is named {name:?}");
    ensure!(
        desktop_of(w.hwnd()) == Some(yours),
        "the window left its desktop"
    );
    let lines = log_lines();
    ensure!(
        lines.last().map(String::as_str) == Some("quit")
            && !lines.iter().any(|l| l.starts_with("migrate:")),
        "want no `migrate:` line, and `quit` last: {lines:?}"
    );
    Ok(())
}

/// Continue, clicked as a user does: the desktop becomes a space, its window kept.
pub fn startup_asks_and_continue_folds(ctx: &Ctx) -> Result<(), String> {
    let (mut app, w, _, dialog) = asked_about_a_named_desktop(ctx)?;
    click_button(dialog, IDOK.0, CONTINUE)?;
    app.ready();
    logs("desktops: continue")?;
    before_ready("migrate: removed 1 desktops")?;
    one_desktop()?;
    ensure!(hidden_by_shell(w.hwnd()), "the window is not on a space");
    app.quit();
    ensure!(
        wait_until(TIMEOUT, || !hidden_by_shell(w.hwnd())),
        "the window is still hidden after Quit"
    );
    Ok(())
}

/// Ruling 8: a marked desktop holding one maximized window becomes its full-screen space right of home.
pub fn startup_migrates_marked_desktops(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let primary = primary_screen();
    let n = TestWindow::open("e2e migrate N");
    let m = TestWindow::open("e2e migrate M");
    let old = m.frame();
    maximize_by_api(&m);
    ensure!(
        wait_until(TIMEOUT, || m.is_maximized()),
        "set-up: M did not maximize"
    );
    let own = new_named_desktop(&own_desktop_name("Full screen"))?;
    move_to_desktop(&m, own)?;
    ensure!(
        marked() == [own] && desktops() == [s.desktop, own],
        "set-up: desktops {}, marked {}, want home and one marked",
        order(&desktops()),
        order(&marked())
    );

    let _app = App::start(&ctx.app);
    let strip = wait_for(TIMEOUT, || {
        one_desktop()?;
        ensure!(current() == s.desktop, "home is not on screen");
        ensure!(
            desktop_of(m.hwnd()) == Some(s.desktop),
            "M is not on the one Windows desktop"
        );
        ensure!(hidden_by_shell(m.hwnd()), "M is not cloaked");
        ensure!(!m.is_maximized(), "M is maximized, not full screen");
        let (frame, screen) = (m.frame(), m.monitor());
        ensure!(
            covers(frame, screen),
            "M's frame {frame:?} does not cover its screen {screen:?}"
        );
        ensure!(!is_cloaked(n.hwnd()), "N is cloaked");
        let strip = strip_of(&primary.device)
            .ok_or_else(|| format!("no `spaces: {}` line", primary.device))?;
        ensure!(
            matches!(strip.spaces[..], [(home, false), (_, true)] if strip.shown == home),
            "the last `spaces: {}` line says {strip:?}, want home shown and a full-screen space right of it",
            primary.device
        );
        Ok(strip)
    })
    .map_err(|e| format!("after the start: {e}"))?;
    let full = strip.spaces[1].0;
    before_ready(&format!(
        "migrate: desktop 2 (wingspan) -> {} space {full}",
        primary.device
    ))?;
    before_ready("migrate: removed 1 desktops")?;
    let ready = log_lines().into_iter().find(|l| l.starts_with("ready:"));
    ensure!(
        ready.as_deref() == Some("ready: 1 desktops"),
        "ready line {ready:?}, want \"ready: 1 desktops\""
    );

    move_to(centre(primary.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        let now = strip_of(&primary.device);
        ensure!(
            now.as_ref().is_some_and(|x| x.shown == full),
            "the last `spaces: {}` line says {now:?}, want space {full} shown",
            primary.device
        );
        ensure!(!is_cloaked(m.hwnd()), "M is cloaked");
        ensure!(!m.is_maximized(), "M is maximized");
        ensure!(
            covers(m.frame(), m.monitor()),
            "M does not cover its screen"
        );
        ensure!(hidden_by_shell(n.hwnd()), "N is not cloaked");
        ensure!(
            foreground() == m.hwnd(),
            "M is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("Win+Ctrl+Right: {e}"))?;
    m.click_maximize_button();
    let line = left_full_screen(&m, old).map_err(|e| format!("M's maximize button: {e}"))?;
    note(line);
    finish(&s)
}

/// Ruling 8: a plain desktop becomes a normal space on every screen, each window on its own screen's.
pub fn startup_migrates_your_desktops(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let primary = primary_screen();
    let h = TestWindow::open("e2e migrate home");
    let lh = TestWindow::open("e2e migrate left home");
    let left = on_left_screen(&lh)?;
    let mut y = TestWindow::open("e2e migrate Y");
    let mut z = TestWindow::open("e2e migrate Z");
    on_left_screen(&z)?;
    let yours = new_desktop()?;
    move_to_desktop(&y, yours)?;
    move_to_desktop(&z, yours)?;
    ensure!(marked().is_empty(), "set-up: a desktop carries the marker");

    let _app = App::start(&ctx.app);
    let (on_primary, on_left) = wait_for(TIMEOUT, || {
        one_desktop()?;
        for (name, w) in [("Y", &y), ("Z", &z)] {
            ensure!(
                desktop_of(w.hwnd()) == Some(s.desktop),
                "{name} is not on the one Windows desktop"
            );
            ensure!(hidden_by_shell(w.hwnd()), "{name} is not cloaked");
        }
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        ensure!(!is_cloaked(lh.hwnd()), "the left home window is cloaked");
        Ok((
            normal_spaces(&primary.device, 2)?,
            normal_spaces(&left.device, 2)?,
        ))
    })
    .map_err(|e| format!("after the start: {e}"))?;
    let (y_space, z_space) = (on_primary.spaces[1].0, on_left.spaces[1].0);
    before_ready(&format!(
        "migrate: desktop 2 (yours) -> {} space {y_space}",
        primary.device
    ))?;
    before_ready(&format!(
        "migrate: desktop 2 (yours) -> {} space {z_space}",
        left.device
    ))?;
    before_ready("migrate: removed 1 desktops")?;

    move_to(centre(primary.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        let now = (strip_of(&primary.device), strip_of(&left.device));
        ensure!(
            now.0.as_ref().is_some_and(|x| x.shown == y_space)
                && now.1.as_ref().is_some_and(|x| x.shown == on_left.shown),
            "the last `spaces:` lines say {now:?}, want space {y_space} shown on the primary only"
        );
        ensure!(!is_cloaked(y.hwnd()), "Y is cloaked");
        ensure!(hidden_by_shell(z.hwnd()), "Z is not cloaked");
        ensure!(hidden_by_shell(h.hwnd()), "the home window is not cloaked");
        ensure!(!is_cloaked(lh.hwnd()), "the left home window is cloaked");
        focused(&y, "Y")
    })
    .map_err(|e| format!("Win+Ctrl+Right on the primary: {e}"))?;
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        ensure!(hidden_by_shell(y.hwnd()), "Y is not cloaked");
        focused(&h, "the home window")
    })
    .map_err(|e| format!("Win+Ctrl+Left back home: {e}"))?;
    move_to(centre(left.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        let now = (strip_of(&primary.device), strip_of(&left.device));
        ensure!(
            now.0.as_ref().is_some_and(|x| x.shown == on_primary.shown)
                && now.1.as_ref().is_some_and(|x| x.shown == z_space),
            "the last `spaces:` lines say {now:?}, want space {z_space} shown on the left screen only"
        );
        ensure!(!is_cloaked(z.hwnd()), "Z is cloaked");
        ensure!(hidden_by_shell(y.hwnd()), "Y is not cloaked");
        ensure!(
            hidden_by_shell(lh.hwnd()),
            "the left home window is not cloaked"
        );
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        focused(&z, "Z")
    })
    .map_err(|e| format!("Win+Ctrl+Right on the left screen: {e}"))?;
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(lh.hwnd()), "the left home window is cloaked");
        ensure!(hidden_by_shell(z.hwnd()), "Z is not cloaked");
        focused(&lh, "the left home window")
    })
    .map_err(|e| format!("Win+Ctrl+Left back on the left screen: {e}"))?;
    y.close();
    z.close();
    finish(&s)
}

/// P25 (M7.1's intent on spaces): a maximized window folded in from a plain desktop is filled on its hidden space.
pub fn start_fills_windows_on_other_desktops(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let other = new_desktop()?;
    go_to(other);
    let mut w = TestWindow::open_helper(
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
    go_to(s.desktop);
    ensure!(
        wait_until(TIMEOUT, || is_cloaked(w.hwnd())),
        "set-up: the window still shows on home"
    );
    let (work, screen) = (
        w.work_area(),
        screen_of(w.hwnd()).ok_or("set-up: no screen")?,
    );
    let _app = App::start(&ctx.app);
    let id = log_id(&w);
    let story = || {
        let lines: Vec<String> = log_lines()
            .into_iter()
            .filter(|l| {
                l.starts_with("ready:")
                    || l.starts_with("migrate:")
                    || l.split(' ').any(|t| t == id)
            })
            .collect();
        format!(
            "; maximized {}, cloaked {}, frame {:?}, work area {}; log lines: {lines:?}",
            w.is_maximized(),
            is_cloaked(w.hwnd()),
            frame_of(w.hwnd()).map(rect_text),
            rect_text(work)
        )
    };
    let filled = || {
        ensure!(!w.is_maximized(), "the window is still maximized");
        let frame = frame_of(w.hwnd()).ok_or("DWM gives no frame for it")?;
        ensure!(
            near(frame, work),
            "the window's frame is {}, want the work area {}",
            rect_text(frame),
            rect_text(work)
        );
        Ok(())
    };
    let strip = settles(|| {
        one_desktop()?;
        ensure!(current() == s.desktop, "home is not on screen");
        filled()?;
        ensure!(hidden_by_shell(w.hwnd()), "the window shows on home");
        let strip = normal_spaces(&screen.device, 2)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let fills = logged("fill", &id);
        ensure!(fills.len() == 1, "fill lines {fills:?}, want one");
        Ok(strip)
    })
    .map_err(|e| format!("from home: {e}{}", story()))?;
    let space = strip.spaces[1].0;
    move_to(centre(screen.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        let now = strip_of(&screen.device);
        ensure!(
            now.as_ref().is_some_and(|x| x.shown == space),
            "the last `spaces: {}` line says {now:?}, want space {space} shown",
            screen.device
        );
        ensure!(
            w.is_visible() && !is_cloaked(w.hwnd()),
            "the window does not show on its space"
        );
        focused(&w, "the window")?;
        filled()
    })
    .map_err(|e| format!("on its space: {e}{}", story()))?;
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        let now = strip_of(&screen.device);
        ensure!(
            now.as_ref().is_some_and(|x| x.shown == strip.shown),
            "the last `spaces: {}` line says {now:?}, want home shown",
            screen.device
        );
        Ok(())
    })
    .map_err(|e| format!("back home: {e}"))?;
    w.close();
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

/// Quit shows every window; each full-screen one is maximized again, restoring to its old place.
pub fn quit_shows_every_window(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e quit home");
    let a = TestWindow::open("e2e quit A");
    let a_old = a.rect();
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("A: {e}"))?;
    // B opens on A's space (a dialog's frame: M9 leaves it there), past its opening grace: a maximize by hand.
    let b = TestWindow::open_dialog("e2e quit B");
    let b_old = b.rect();
    maximize_by_api(&b);
    full_screen(&b).map_err(|e| format!("B: {e}"))?;
    let listed = journal();
    ensure!(
        listed.iter().any(|e| e.hwnd == h.hwnd().0 as isize),
        "the journal does not list the home window: {listed:?}"
    );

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
        shown_maximized(&s, &[("A", &a, a_old), ("B", &b, b_old)])?;
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        ensure!(
            foreground() == b.hwnd(),
            "B, the window the user was looking at, is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    let shown = show_all_line("quit")?;
    let lines = log_lines();
    ensure!(
        lines.last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        lines.last()
    );
    note(format!("quit took {} ms; {shown}", took.as_millis()));
    finish(&s)
}

/// Quit from a full-screen space with another window on it: all shown, the focus kept.
pub fn quit_from_full_screen_space(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e quit elsewhere home");
    let a = TestWindow::open("e2e quit elsewhere A");
    let a_old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    // A dialog's frame: M9 leaves it on A's space.
    let c = TestWindow::open_helper(
        "e2e quit elsewhere C",
        &Helper {
            flags: &["--kind", "dialog"],
            ..Helper::default()
        },
    );
    ensure!(
        foreground() == c.hwnd() && !is_cloaked(c.hwnd()),
        "set-up: C is not focused on A's space"
    );
    let c_frame = c.frame();

    let took = app.quit();
    ensure!(
        took < quit_within(),
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        quit_within().as_millis()
    );
    settles(|| {
        shown_maximized(&s, &[("A", &a, a_old)])?;
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        ensure!(
            !c.is_maximized() && near(c.frame(), c_frame),
            "C moved or changed (frame {:?}, want {c_frame:?})",
            c.frame()
        );
        ensure!(
            foreground() == c.hwnd(),
            "C lost the focus (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    finish(&s)
}

/// Maximized back from a full screen, restoring to `old` (its window rect before full screen).
pub fn maximized_back(name: &str, w: &TestWindow, old: RECT) -> Result<(), String> {
    ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
    ensure!(
        w.is_maximized(),
        "{name} is not maximized (frame {:?})",
        w.frame()
    );
    let normal = w.normal_rect();
    ensure!(
        near(normal, old),
        "{name} restores to {normal:?}, want {old:?} as before full screen"
    );
    Ok(())
}

/// Back from a full screen after another process's start: [`maximized_back`], or filled by rule 7.
pub fn back_from_full(name: &str, w: &TestWindow, old: RECT) -> Result<&'static str, String> {
    ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
    if w.is_maximized() {
        maximized_back(name, w, old)?;
        return Ok("maximized");
    }
    let (frame, work) = (w.frame(), w.work_area());
    ensure!(
        near(frame, work),
        "{name} is neither maximized nor filled: frame {frame:?}, work area {work:?}"
    );
    Ok("filled")
}

/// Killed, wingspan leaves windows cloaked; its next start reads the journal and shows them all.
pub fn kill_then_restart_shows_every_window(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    // No keeper: it would show them before the next start.
    set_no_keeper(true);
    let app = App::start(&ctx.app);
    let h = TestWindow::open("e2e killed home");
    let w = TestWindow::open("e2e killed");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    app.kill();
    holds(OBSERVE, || {
        ensure!(hidden_by_shell(h.hwnd()), "the home window was shown");
        Ok(())
    })
    .map_err(|e| format!("after the kill: {e}"))?;
    let listed = journal();
    let home_entry = listed.iter().find(|e| e.hwnd == h.hwnd().0 as isize);
    let full_entry = listed.iter().find(|e| e.hwnd == w.hwnd().0 as isize);
    ensure!(
        home_entry.is_some_and(|e| e.hidden == Some(Hidden::Cloak))
            && full_entry.is_some_and(|e| e.full.is_some()),
        "the journal does not list the home window cloaked and the window full screen: {listed:?}"
    );
    let want = to_show(&listed);

    // The same folders: the journal is in the killed wingspan's LOCALAPPDATA.
    let _again = App::start_again(&ctx.app);
    // Ruling P14: the replay maximizes it back and rule 7 leaves it so; never filled.
    settles(|| {
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        maximized_back("the window", &w, old)
    })
    .and_then(|()| wait_for(LET_GO, || at_start(&s)))
    .map_err(|e| format!("after the next start: {e}"))?;
    let (line, shown) = journal_shown()?;
    ensure!(
        shown == want,
        "`{line}`, want {want} shown: the journal's windows still cloaked at the kill ({listed:?})"
    );
    note(line);
    still_enters(&s, &w).map_err(|e| format!("after the next start: {e}"))?;
    finish(&s)
}

/// Run elevated in the desktop session by the VM harness's scheduled task `ws-elevated`.
const ELEVATED_CMD: &str = r"C:\ws\elevated.cmd";
const ELEVATED_TASK: &str = "ws-elevated";
pub const ELEVATED_TITLE: &str = "Elevated";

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
        ensure!(!is_cloaked(hwnd), "the Elevated window is cloaked");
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
            let next = lines[installed..]
                .iter()
                .skip(1)
                .find(|l| l.starts_with("tray: "));
            ensure!(
                next.map(String::as_str) == Some("tray: icon problem"),
                "want `tray: icon problem` next from the tray after `tray: installed`: {lines:?}"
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

pub fn quit_while_idle_is_clean(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let shell = ShellDown::kill()?;
    let app = App::start_idle(&ctx.app);
    let pid = app.pid();
    ensure!(
        wait_until(TIMEOUT, || !lines_starting("tray: not installed: ")
            .is_empty()),
        "no `tray: not installed: …` line: {:?}",
        log_lines()
    );
    let took = app.quit();
    ensure!(
        took < QUIT_WITHIN,
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        QUIT_WITHIN.as_millis()
    );
    ensure!(!process_alive(pid), "process {pid} still exists");
    let all = log_lines();
    let keepers = all
        .iter()
        .filter(|l| l.starts_with("keeper: started (pid "))
        .count();
    ensure!(keepers == 1, "want one `keeper: started` line: {all:?}");
    let lines: Vec<&String> = all.iter().filter(|l| !l.starts_with("keeper: ")).collect();
    ensure!(
        lines.len() == 6
            && lines[0].ends_with(" started")
            && lines[1].starts_with("idle:")
            && lines[2] == r#"tray: tooltip "wingspan: virtual desktops unavailable, see log""#
            && lines[3].starts_with("tray: not installed: ")
            && lines[4] == "quit: wingspan's window is gone"
            && lines[5] == "quit",
        "want `started`, `idle: …`, the tray's two lines, the window gone, `quit` and nothing else (the keeper's line aside): {lines:?}"
    );
    note(shell.start()?.to_string());
    finish(&s)
}

/// How long wingspan's thread may be held up at a time while Explorer hangs.
const HELD_UP: Duration = Duration::from_secs(4);

/// Every thread of the shell's Explorer paused; it goes on when this is dropped.
pub fn hang_explorer() -> Result<Suspended, String> {
    Suspended::process(shell_pid().ok_or("set-up: no taskbar")?)
}

/// Whether wingspan's thread handles a message at once.
fn answers(window: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL};
    // SAFETY: a message with no pointers, with a timeout.
    unsafe {
        SendMessageTimeoutW(
            window,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            100,
            None,
        )
    }
    .0 != 0
}

/// It says it is idle and answers while Explorer hangs; then it is ready and has its icon.
pub fn starts_while_explorer_hangs(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let paused = hang_explorer()?;
    let app = App::start_idle(&ctx.app);
    let window = app.window()?;
    let answered = wait_until(HELD_UP, || answers(window));
    let hung = paused.resume()?;
    ensure!(
        answered,
        "wingspan did not answer while Explorer hung for {} ms: {:?}",
        hung.as_millis(),
        log_lines()
    );
    let cancelled = lines_starting("explorer: no answer in ");
    ensure!(
        cancelled.iter().any(|l| l.ends_with("cancelled: yes")),
        "want an `explorer: no answer in … cancelled: yes` line: {:?}",
        log_lines()
    );
    for line in ["ready:", "tray: installed"] {
        ensure!(
            wait_until(CATCH_UP, || !lines_starting(line).is_empty()),
            "no `{line}` line once Explorer went on: {:?}",
            log_lines()
        );
    }
    note(format!("Explorer hung {} ms", hung.as_millis()));
    finish(&s)
}

/// A leave, then an enter, while Explorer hangs: wingspan goes on; the windows follow once it answers.
pub fn works_while_explorer_hangs(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let window = app.window()?;
    let s = Start::now();
    let other = TestWindow::open("e2e beside a hang");
    let w = TestWindow::open("e2e full screen in a hang");
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    std::thread::sleep(2 * FILL_SETTLE);
    let through = |what: &str, act: &dyn Fn()| {
        let before = lines_starting("explorer: no answer in ").len();
        let paused = hang_explorer()?;
        act();
        let silent = wait_until(HELD_UP, || {
            lines_starting("explorer: no answer in ").len() > before
        });
        let answered = wait_until(HELD_UP, || answers(window));
        let hung = paused.resume()?.as_millis();
        ensure!(
            silent && answered,
            "{what}, Explorer hung for {hung} ms: call cancelled {silent}, wingspan answered {answered}: {:?}",
            log_lines()
        );
        Ok(())
    };
    through("left", &|| leave_by_api(&w))?;
    wait_for(TIMEOUT, || left_full_screen(&w, old).map(|_| ()))
        .map_err(|e| format!("left in a hang: {e}"))?;
    ensure!(
        wait_until(TIMEOUT, || !is_cloaked(other.hwnd())),
        "the other window stayed hidden: {:?}",
        log_lines()
    );
    std::thread::sleep(2 * FILL_SETTLE);
    through("entered", &|| maximize_by_api(&w))?;
    wait_for(TIMEOUT, || full_screen(&w).map(|_| ()))
        .map_err(|e| format!("entered in a hang: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

/// When the driver makes the hide wingspan stopped waiting for, as an Explorer that goes on would.
const LANDS_AFTER: Duration = Duration::from_secs(3);

/// `a` enters while the hide of `h` gets no answer; since when wingspan goes on without it.
fn hide_unanswered(h: &TestWindow, a: &TestWindow) -> Result<Instant, String> {
    maximize_by_api(a);
    let said = format!("cloak failed {}", log_id(h));
    ensure!(
        wait_until(TIMEOUT, || !lines_starting(&said).is_empty()),
        "set-up: no `{said}` line: {:?}",
        log_lines()
    );
    Ok(Instant::now())
}

/// The old hide of `h` lands; `undone`, the start of a log line, says it was seen, and `h` stays shown.
fn lands_late(h: &TestWindow, since: Instant, undone: &str) -> Result<(), String> {
    std::thread::sleep(LANDS_AFTER.saturating_sub(since.elapsed()));
    ensure!(
        !is_cloaked(h.hwnd()),
        "hidden before the old hide lands: {:?}",
        log_lines()
    );
    Shell::connect()?.hide(h.hwnd())?;
    settles(|| {
        ensure!(!is_cloaked(h.hwnd()), "hidden by the old hide");
        ensure!(
            !lines_starting(undone).is_empty(),
            "no `{undone}` line: {:?}",
            log_lines()
        );
        Ok(())
    })
}

/// Explorer makes a hide wingspan stopped waiting for once the window's space is shown again: it is shown.
pub fn late_hide_is_undone(ctx: &Ctx) -> Result<(), String> {
    set_no_answer(Some(1));
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e late hide home");
    let mut a = TestWindow::open("e2e late hide A");
    let since = hide_unanswered(&h, &a)?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(h.hwnd()), "the hide was not tried again");
        Ok(())
    })?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(h.hwnd()), "its space does not show");
        Ok(())
    })?;
    lands_late(&h, since, &format!("hidden late {}", log_id(&h)))?;
    a.close();
    finish(&s)
}

/// The same with wingspan killed in between: its keeper is still there to see the hide land.
pub fn late_hide_after_a_kill_is_undone(ctx: &Ctx) -> Result<(), String> {
    set_no_answer(Some(1));
    let s = Start::now();
    let app = App::start(&ctx.app);
    let keeper = keeper_started(None)?;
    let h = TestWindow::open("e2e late hide kill home");
    let a = TestWindow::open("e2e late hide kill A");
    let since = hide_unanswered(&h, &a)?;
    app.terminate();
    lands_late(&h, since, "keeper: 1 hidden late, 1 shown")?;
    keeper_done(keeper)?;
    finish(&s)
}

/// The same with wingspan closed in between: a quit leaves the keeper running for it.
pub fn late_hide_after_a_quit_is_undone(ctx: &Ctx) -> Result<(), String> {
    set_no_answer(Some(1));
    let s = Start::now();
    let app = App::start(&ctx.app);
    let keeper = keeper_started(None)?;
    let h = TestWindow::open("e2e late hide quit home");
    let a = TestWindow::open("e2e late hide quit A");
    let since = hide_unanswered(&h, &a)?;
    app.quit();
    ensure!(
        !lines_starting("keeper: left running for ").is_empty(),
        "the quit left no keeper: {:?}",
        log_lines()
    );
    lands_late(&h, since, "keeper: 1 hidden late, 1 shown")?;
    keeper_done(keeper)?;
    finish(&s)
}

/// The same with wingspan killed without a keeper: the next start shows the window, and sees the hide land.
pub fn late_hide_after_a_new_start_is_undone(ctx: &Ctx) -> Result<(), String> {
    set_no_answer(Some(1));
    set_no_keeper(true);
    let s = Start::now();
    let app = App::start(&ctx.app);
    let h = TestWindow::open("e2e late hide start home");
    let a = TestWindow::open("e2e late hide start A");
    let since = hide_unanswered(&h, &a)?;
    app.terminate();
    set_no_answer(None);
    let _again = App::start_again(&ctx.app);
    lands_late(&h, since, &format!("hidden late {}", log_id(&h)))?;
    wait_for(LET_GO, || {
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        Ok(())
    })?;
    finish(&s)
}

/// An answer that took longer than the limit is still one: the next call is made at once.
pub fn slow_answer_is_no_silence(_ctx: &Ctx) -> Result<(), String> {
    with_a_limit("e2e slow answer", |hwnd| {
        let shell = Shell::connect()?;
        let view = shell.view(hwnd).map_err(|e| e.text)?;
        let slow = explorer::ask(|| {
            let shown = view.set_cloak(false);
            thread::sleep(Duration::from_millis(2300));
            shown
        });
        ensure!(matches!(slow, Some(Ok(()))), "set-up: the call: {slow:?}");
        ensure!(!explorer::late(), "taken for no answer");
        let next = explorer::ask(|| view.set_cloak(false));
        ensure!(matches!(next, Some(Ok(()))), "the next call: {next:?}");
        Ok(())
    })
}

/// Killed right after its second cloak, every cloaked window is in the journal; the next start shows them.
pub fn journal_written_before_cloak(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    set_die_after_cloak(Some(2));
    set_no_keeper(true);
    let mut app = App::start(&ctx.app);
    let homes = [
        TestWindow::open("e2e journal 1"),
        TestWindow::open("e2e journal 2"),
        TestWindow::open("e2e journal 3"),
    ];
    let a = TestWindow::open("e2e journal A");
    maximize_by_api(&a);
    // Windows' error reporting holds a crashed process for up to 14 s on a slow VM.
    let held = patient(Duration::from_secs(20));
    let died = app.ends_within(held).ok_or_else(|| {
        format!(
            "wingspan still runs {held:?} after the enter: it did not die after its second cloak"
        )
    })?;
    // Every test window, A too: whichever two the engine hid, the journal must list them.
    let cloaked: Vec<&TestWindow> = homes
        .iter()
        .chain([&a])
        .filter(|w| hidden_by_shell(w.hwnd()))
        .collect();
    ensure!(
        cloaked.len() == 2,
        "wingspan died after its second cloak with {} test windows cloaked ({:?}), want 2: {:?}",
        cloaked.len(),
        cloaked.iter().map(|w| w.title()).collect::<Vec<_>>(),
        log_tail(10)
    );
    let listed = journal();
    for w in &cloaked {
        let entry = listed.iter().find(|e| e.hwnd == w.hwnd().0 as isize);
        ensure!(
            entry.is_some_and(|e| e.pid == window_pid(w.hwnd()) && e.hidden == Some(Hidden::Cloak)),
            "{:?} is cloaked but the journal does not list it as cloaked by its pid: {listed:?}",
            w.title()
        );
    }
    let want = to_show(&listed);

    set_die_after_cloak(None);
    let _again = App::start_again(&ctx.app);
    wait_for(TIMEOUT, || {
        for w in homes.iter().chain([&a]) {
            ensure!(!is_cloaked(w.hwnd()), "{:?} is still cloaked", w.title());
        }
        Ok(())
    })
    .map_err(|e| format!("after the next start: {e}"))?;
    let (line, shown) = journal_shown()?;
    ensure!(
        shown == want,
        "`{line}`, want {want} shown: the journal's windows still cloaked at the death ({listed:?})"
    );
    note(format!(
        "died {} ms after the enter with {} cloaked; {}",
        died.as_millis(),
        cloaked.len(),
        line
    ));
    finish(&s)
}

/// The pid of the scenario wingspan's last `keeper: started (pid N)` line, waited for.
pub fn keeper_started(after: Option<u32>) -> Result<u32, String> {
    wait_for(TIMEOUT, || {
        keeper_pid(after)
            .ok_or_else(|| format!("no new `keeper: started (pid N)` line: {:?}", log_lines()))
    })
}

/// The last `keeper: started (pid N)` line's pid, unless it is `after`.
fn keeper_pid(after: Option<u32>) -> Option<u32> {
    lines_starting("keeper: started (pid ")
        .last()
        .and_then(|l| {
            l.strip_prefix("keeper: started (pid ")?
                .strip_suffix(')')?
                .parse()
                .ok()
        })
        .filter(|&pid| Some(pid) != after)
}

/// After a kill: every window shown and `a` maximized back within 2 s; the journal empty and the keeper gone [`LATE_FOR`] later.
pub fn keeper_showed(
    keeper: u32,
    shown: &[(&str, &TestWindow)],
    a: &TestWindow,
    old: RECT,
) -> Result<Duration, String> {
    let killed = Instant::now();
    wait_for(Duration::from_secs(2), || {
        for (name, w) in shown {
            ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
        }
        maximized_back("A", a, old)
    })
    .map_err(|e| format!("after the kill: {e}"))?;
    let took = killed.elapsed();
    keeper_done(keeper).map_err(|e| format!("after the kill: {e}"))?;
    Ok(took)
}

/// The keeper has let go of the journal and ended.
pub fn keeper_done(keeper: u32) -> Result<(), String> {
    wait_for(LET_GO, || {
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        ensure!(
            !process_alive(keeper),
            "the keeper (pid {keeper}) still runs"
        );
        Ok(())
    })
}

/// Killed, wingspan leaves its keeper to show every window and maximize the full screen back.
pub fn keeper_shows_windows_after_kill(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let keeper = keeper_started(None)?;
    let h1 = TestWindow::open("e2e keeper home 1");
    let h2 = TestWindow::open("e2e keeper home 2");
    let a = TestWindow::open("e2e keeper A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    ensure!(
        hidden_by_shell(h1.hwnd()) && hidden_by_shell(h2.hwnd()),
        "set-up: the home windows are not cloaked"
    );
    app.kill();
    let took = keeper_showed(keeper, &[("home 1", &h1), ("home 2", &h2)], &a, old)?;
    let said = lines_starting("keeper: ").join("; ");
    note(format!(
        "shown {} ms after the kill; {said}",
        took.as_millis()
    ));
    finish(&s)
}

/// `w` stayed minimized; restored, it is back at `old`, neither maximized nor full screen.
fn stays_minimized(w: &TestWindow, old: RECT) -> Result<(), String> {
    holds(OBSERVE, || {
        ensure!(w.is_minimized(), "it is no longer minimized");
        Ok(())
    })?;
    w.restore();
    settles(|| {
        ensure!(!w.is_minimized(), "it does not restore");
        ensure!(!w.is_maximized(), "it restores maximized");
        let rect = w.rect();
        ensure!(near(rect, old), "it restores to {rect:?}, want {old:?}");
        Ok(())
    })
}

/// A quit leaves a minimized full screen minimized; it restores to its old place.
pub fn quit_leaves_a_minimized_full_screen_minimized(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let w = TestWindow::open("e2e minimized quit");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    minimized(&w)?;
    app.quit();
    stays_minimized(&w, old).map_err(|e| format!("after the quit: {e}"))?;
    finish(&s)
}

/// The keeper does the same after a kill.
pub fn keeper_leaves_a_minimized_full_screen_minimized(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let keeper = keeper_started(None)?;
    let w = TestWindow::open("e2e minimized kill");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    minimized(&w)?;
    app.kill();
    keeper_done(keeper)?;
    stays_minimized(&w, old).map_err(|e| format!("after the kill: {e}"))?;
    finish(&s)
}

/// A keeper that died is started again (a minute after the last start), and does its work.
pub fn keeper_is_started_again(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let first = keeper_started(None)?;
    end_process(first, Duration::ZERO);
    ensure!(
        wait_until(TIMEOUT, || !process_alive(first)),
        "set-up: the keeper (pid {first}) does not end"
    );
    let killed = Instant::now();
    // One bound: a minute after the first start, plus the respawn's own start.
    let second = wait_for(Duration::from_secs(70), || {
        keeper_pid(Some(first)).ok_or_else(|| {
            format!(
                "no new keeper after the first was killed: {:?}",
                lines_starting("keeper: ")
            )
        })
    })?;
    let again = killed.elapsed();
    ensure!(
        process_alive(second),
        "the new keeper (pid {second}) does not run"
    );
    let h = TestWindow::open("e2e keeper again home");
    let a = TestWindow::open("e2e keeper again A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    app.kill();
    keeper_showed(second, &[("home", &h)], &a, old)?;
    note(format!(
        "started again {} ms after the kill",
        again.as_millis()
    ));
    finish(&s)
}

/// When a process ended (100 ns since 1601), opened before it ended.
struct Watched(windows::Win32::Foundation::HANDLE);

impl Watched {
    fn open(pid: u32) -> Result<Watched, String> {
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        };
        // SAFETY: plain call; the handle is closed on drop.
        unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }
        .map(Watched)
        .map_err(|e| format!("open process {pid}: {e}"))
    }

    fn ended_at(&self) -> Option<u64> {
        use windows::Win32::Foundation::{FILETIME, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{GetProcessTimes, WaitForSingleObject};
        let (mut created, mut ended, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: a handle this owns; the times outlive the call.
        unsafe {
            (WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0
                && GetProcessTimes(self.0, &mut created, &mut ended, &mut kernel, &mut user)
                    .is_ok())
            .then(|| (u64::from(ended.dwHighDateTime) << 32) | u64::from(ended.dwLowDateTime))
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        // SAFETY: a handle this owns, closed once.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

/// A clean quit ends the keeper first: no wingspan.exe is left running.
pub fn keeper_ends_with_a_clean_quit(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start(&ctx.app);
    let keeper = Watched::open(keeper_started(None)?)?;
    let wingspan = Watched::open(app.pid())?;
    let took = app.quit();
    let (keeper_end, wingspan_end) = (keeper.ended_at(), wingspan.ended_at());
    ensure!(keeper_end.is_some(), "the keeper still runs after the quit");
    ensure!(
        keeper_end <= wingspan_end,
        "the keeper ended after wingspan: {keeper_end:?} > {wingspan_end:?}"
    );
    let running = running_wingspans()?;
    ensure!(running.is_empty(), "wingspans still running: {running:?}");
    note(format!(
        "quit took {} ms; the keeper ended {} ms before wingspan",
        took.as_millis(),
        wingspan_end
            .zip(keeper_end)
            .map_or(0, |(w, k)| (w - k) / 10_000)
    ));
    finish(&s)
}

/// A restarted Explorer's cloaks know nothing of wingspan's: every window is shown, A maximized back.
pub fn explorer_restart_shows_every_window(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e shell restart B");
    let c = TestWindow::open("e2e shell restart C");
    let a = TestWindow::open("e2e shell restart A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    ensure!(
        hidden_by_shell(b.hwnd()) && hidden_by_shell(c.hwnd()),
        "set-up: B and C are not cloaked"
    );
    let window = app.window()?;
    let away = restart_shell()?;
    // G6: the new shell's cloak answers within the 30 s wingspan keeps trying.
    wait_for(Duration::from_secs(30), || {
        for (name, w) in [("B", &b), ("C", &c)] {
            ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
        }
        maximized_back("A", &a, old)?;
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        Ok(())
    })
    .map_err(|e| format!("after Explorer restarted: {e}"))?;
    let restarted = lines_starting("shell: restarted");
    ensure!(
        restarted == ["shell: restarted; showing every window"],
        "want one `shell: restarted; showing every window` line: {restarted:?}"
    );
    let shown = show_all_line("shell restart")?;
    wait_for(ICON_BACK, || icon_back(window)).map_err(|e| format!("the tray icon: {e}"))?;
    open_menu(&app)?;
    close_menu(&app)?;
    let answers = lines_starting("shell: cloak answers again").join("; ");
    note(format!("{away}; {shown}; {answers}"));
    finish(&s)
}

/// `TaskbarCreated` with the same taskbar (another program sent it): the spaces stay as they are.
pub fn taskbar_created_alone_keeps_spaces(ctx: &Ctx) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, RegisterWindowMessageW};
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e taskbar news B");
    let a = TestWindow::open("e2e taskbar news A");
    let old = a.frame();
    maximize_by_api(&a);
    full_screen(&a)?;
    // SAFETY: plain calls with a static name; no pointers in the message.
    unsafe {
        let message = RegisterWindowMessageW(windows::core::w!("TaskbarCreated"));
        PostMessageW(HWND_BROADCAST, message, WPARAM(0), LPARAM(0))
    }
    .map_err(|e| format!("broadcast TaskbarCreated: {e}"))?;
    holds(OBSERVE, || {
        ensure!(hidden_by_shell(b.hwnd()), "B is not cloaked");
        ensure!(
            !a.is_maximized() && !is_cloaked(a.hwnd()),
            "A is no longer full screen"
        );
        Ok(())
    })
    .map_err(|e| format!("after TaskbarCreated: {e}"))?;
    full_screen(&a).map_err(|e| format!("after TaskbarCreated: {e}"))?;
    let restarted = lines_starting("shell: ");
    ensure!(
        restarted.is_empty(),
        "wingspan took it for a restart: {restarted:?}"
    );
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    finish(&s)
}

/// With Explorer away a leave puts A back at once; the home windows are shown once Explorer is back.
pub fn explorer_down_leave_finishes_later(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e shell down B");
    let a = TestWindow::open("e2e shell down A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    ensure!(hidden_by_shell(b.hwnd()), "set-up: B is not cloaked");
    let id = log_id(&a);
    let shell = ShellDown::kill()?;
    leave_by_api(&a);
    wait_for(TIMEOUT, || {
        ensure!(!a.is_maximized(), "A is maximized");
        let rect = a.rect();
        ensure!(near(rect, old), "A is at {rect:?}, want {old:?}");
        left_by(&id, "toggle").map(|_| ())
    })
    .map_err(|e| format!("with Explorer away: {e}"))?;
    // Rule 1 paused while the shell is away: a maximize stays a maximize, and Fill still works.
    let c = TestWindow::open("e2e shell down C");
    let c_id = log_id(&c);
    maximize_by_api(&c);
    holds(OBSERVE, || {
        ensure!(c.is_maximized(), "C is not maximized");
        ensure!(!is_cloaked(c.hwnd()), "C is cloaked");
        let enters = logged("enter", &c_id);
        ensure!(enters.is_empty(), "wingspan entered C: {enters:?}");
        Ok(())
    })
    .map_err(|e| format!("C maximized with Explorer away: {e}"))?;
    let skips = logged("skip", &c_id);
    ensure!(
        skips.iter().any(|l| l.ends_with("reason=shell-down")),
        "no `skip {c_id} … reason=shell-down` line: {skips:?}"
    );
    let d = TestWindow::open("e2e shell down D");
    let work = d.work_area();
    d.double_click_title();
    filled_shell_away(&d, work)
        .map_err(|e| format!("D's title double-clicked with Explorer away: {e}"))?;
    let back = shell.start()?;
    wait_for(Duration::from_secs(30), || {
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        Ok(())
    })
    .map_err(|e| format!("after Explorer is back: {e}"))?;
    note(format!("{back}; {}", lines_starting("shell: ").join("; ")));
    finish(&s)
}

/// Asks wingspan whether the user may sign out, as Windows does; whether it agreed.
pub(crate) fn sign_out_asked(window: HWND) -> bool {
    sign_out(window, WM_QUERYENDSESSION) != 0
}

/// The sign-out asked for goes no further, as when the user cancels it.
pub(crate) fn sign_out_called_off(window: HWND) {
    sign_out(window, WM_ENDSESSION);
}

fn sign_out(window: HWND, message: u32) -> isize {
    /// `lParam` of both messages: the user is signing out.
    const ENDSESSION_LOGOFF: isize = 0x8000_0000;
    // SAFETY: a plain message to wingspan's window; no pointers.
    unsafe { SendMessageW(window, message, WPARAM(0), LPARAM(ENDSESSION_LOGOFF)) }.0
}

/// Sign-out asked: every window shown first; called off (`WM_ENDSESSION` false), wingspan runs on.
pub fn session_end_shows_every_window(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e session end B");
    let a = TestWindow::open("e2e session end A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    let window = app.window()?;
    ensure!(
        sign_out_asked(window),
        "wingspan refused the end of the session"
    );
    settles(|| {
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        maximized_back("A", &a, old)?;
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        Ok(())
    })
    .map_err(|e| format!("after WM_QUERYENDSESSION: {e}"))?;
    sign_out_called_off(window);
    holds(OBSERVE, || {
        ensure!(app.is_running(), "wingspan ended");
        Ok(())
    })
    .map_err(|e| format!("after WM_ENDSESSION (called off): {e}"))?;
    let line = show_all_line("session end")?;
    still_enters(&s, &a).map_err(|e| format!("after the sign-out was called off: {e}"))?;
    note(line);
    app.quit();
    finish(&s)
}
