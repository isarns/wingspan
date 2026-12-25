//! Real apps: File Explorer, whose title bar is a child window, and Google Chrome.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_D, VK_DOWN, VK_MENU, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GA_ROOT, GA_ROOTOWNER, GetAncestor, GetWindowRect, HTCAPTION, IsWindow,
    IsWindowVisible, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE, WM_NCHITTEST,
    WM_NULL,
};
use windows::core::PCWSTR;
use wingspan::decide::{HIT_LIFE, app_label};
use wingspan::desktops::version_string;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::scenarios_drag::sized_when_let_go;
use crate::scenarios_rules::{own_space, own_space_gone};
use crate::windows::*;

/// How to start a real app and know its top-level window.
pub(crate) struct RealApp {
    name: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    /// How its window class starts: Windows Forms ends it with a number of its own.
    class: &'static str,
    /// Its process's exe file name, any case.
    exe: &'static str,
}

/// Written by [`open`]: Notepad else shows the file it had open last.
const EMPTY_FILE: &str = r"C:\Users\Public\wingspan-e2e.txt";

/// Its title bar is its own, and its window says it is never full screen.
pub(crate) const NOTEPAD: RealApp = RealApp {
    name: "Notepad",
    program: "notepad.exe",
    args: &[EMPTY_FILE],
    class: "Notepad",
    exe: "notepad.exe",
};

pub(crate) const EXPLORER: RealApp = RealApp {
    name: "File Explorer",
    program: "explorer.exe",
    // An empty folder: a full one keeps Explorer too busy for wingspan's hit-test for a while.
    args: &[r"C:\Users\Public\Videos"],
    class: "CabinetWClass",
    exe: "explorer.exe",
};

/// A Store app: its window belongs to the frame host.
pub(crate) const CALCULATOR: RealApp = RealApp {
    name: "Calculator",
    program: "calc.exe",
    args: &[],
    class: "ApplicationFrameWindow",
    exe: "ApplicationFrameHost.exe",
};

pub(crate) const CHROME: RealApp = RealApp {
    name: "Google Chrome",
    program: r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    args: &[
        "--no-first-run",
        "--no-default-browser-check",
        "--new-window",
        "about:blank",
    ],
    class: "Chrome_WidgetWin_1",
    exe: "chrome.exe",
};

/// Chrome with a page all magenta, then all lime, 100 ms each.
pub(crate) const CHROME_BLINKING: RealApp = RealApp {
    args: &[
        "--no-first-run",
        "--no-default-browser-check",
        "--new-window",
        "data:text/html,<style>body{animation:b .2s step-end infinite}@keyframes b{0%25{background:magenta}50%25{background:lime}}</style>",
    ],
    ..CHROME
};

/// A Windows Forms window as a script or a small tool makes one: nothing set but its title.
const WINDOWS_FORMS: RealApp = RealApp {
    name: "a Windows Forms window",
    program: "powershell.exe",
    args: &[
        "-NoProfile",
        "-Command",
        "Add-Type -AssemblyName System.Windows.Forms; [Windows.Forms.Application]::Run((New-Object Windows.Forms.Form -Property @{Text='e2e windows forms'}))",
    ],
    class: "WindowsForms10.Window.",
    exe: "powershell.exe",
};

/// A WPF window as a script makes one, its content one colour.
pub(crate) const WPF: RealApp = RealApp {
    name: "a WPF window",
    program: "powershell.exe",
    args: &[
        "-NoProfile",
        "-Command",
        "Add-Type -AssemblyName PresentationFramework; (New-Object Windows.Window -Property @{Title='e2e wpf'; Background='Lime'}).ShowDialog()",
    ],
    class: "HwndWrapper[",
    exe: "powershell.exe",
};

/// A classic console window, whatever terminal is the default.
pub(crate) const CONSOLE: RealApp = RealApp {
    name: "a console window",
    // Through the shell, which hands it none of the driver's empty input: with that it ends at once.
    program: "rundll32.exe",
    args: &[
        "shell32.dll,ShellExec_RunDLL",
        "conhost.exe",
        "cmd.exe",
        "/k",
    ],
    class: "ConsoleWindowClass",
    exe: "cmd.exe",
};

/// Closes a real app's window however the scenario ends.
pub struct Closes(HWND);

impl Drop for Closes {
    fn drop(&mut self) {
        // SAFETY: posting to another app's window; no pointers.
        let _ = unsafe { PostMessageW(self.0, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        // SAFETY: plain query.
        wait_until(TIMEOUT, || !unsafe { IsWindow(self.0) }.as_bool());
    }
}

/// Its visible top-level windows of a real size.
fn windows_of(app: &RealApp) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, PCWSTR::null(), PCWSTR::null()) }
    {
        after = next;
        let mut rect = RECT::default();
        // SAFETY: plain queries; `rect` outlives them.
        let shown =
            unsafe { IsWindowVisible(next).as_bool() && GetWindowRect(next, &mut rect).is_ok() };
        if shown
            && class_name(next).starts_with(app.class)
            && rect.right - rect.left > 200
            && rect.bottom - rect.top > 200
            && exe_name(window_pid(next)).eq_ignore_ascii_case(app.exe)
        {
            found.push(next);
        }
    }
    found
}

/// A new window of `app`, normal, at a known place on the primary screen, past its opening grace.
pub(crate) fn open(app: &RealApp) -> Result<(TestWindow, Closes), String> {
    if app.args.contains(&EMPTY_FILE) {
        std::fs::write(EMPTY_FILE, "").map_err(|e| format!("set-up: {EMPTY_FILE}: {e}"))?;
    }
    let before = windows_of(app);
    Command::new(app.program)
        .args(app.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("set-up: start {} ({}): {e}", app.name, app.program))?;
    // An app's first start on the guest can take most of a minute.
    let hwnd = wait_for(TIMEOUT * 12, || {
        windows_of(app)
            .into_iter()
            .find(|w| !before.contains(w))
            .ok_or_else(|| format!("set-up: no new {} window", app.name))
    })?;
    let closes = Closes(hwnd);
    let path = exe_path(window_pid(hwnd));
    let label = app_label(
        version_string(&path, "FileDescription").as_deref(),
        Some(&path),
    );
    let w = TestWindow::adopt(hwnd, app.name, &label);
    // Also past wingspan's opening grace, and past a Fill it posted if the window opened maximized.
    settle(app.name, &w)?;
    if w.is_maximized() {
        restore_by_api(&w);
        ensure!(
            wait_until(TIMEOUT, || !w.is_maximized()),
            "set-up: {} stays maximized",
            app.name
        );
    }
    w.place(122, 90, 780, 520);
    settle(app.name, &w)?;
    w.activate();
    Ok((w, closes))
}

/// A new window of Notepad (see [`open`]).
pub fn open_notepad() -> Result<(TestWindow, Closes), String> {
    open(&NOTEPAD)
}

/// Its app answering (within half a second) and its frame still, for a second.
fn settle(name: &str, w: &TestWindow) -> Result<(), String> {
    let mut last = w.frame();
    let mut since = Instant::now();
    wait_for(TIMEOUT * 4, || {
        let frame = w.frame();
        if frame != last || !answers(w.hwnd(), 500) {
            (last, since) = (frame, Instant::now());
        }
        ensure!(
            since.elapsed() >= Duration::from_secs(1),
            "set-up: {name} still moving or busy"
        );
        Ok(())
    })
}

/// It answers within `wait_ms`.
fn answers(hwnd: HWND, wait_ms: u32) -> bool {
    // SAFETY: plain call; no result wanted.
    unsafe {
        SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            wait_ms,
            None,
        )
    }
    .0 != 0
}

/// wingspan's hit-test time: a busy app's double-click is full screen by design.
const QUICK_MS: u32 = 50;

/// The first title-row spot whose window under the pointer answers HTCAPTION within [`QUICK_MS`].
fn caption_spot(w: &TestWindow) -> Option<POINT> {
    let frame = w.frame();
    [14, 6, 24, 34].into_iter().find_map(|dy| {
        (frame.left + 40..frame.right - 150)
            .rev()
            .step_by(8)
            .map(|x| POINT {
                x,
                y: frame.top + dy,
            })
            .find(|&at| quick_caption(at).is_ok())
    })
}

/// The window under `at` answers HTCAPTION within [`QUICK_MS`].
fn quick_caption(at: POINT) -> Result<(), String> {
    ensure!(
        hit_chain(at, QUICK_MS)
            .first()
            .is_some_and(|h| h.hit == Some(HTCAPTION as isize)),
        "no quick caption at {at:?}"
    );
    Ok(())
}

/// Its caption spot, with what each window under it answers noted; an error names the chains.
fn spot_noted(app: &RealApp, w: &TestWindow, when: &str) -> Result<POINT, String> {
    let mut spot = None;
    // And quick there for a while: an app just opened can still be too busy for wingspan's hit-test.
    wait_until(TIMEOUT * 4, || {
        spot = caption_spot(w);
        spot.is_some_and(|at| holds(OBSERVE, || quick_caption(at)).is_ok())
    });
    let Some(at) = spot else {
        let frame = w.frame();
        let chain_at = |at: POINT| {
            let chain = hit_chain(at, 500);
            format!("({}, {}): {}", at.x, at.y, chain_text(&chain))
        };
        let seen: Vec<String> = [6, 14, 24, 34]
            .into_iter()
            .map(|dy| {
                chain_at(POINT {
                    x: frame.right - 200,
                    y: frame.top + dy,
                })
            })
            .collect();
        // Given half a second each, as a slow app may need.
        let slow: Vec<String> = (frame.left + 40..frame.right - 150)
            .rev()
            .step_by(8)
            .map(|x| POINT {
                x,
                y: frame.top + 14,
            })
            .filter(|&at| {
                hit_chain(at, 500)
                    .iter()
                    .any(|h| h.hit == Some(HTCAPTION as isize))
            })
            .take(3)
            .map(chain_at)
            .collect();
        return Err(format!(
            "{} {when}: no window under the pointer in its title row answers HTCAPTION within {QUICK_MS} ms; {}; any window in the chain within 500 ms: {slow:?}",
            app.name,
            seen.join("; ")
        ));
    };
    note(format!(
        "{} {when}: at ({}, {}): {}",
        app.name,
        at.x,
        at.y,
        chain_text(&hit_chain(at, 500))
    ));
    Ok(at)
}

/// Filled by this gesture: its frame the work area, one more `fill` line than `fills`, no space added.
fn filled_again(s: &Start, w: &TestWindow, fills: usize) -> Result<(), String> {
    let id = log_id(w);
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        // Read each time: mid-drag, most of the window can be on the next screen.
        let work = w.work_area();
        let frame = w.frame();
        ensure!(
            near(frame, work),
            "the window's frame is {frame:?}, want the work area {work:?}"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let fills_now = logged("fill", &id).len();
        ensure!(
            fills_now == fills + 1,
            "{fills_now} fill lines, want {}",
            fills + 1
        );
        Ok(())
    })
}

/// A title double-click fills; a second puts it back; with `full_screen`, the maximize button goes full screen.
fn fills_by_title_double_click(ctx: &Ctx, app: &RealApp, full_screen: bool) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(app)?;
    let id = log_id(&w);
    let before = w.frame();
    let at = spot_noted(app, &w, "normal")?;
    let fills = logged("fill", &id).len();
    double_click_at(at);
    filled_again(&s, &w, fills).map_err(|e| format!("after the double-click: {e}"))?;
    let at = spot_noted(app, &w, "filled")?;
    double_click_at(at);
    unfilled(&s, &w, before, 1).map_err(|e| format!("after the second double-click: {e}"))?;
    if full_screen {
        // Past the double-click time, and the middle of the second button from the right.
        thread::sleep(Duration::from_millis(600));
        let old = w.frame();
        click_maximize_spot(&w);
        crate::checks::full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
        thread::sleep(Duration::from_millis(600));
        click_maximize_spot(&w);
        left_full_screen(&w, old).map_err(|e| format!("after the maximize button again: {e}"))?;
    }
    note(format!(
        "{}: {:?}",
        app.name,
        log_lines()
            .into_iter()
            .filter(|l| l.split(' ').any(|t| t == id))
            .collect::<Vec<_>>()
    ));
    finish(&s)
}

pub fn fill_explorer_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    // Full screen and back: `file_explorer_leave_comes_home`.
    fills_by_title_double_click(ctx, &EXPLORER, false)
}

/// The middle of the second caption button from the right (the app draws its own buttons).
pub(crate) fn click_maximize_spot(w: &TestWindow) {
    let frame = w.frame();
    click_at(POINT {
        x: frame.right - 69,
        y: frame.top + 15,
    });
}

/// File Explorer goes full screen by its maximize button and comes back home by it, where it was.
pub fn file_explorer_leave_comes_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(&EXPLORER)?;
    let old = w.frame();
    // Past the double-click time of `open`'s click.
    thread::sleep(Duration::from_millis(600));
    click_maximize_spot(&w);
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    thread::sleep(Duration::from_millis(600));
    click_maximize_spot(&w);
    let line =
        left_full_screen(&w, old).map_err(|e| format!("after the maximize button again: {e}"))?;
    let listed = journal();
    ensure!(listed.is_empty(), "the journal still lists {listed:?}");
    one_desktop()?;
    note(line);
    finish(&s)
}

/// A Windows Forms window puts its own old bounds back when a maximize ends: full screen stays, and each leave comes home.
pub fn windows_forms_full_screen_and_back(ctx: &Ctx) -> Result<(), String> {
    full_screen_and_back(ctx, &WINDOWS_FORMS)
}

/// A classic console window keeps itself within the work area: it covers its screen all the same.
pub fn console_full_screen_and_back(ctx: &Ctx) -> Result<(), String> {
    full_screen_and_back(ctx, &CONSOLE)
}

/// In by its maximize button and by a maximize of its app's, still there after 5 s; out by the button and by Win+Down.
fn full_screen_and_back(ctx: &Ctx, app: &RealApp) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(app)?;
    let (id, old) = (log_id(&w), w.frame());
    let stays = |entered: usize| {
        full_screen(&w)?;
        // Past every look wingspan still takes at a new full screen.
        thread::sleep(Duration::from_secs(5));
        full_screen(&w)?;
        let (enters, undone) = (logged("enter", &id), logged("undone", &id));
        ensure!(
            enters.len() == entered && undone.is_empty(),
            "enters: {enters:?}, want {entered}; undone: {undone:?}"
        );
        Ok(())
    };
    // Past the double-click time of `open`'s click.
    thread::sleep(Duration::from_millis(600));
    w.click_maximize_button();
    stays(1).map_err(|e| format!("after the maximize button: {e}"))?;
    w.click_maximize_button();
    left_full_screen(&w, old).map_err(|e| format!("after the maximize button again: {e}"))?;
    maximize_by_api(&w);
    stays(2).map_err(|e| format!("maximized by its app: {e}"))?;
    win(VK_DOWN);
    left_full_screen_by(&w, old, "win-down").map_err(|e| format!("after Win+Down: {e}"))?;
    finish(&s)
}

pub fn fill_chrome_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    fills_by_title_double_click(ctx, &CHROME, true)
}

/// Chrome filled where the taskbar hides by itself, then F11: a space of its own while it lasts, and filled again after.
pub fn filled_chrome_full_screen_gets_a_space(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let (w, _closes) = open(&CHROME)?;
    let fills = logged("fill", &log_id(&w)).len();
    double_click_at(spot_noted(&CHROME, &w, "normal")?);
    filled_again(&s, &w, fills)?;
    let at = w.frame();
    for round in 1..=2 {
        w.press_f11();
        wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("round {round}: {e}"))?;
        w.press_f11();
        wait_for(TIMEOUT, || own_space_gone(&w, &h, at))
            .map_err(|e| format!("round {round}, ended: {e}"))?;
    }
    finish(&s)
}

/// File Explorer dragged by its tab row to the top fills; a double-click puts it back where the drag began.
pub fn fill_explorer_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    fills_by_drag_to_top(ctx, &EXPLORER)
}

pub fn fill_console_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    fills_by_drag_to_top(ctx, &CONSOLE)
}

/// A Windows Forms window keeps its own bounds over a maximize: filled and back all the same.
pub fn fill_windows_forms_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    fills_by_drag_to_top(ctx, &WINDOWS_FORMS)
}

/// Dragged to the top it fills; a title double-click puts it back where the drag began.
fn fills_by_drag_to_top(ctx: &Ctx, app: &RealApp) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(app)?;
    let id = log_id(&w);
    let before = w.frame();
    let at = spot_noted(app, &w, "normal")?;
    let fills = logged("fill", &id).len();
    let monitor = w.monitor();
    drag(
        at,
        POINT {
            x: monitor.left + (monitor.right - monitor.left) / 5,
            y: monitor.top,
        },
    );
    filled_again(&s, &w, fills).map_err(|e| format!("after the drag: {e}"))?;
    let at = spot_noted(app, &w, "filled")?;
    double_click_at(at);
    unfilled(&s, &w, before, 0).map_err(|e| format!("after the double-click: {e}"))?;
    finish(&s)
}

/// File Explorer filled, dragged by its title row (a window of its own): at full size (C39), and at its old size once let go.
pub fn fill_explorer_drag_sized_when_let_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(&EXPLORER)?;
    let (id, before) = (log_id(&w), w.frame());
    let at = spot_noted(&EXPLORER, &w, "normal")?;
    let fills = logged("fill", &id).len();
    double_click_at(at);
    filled_again(&s, &w, fills).map_err(|e| format!("after the double-click: {e}"))?;
    let at = spot_noted(&EXPLORER, &w, "filled")?;
    let (filled, monitor) = (w.frame(), w.monitor());
    // Down, hardly sideways: half on a screen of another scaling, Windows resizes it. With the follow moves the pointer stays 150 px or more from every edge.
    let to = POINT {
        x: at.x.min(monitor.right - 150),
        y: monitor.top + 250,
    };
    let by = (to.x - at.x, to.y - at.y);
    note(format!(
        "File Explorer: filled {}, dragged from ({}, {}) by {by:?}",
        rect_text(filled),
        at.x,
        at.y
    ));
    sized_when_let_go(&s, &w, at, by, before).map_err(|e| format!("dragged: {e}"))?;
    finish(&s)
}

/// From Enter in the address bar to the double-click: Explorer is busy with the folder by then.
const ENTER_TO_CLICK: Duration = Duration::from_millis(20);

/// wingspan's old synchronous limit: an answer later than this missed it on the base build.
const BUSY_MS: u128 = 50;

/// The probe and the watch after the double-click give up after this.
const PROBE_LIMIT: Duration = Duration::from_secs(3);

/// A folder Explorer is busy with for a while: `WINGSPAN_E2E_BUSY_DIR` if set, else System32.
fn busy_folder() -> Result<PathBuf, String> {
    let dir = std::env::var_os("WINGSPAN_E2E_BUSY_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let root = std::env::var_os("SystemRoot").filter(|root| !root.is_empty());
            PathBuf::from(root.unwrap_or_else(|| r"C:\Windows".into())).join("System32")
        });
    ensure!(dir.is_dir(), "set-up: no busy folder {}", dir.display());
    Ok(dir)
}

/// Keys go to the window in front: it must be `w` or a window of it, else a set-up failure.
fn in_front(w: &TestWindow) -> Result<(), String> {
    let front = foreground();
    // SAFETY: plain queries.
    let (root, owner) = unsafe {
        (
            GetAncestor(front, GA_ROOT),
            GetAncestor(front, GA_ROOTOWNER),
        )
    };
    ensure!(
        [front, root, owner].contains(&w.hwnd()),
        "set-up: foreground is {}, not File Explorer {}",
        foreground_text(),
        describe(w.hwnd())
    );
    Ok(())
}

/// From a thread of its own: how long `hwnd` took to answer a hit-test at `at`, `None` if it did not.
fn time_hit_test(hwnd: HWND, at: POINT) -> JoinHandle<(Option<Duration>, Duration)> {
    // MAKELPARAM(x, y), as wingspan sends it; a handle crosses threads as a number.
    let lparam = ((u32::from(at.y as u16) << 16) | u32::from(at.x as u16)) as isize;
    let window = hwnd.0 as isize;
    thread::spawn(move || {
        let started = Instant::now();
        let mut hit = 0usize;
        // SAFETY: plain call from a thread with no windows; `hit` outlives it.
        let answered = unsafe {
            SendMessageTimeoutW(
                HWND(window as *mut _),
                WM_NCHITTEST,
                WPARAM(0),
                LPARAM(lparam),
                SMTO_ABORTIFHUNG,
                PROBE_LIMIT.as_millis() as u32,
                Some(&mut hit),
            )
        }
        .0 != 0;
        (answered.then(|| started.elapsed()), started.elapsed())
    })
}

/// A File Explorer busy with a folder it was just sent to still fills on a title double-click.
pub fn fill_busy_explorer_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    let folder = busy_folder()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(&EXPLORER)?;
    let id = log_id(&w);
    let before = w.frame();
    // Found while it is idle, kept relative to the window: busy, it cannot be asked.
    let at = spot_noted(&EXPLORER, &w, "idle")?;
    let offset = (at.x - before.left, at.y - before.top);
    let under = hit_chain(at, 500)
        .first()
        .map(|h| h.window)
        .ok_or_else(|| format!("set-up: no window under ({}, {})", at.x, at.y))?;
    let fills = logged("fill", &id).len();
    in_front(&w)?;
    chord(&[VK_MENU, VK_D]);
    thread::sleep(Duration::from_millis(300));
    in_front(&w)?;
    type_text(&folder.display().to_string());
    thread::sleep(Duration::from_millis(200));
    let frame = w.frame();
    let spot = POINT {
        x: frame.left + offset.0,
        y: frame.top + offset.1,
    };
    in_front(&w)?;
    chord(&[VK_RETURN]);
    thread::sleep(ENTER_TO_CLICK);
    double_click_at(spot);
    let clicked = Instant::now();
    // At most a few ms apart from wingspan's ask: it adds one hit-test's work to Explorer's queue.
    let probe = time_hit_test(under, spot);
    let work = w.work_area();
    // Window state from DWM and its style only: nothing is sent to Explorer.
    let (mut maximized_ms, mut moved_ms) = (None, None);
    while clicked.elapsed() < PROBE_LIMIT {
        let ms = clicked.elapsed().as_millis();
        let (maximized, now) = (w.is_maximized(), w.frame());
        if maximized_ms.is_none() && maximized {
            maximized_ms = Some(ms);
        }
        if moved_ms.is_none() && now != frame {
            moved_ms = Some(ms);
        }
        // Moved and filled: nothing more to time (a maximize left as it is waits out the limit).
        if moved_ms.is_some() && !maximized && near(now, work) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let (answer, waited) = probe.join().unwrap_or((None, Duration::ZERO));
    let shown = |ms: Option<u128>| ms.map_or("never".to_owned(), |ms| format!("{ms} ms"));
    let answered = answer.map_or(format!("no answer in {} ms", waited.as_millis()), |t| {
        format!("{} ms", t.as_millis())
    });
    let timing = format!(
        " in {}; spot ({}, {}) on {:#x}, Explorer answered a hit-test after the double-click in {answered}; maximized {} and first moved {} after the double-click; frame before {}",
        folder.display(),
        spot.x,
        spot.y,
        under.0 as usize,
        shown(maximized_ms),
        shown(moved_ms),
        rect_text(frame)
    );
    note(format!("busy File Explorer{timing}"));
    match answer {
        Some(t) if t.as_millis() < BUSY_MS => {
            return Err(format!(
                "set-up: Explorer answered in {} ms, not busy{timing}{}",
                t.as_millis(),
                fill_story(&w, work)
            ));
        }
        Some(t) if t < HIT_LIFE => {}
        _ => {
            return Err(format!(
                "set-up: Explorer busy past wingspan's {} ms hit-test life (full screen by design): {answered}{timing}{}",
                HIT_LIFE.as_millis(),
                fill_story(&w, work)
            ));
        }
    }
    filled_again(&s, &w, fills).map_err(|e| {
        format!(
            "after the busy double-click: {e}{timing}{}",
            fill_story(&w, work)
        )
    })?;
    settle(EXPLORER.name, &w)?;
    let at = spot_noted(&EXPLORER, &w, "filled, idle again")?;
    double_click_at(at);
    unfilled(&s, &w, before, 1).map_err(|e| {
        format!(
            "after the second double-click: {e}{timing}{}",
            fill_story(&w, work)
        )
    })?;
    finish(&s)
}
