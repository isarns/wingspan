//! Real apps: File Explorer, whose title bar is a child window, and Google Chrome.

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowRect, HTCAPTION, IsWindow, IsWindowVisible, PostMessageW,
    SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE, WM_NULL,
};
use windows::core::{HSTRING, PCWSTR};
use wingspan::decide::app_label;
use wingspan::desktops::version_string;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::scenarios_drag::dragged_away;
use crate::windows::*;

/// How to start a real app and know its top-level window.
struct RealApp {
    name: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    class: &'static str,
    /// Its process's exe file name, any case.
    exe: &'static str,
}

const EXPLORER: RealApp = RealApp {
    name: "File Explorer",
    program: "explorer.exe",
    // An empty folder: a full one keeps Explorer too busy for wingspan's hit-test for a while.
    args: &[r"C:\Users\Public\Videos"],
    class: "CabinetWClass",
    exe: "explorer.exe",
};

const CHROME: RealApp = RealApp {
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

/// Closes a real app's window however the scenario ends.
struct Closes(HWND);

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
    let class = HSTRING::from(app.class);
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries.
    while let Ok(next) = unsafe { FindWindowExW(HWND::default(), after, &class, PCWSTR::null()) } {
        after = next;
        let mut rect = RECT::default();
        // SAFETY: plain queries; `rect` outlives them.
        let shown =
            unsafe { IsWindowVisible(next).as_bool() && GetWindowRect(next, &mut rect).is_ok() };
        if shown
            && rect.right - rect.left > 300
            && rect.bottom - rect.top > 200
            && exe_name(window_pid(next)).eq_ignore_ascii_case(app.exe)
        {
            found.push(next);
        }
    }
    found
}

/// A new window of `app`, normal, at a known place on the primary screen, past its opening grace.
fn open(app: &RealApp) -> Result<(TestWindow, Closes), String> {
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

/// Kept from the screen's right edge while dragging: there Snap would take the window.
const EDGE_ROOM: i32 = 40;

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

/// Filled by this gesture: its frame the work area, one more `fill` line than `fills`, no desktop added.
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
        ensure!(desktop_of(w.hwnd()) == Some(s.home), "the window left home");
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
        let frame = w.frame();
        click_at(POINT {
            x: frame.right - 69,
            y: frame.top + 15,
        });
        entered(&w, s.home, &s.desktops).map_err(|e| format!("after the maximize button: {e}"))?;
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("restored: {e}"))?;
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
    // Full screen and back (the restore path) is left to M8's new engine.
    fills_by_title_double_click(ctx, &EXPLORER, false)
}

pub fn fill_chrome_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    fills_by_title_double_click(ctx, &CHROME, true)
}

/// File Explorer dragged by its tab row to the top fills; a double-click puts it back where the drag began.
pub fn fill_explorer_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(&EXPLORER)?;
    let id = log_id(&w);
    let before = w.frame();
    let at = spot_noted(&EXPLORER, &w, "normal")?;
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
    let at = spot_noted(&EXPLORER, &w, "filled")?;
    double_click_at(at);
    unfilled(&s, &w, before, 0).map_err(|e| format!("after the double-click: {e}"))?;
    finish(&s)
}

/// File Explorer filled, dragged away by its title row (a child that says HTCAPTION): its size back.
pub fn fill_explorer_drag_away_gives_back_its_size(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _closes) = open(&EXPLORER)?;
    let id = log_id(&w);
    let before = w.frame();
    let at = spot_noted(&EXPLORER, &w, "normal")?;
    let fills = logged("fill", &id).len();
    double_click_at(at);
    filled_again(&s, &w, fills).map_err(|e| format!("after the double-click: {e}"))?;
    let at = spot_noted(&EXPLORER, &w, "filled")?;
    // Down and right; its spot is near the buttons, so the right is cut to stay off the edge.
    let by = (150.min(w.monitor().right - EDGE_ROOM - at.x), 150);
    let want = (before.right - before.left, before.bottom - before.top);
    note(format!(
        "File Explorer: before the Fill {}, dragged from ({}, {}) by {by:?}",
        rect_text(before),
        at.x,
        at.y
    ));
    dragged_away(&s, &w, at, by, want).map_err(|e| format!("dragged away: {e}"))?;
    finish(&s)
}
