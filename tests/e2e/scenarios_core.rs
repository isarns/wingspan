//! The scenarios for rules 1 to 3, and Fill, with the default settings.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::MONITORINFO;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_LWIN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, PostMessageW, SW_MAXIMIZE, SW_RESTORE, SetCursorPos, WM_POWERBROADCAST,
    WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK,
};
use wingspan::decide::{
    Bounds, FILL_SETTLE, GESTURE_WINDOW, HIT_LIFE, at_old_size, is_own_desktop_name,
    own_desktop_name,
};
use wingspan::settings::Animation;
use wingspan::watch::RESTORE_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::{HeldThread, MAC};
use crate::scenarios_life::lines_starting;
use crate::taskbar::{left, primary, screens, shown, taskbar_on, topmost};
use crate::windows::*;

pub fn starts_and_quits(ctx: &Ctx) -> Result<(), String> {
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
        lines
            .get(1)
            .is_some_and(|l| l.starts_with("keeper: started (pid ")),
        "second log line {:?}, want `keeper: started (pid …)`",
        lines.get(1)
    );
    ensure!(
        lines.get(2) == Some(&ready),
        "third log line {:?}, want {ready:?}",
        lines.get(2)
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

pub fn second_copy_exits(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let mut app = App::start(&ctx.app);
    let before = log_text();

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

    let after = log_text();
    let started = format!("wingspan {} started", env!("CARGO_PKG_VERSION"));
    ensure!(
        after.starts_with(&before) && after.matches(&started).count() == 1,
        "the second copy wrote to the log: {after:?}"
    );
    app.quit();
    finish(&s)
}

/// Windows keeps the invisible marker in a desktop name exactly.
pub fn marker_round_trip(_: &Ctx) -> Result<(), String> {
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

pub fn driver_controls_windows(_: &Ctx) -> Result<(), String> {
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

/// The taskbar readers: both screens' taskbars, shown, then Explorer's own rule lowering one.
pub fn driver_reads_taskbars(_: &Ctx) -> Result<(), String> {
    let all = screens();
    ensure!(all.len() == 2, "screens: {}, want 2: {all:?}", all.len());
    let primary = primary().ok_or("no primary screen")?;
    let left = left().ok_or("no screen holds (-512, 384)")?;
    let main = taskbar_on(&primary.device)
        .ok_or_else(|| format!("no taskbar on the primary {}", primary.device))?;
    let side = taskbar_on(&left.device)
        .ok_or_else(|| format!("no taskbar on the left screen {}", left.device))?;
    ensure!(
        main.class == "Shell_TrayWnd"
            && side.class == "Shell_SecondaryTrayWnd"
            && main.device == primary.device
            && side.device == left.device,
        "taskbars {:?} on {} and {:?} on {}, want Shell_TrayWnd on {} and Shell_SecondaryTrayWnd on {}",
        main.class,
        main.device,
        side.class,
        side.device,
        primary.device,
        left.device
    );
    let both_shown = || shown(&main) && shown(&side);
    ensure!(
        wait_until(TIMEOUT, both_shown),
        "with no full-screen window: primary shown {}, left shown {}",
        shown(&main),
        shown(&side)
    );

    let exe = renamed_driver("e2e-probe-fs.exe");
    let place = RECT {
        left: left.work.left + 100,
        top: left.work.top + 80,
        right: left.work.left + 740,
        bottom: left.work.top + 500,
    };
    let framed_flags = ["--frame", &frame_arg(place)];
    let mut framed = TestWindow::open_helper(
        "e2e reads taskbars framed",
        &Helper {
            exe: Some(&exe),
            flags: &framed_flags,
            no_wait: true,
            ..Default::default()
        },
    );
    ensure!(
        framed.frame() == place,
        "--frame {place:?}: the visible frame is {:?}",
        framed.frame()
    );
    framed.close();

    let full = primary.monitor;
    let full_flags = ["--borderless", "--frame", &frame_arg(full)];
    let mut fs = TestWindow::open_helper(
        "e2e reads taskbars full",
        &Helper {
            exe: Some(&exe),
            flags: &full_flags,
            no_wait: true,
            ..Default::default()
        },
    );
    ensure!(
        fs.rect() == full,
        "--borderless --frame {full:?}: the window rect is {:?}",
        fs.rect()
    );
    ensure!(
        wait_until(TIMEOUT, || !shown(&main)),
        "a full-screen window in front ({}), yet the primary taskbar is still shown (topmost {})",
        foreground_text(),
        topmost(&main)
    );
    ensure!(
        shown(&side),
        "a full-screen window on the primary lowered the left taskbar too"
    );
    fs.close();
    ensure!(
        wait_until(TIMEOUT, both_shown),
        "after the full-screen window closed: primary shown {}, left shown {}",
        shown(&main),
        shown(&side)
    );
    Ok(())
}

pub fn maximize_by_api(w: &TestWindow) {
    w.show(SW_MAXIMIZE);
}

pub fn restore_by_api(w: &TestWindow) {
    w.show(SW_RESTORE);
}

/// Full screen by `enter`, then left by `leave`: back at its old frame, its screen's windows shown.
fn round_trip(
    ctx: &Ctx,
    title: &str,
    enter: fn(&TestWindow),
    leave: fn(&TestWindow),
) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let home = TestWindow::open(&format!("{title} home"));
    let w = TestWindow::open(title);
    let old = w.frame();
    let entering = Instant::now();
    enter(&w);
    full_screen(&w).map_err(|e| format!("after the maximize: {e}"))?;
    let there = entering.elapsed().saturating_sub(FOCUS_HOLD);
    let leaving = Instant::now();
    leave(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    let back = leaving.elapsed().saturating_sub(FOCUS_HOLD);
    ensure!(!is_cloaked(home.hwnd()), "the home window is still cloaked");
    // Both include the driver's input and its polling (10 ms by default).
    note(format!(
        "full screen in {} ms, home in {} ms",
        there.as_millis(),
        back.as_millis()
    ));
    finish(&s)
}

pub fn maximize_by_api_enters(ctx: &Ctx) -> Result<(), String> {
    if ctx.task_view.is_some() {
        // Win+Tab is wingspan's now: without its keyboard hook it is still Task View.
        set_no_keys_hook(true);
        set_no_task_view(true);
    }
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e maximize");
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    if let Some(pause) = ctx.task_view {
        chord(&[VK_LWIN, VK_TAB]);
        thread::sleep(pause);
        chord(&[VK_ESCAPE]);
        if !wait_until(TIMEOUT, || foreground() == w.hwnd()) {
            w.activate();
        }
    }
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

pub fn maximize_by_win_up(ctx: &Ctx) -> Result<(), String> {
    round_trip(ctx, "e2e win up", TestWindow::win_up, leave_by_api)
}

pub fn bounds(r: RECT) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// [`near`], but the right and bottom edges may also fall up to `short` px inside.
fn near_short(frame: RECT, work: RECT, short: i32) -> bool {
    let within = |edge: i32, want: i32, inside: i32| (want - inside - 1..=want + 1).contains(&edge);
    within(frame.left, work.left, 0)
        && within(frame.top, work.top, 0)
        && within(frame.right, work.right, short)
        && within(frame.bottom, work.bottom, short)
}

/// A normal window whose frame is `work`, shown, no space added, filled once.
pub fn filled(s: &Start, w: &TestWindow, work: RECT) -> Result<(), String> {
    filled_short(Some(s), w, work, 0)
}

/// [`filled`] with Explorer away: no desktop API, so no [`at_start`] (spaces, desktops and journal unchecked).
pub fn filled_shell_away(w: &TestWindow, work: RECT) -> Result<(), String> {
    filled_short(None, w, work, 0)
}

/// [`filled`] for an app that sizes itself in steps: right and bottom up to `short` px inside.
fn filled_short(s: Option<&Start>, w: &TestWindow, work: RECT, short: i32) -> Result<(), String> {
    let id = log_id(w);
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near_short(frame, work, short),
            "the window's frame is {frame:?}, want the work area {work:?} (right, bottom up to {short} px inside)"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        if let Some(s) = s {
            at_start(s)?;
        }
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let fills = logged("fill", &id);
        ensure!(fills.len() == 1, "fill lines {fills:?}, want one");
        Ok(())
    })
}

/// A filled window put back by a second Fill: its frame `before` (± `slack`), shown, never entered.
pub fn unfilled(s: &Start, w: &TestWindow, before: RECT, slack: u32) -> Result<(), String> {
    let id = log_id(w);
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near_by(frame, before, slack),
            "the window's frame is {frame:?}, want {before:?} (±{slack}) as before the fill"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        Ok(())
    })
}

/// A test window moved onto the left screen, with its work area; with one screen, a set-up failure.
pub fn open_on_left_screen(title: &str) -> Result<(TestWindow, RECT), String> {
    let work = left_screen()
        .ok_or("set-up: no screen left of the primary")?
        .work;
    let w = TestWindow::open(title);
    w.place(work.left + 160, work.top + 120, 640, 420);
    Ok((w, work))
}

pub fn fill_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e fill double click");
    w.double_click_title();
    filled(&s, &w, w.work_area())?;
    finish(&s)
}

pub fn maximize_by_button_click(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e button",
        TestWindow::click_maximize_button,
        leave_by_api,
    )
}

pub fn fill_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e fill drag");
    w.drag_to_top();
    filled(&s, &w, w.work_area())?;
    finish(&s)
}

/// A double-click on a filled window puts back the frame it had, as on a Mac.
pub fn fill_toggles_back(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e fill toggles");
    let before = w.frame();
    w.double_click_title();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the first double-click: {e}"))?;
    w.double_click_title();
    unfilled(&s, &w, before, 1).map_err(|e| format!("after the second double-click: {e}"))?;
    finish(&s)
}

/// After a drag to the top, a double-click puts it back where the drag began, as Windows does.
pub fn fill_by_drag_toggles_back(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e fill drag toggles");
    let before = w.frame();
    w.drag_to_top();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the drag: {e}"))?;
    w.double_click_title();
    unfilled(&s, &w, before, 0).map_err(|e| format!("after the double-click: {e}"))?;
    finish(&s)
}

/// A `--custom-frame` helper (as Terminal, Chrome): DWM must measure it unlike a standard frame.
pub fn open_custom_frame(title: &str, flags: &[&str]) -> Result<TestWindow, String> {
    let w = TestWindow::open_helper(
        title,
        &Helper {
            flags,
            ..Helper::default()
        },
    );
    let (rect, frame) = (w.rect(), w.frame());
    let insets = [
        frame.left - rect.left,
        frame.top - rect.top,
        rect.right - frame.right,
        rect.bottom - frame.bottom,
    ];
    note(format!(
        "{title}: window {rect:?}, frame {frame:?}, frame inside it by {insets:?} (l, t, r, b)"
    ));
    // A standard frame: invisible borders left, right and bottom, as wide, none at the top.
    let standard =
        insets[0] > 0 && insets[1] == 0 && insets[2] == insets[0] && insets[3] == insets[0];
    ensure!(
        w.custom_frame() && !standard,
        "set-up: DWM measures the custom frame as a standard one: window {rect:?}, frame {frame:?}"
    );
    Ok(w)
}

/// What a custom-frame Fill failure needs: the frames, the work area, and the window's log lines.
pub fn fill_story(w: &TestWindow, work: RECT) -> String {
    let id = log_id(w);
    let lines: Vec<String> = log_lines()
        .into_iter()
        .filter(|line| line.split(' ').any(|token| token == id))
        .collect();
    format!(
        "; frame {:?}, window {:?}, work area {work:?}, maximized {}; its log lines: {lines:?}",
        w.frame(),
        w.rect(),
        w.is_maximized()
    )
}

/// A custom-frame window dragged to the top is filled; a double-click puts it back where it was.
pub fn fill_by_drag_borderless_toggles_back(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = open_custom_frame("e2e fill drag borderless", &["--custom-frame"])?;
    let (before, work) = (w.frame(), w.work_area());
    w.drag_to_top();
    filled(&s, &w, work).map_err(|e| format!("after the drag: {e}{}", fill_story(&w, work)))?;
    w.double_click_title();
    unfilled(&s, &w, before, 0)
        .map_err(|e| format!("after the double-click: {e}{}", fill_story(&w, work)))?;
    finish(&s)
}

/// The smallest step of the stepped window.
const SIZE_STEP: i32 = 7;

/// The first step from [`SIZE_STEP`] up that leaves the window visibly short of `work`.
fn step_off(work: RECT) -> i32 {
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    (SIZE_STEP..)
        .find(|step| wide % step > 2 || tall % step > 2)
        .unwrap_or(SIZE_STEP)
}

/// In steps (a terminal's cells) its Fill lands a few pixels short of the work area: still filled.
pub fn fill_by_drag_borderless_stepped_toggles_back(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let step = step_off(primary_screen().work);
    let w = open_custom_frame(
        "e2e fill drag stepped",
        &["--custom-frame", "--size-step", &step.to_string()],
    )?;
    let (before, work) = (w.frame(), w.work_area());
    w.drag_to_top();
    filled_short(Some(&s), &w, work, step - 1)
        .map_err(|e| format!("after the drag: {e}{}", fill_story(&w, work)))?;
    // What the flag is for: DWM measures the filled window off the work area.
    let frame = w.frame();
    ensure!(
        !near(frame, work),
        "set-up: filled exactly to the work area {work:?}, so nothing off it to test"
    );
    note(format!("filled at {frame:?}, the work area is {work:?}"));
    w.double_click_title();
    unfilled(&s, &w, before, 0)
        .map_err(|e| format!("after the double-click: {e}{}", fill_story(&w, work)))?;
    finish(&s)
}

/// DISPLAY2 if its work area is its whole monitor, else the primary with the taskbar hiding.
fn taskbar_less_screen() -> Result<(RECT, Option<AutoHide>), String> {
    let whole = |m: &MONITORINFO| m.rcWork == m.rcMonitor;
    if let Some(left) = monitor_info_at(POINT { x: -512, y: 384 }).filter(whole) {
        note(format!(
            "DISPLAY2 has no taskbar: work area {}",
            rect_text(left.rcWork)
        ));
        return Ok((left.rcMonitor, None));
    }
    if let Some(primary) = primary_monitor().filter(whole) {
        note(format!(
            "the primary has no taskbar: work area {}",
            rect_text(primary.rcWork)
        ));
        return Ok((primary.rcMonitor, None));
    }
    let hiding = AutoHide::primary()?;
    let primary = primary_monitor().ok_or("set-up: no primary monitor")?;
    Ok((primary.rcMonitor, Some(hiding)))
}

/// A caption-less window filled to a taskbar-less screen looks fullscreen: it still toggles back.
pub fn fill_borderless_filled_window_toggles_back(ctx: &Ctx) -> Result<(), String> {
    // Before wingspan starts: it reads the work area at each Fill, but the screen is set up first.
    let (monitor, _hiding) = taskbar_less_screen()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = open_custom_frame(
        "e2e fill caption-less toggles",
        &["--custom-frame", "--captionless"],
    )?;
    ensure!(
        !w.has_caption(),
        "set-up: the --captionless window still has WS_CAPTION"
    );
    w.place(monitor.left + 160, monitor.top + 120, 640, 420);
    let (before, work) = (w.frame(), w.work_area());
    ensure!(
        work == monitor,
        "set-up: the window's work area is {}, want its whole monitor {}",
        rect_text(work),
        rect_text(monitor)
    );
    w.double_click_title();
    filled(&s, &w, work)
        .map_err(|e| format!("after the first double-click: {e}{}", fill_story(&w, work)))?;
    // What R20 is about: exactly its monitor and no caption, as a fullscreen window looks.
    let rect = w.rect();
    ensure!(
        rect == monitor && !w.has_caption(),
        "set-up: filled at {} (caption: {}), not exactly its monitor {} with no caption, so nothing to test",
        rect_text(rect),
        w.has_caption(),
        rect_text(monitor)
    );
    note(format!(
        "filled at {}: its whole monitor, no caption",
        rect_text(rect)
    ));
    w.double_click_title();
    unfilled(&s, &w, before, 1)
        .map_err(|e| format!("after the second double-click: {e}{}", fill_story(&w, work)))?;
    finish(&s)
}

/// Filled beside a taskbar, a caption-less window is as big as its maximize makes it: the double-click that puts it back does not wait for it to grow.
pub fn fill_borderless_filled_window_goes_back_at_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = open_custom_frame(
        "e2e fill caption-less at once",
        &["--custom-frame", "--captionless"],
    )?;
    let (before, work) = (w.frame(), w.work_area());
    ensure!(
        !w.has_caption() && work != w.monitor(),
        "set-up: caption {}, work area {}",
        w.has_caption(),
        rect_text(work)
    );
    thread::sleep(OPEN_WAIT);
    let waits = || {
        let start = format!("maximized {} still growing", log_id(&w));
        log_lines().iter().filter(|l| l.starts_with(&start)).count()
    };
    for round in 1..=3 {
        w.double_click_title();
        filled(&s, &w, work).map_err(|e| format!("round {round}: {e}"))?;
        // From its old size it may be seen before it has grown, and is waited for.
        let waited = waits();
        w.double_click_title();
        unfilled(&s, &w, before, 1).map_err(|e| format!("round {round}, back: {e}"))?;
        ensure!(
            waits() == waited,
            "round {round}: waited for it to grow: {:?}",
            log_lines()
        );
    }
    finish(&s)
}

/// A busy app that maximizes 1.5 s after the double-click: still the double-click's, a Fill.
pub fn fill_slow_app(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e fill slow app",
        &Helper {
            flags: &["--slow-double-click-ms", "1500"],
            ..Helper::default()
        },
    );
    w.double_click_title();
    filled(&s, &w, w.work_area())?;
    finish(&s)
}

/// Busy for longer than [`GESTURE_WINDOW`]: no longer the double-click's; the log says so.
pub fn fill_too_slow_is_full_screen(ctx: &Ctx) -> Result<(), String> {
    let busy = GESTURE_WINDOW + Duration::from_millis(600);
    let ms = busy.as_millis().to_string();
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e fill too slow",
        &Helper {
            flags: &["--slow-double-click-ms", &ms],
            ..Helper::default()
        },
    );
    let old = w.frame();
    w.double_click_title();
    // An instant enter covers it within milliseconds: the poll may only see the cover.
    ensure!(
        wait_until(busy + TIMEOUT, || w.is_maximized()
            || covers(w.frame(), w.monitor())),
        "set-up: the window did not maximize"
    );
    full_screen(&w)?;
    let stale = format!("fill: gesture on {} stale ms=", log_id(&w));
    let told = lines_starting(&stale);
    ensure!(
        told.len() == 1,
        "want one {stale:?} line: {:?}",
        log_lines()
    );
    note(&told[0]);
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// Four times the 50 ms the hook once waited for each hit-test, and well within [`HIT_LIFE`].
const LATE_HIT_TEST: Duration = Duration::from_millis(200);

/// Its hit-test lines in wingspan's log (asked again later, answered late, unanswered).
fn hit_test_lines(w: &TestWindow) -> Vec<String> {
    lines_starting(&format!("fill: hit-test on {} ", log_id(w)))
}

/// The app answers wingspan's hit-test late, but answers: the double-click is still a Fill.
pub fn fill_late_hit_test(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let ms = LATE_HIT_TEST.as_millis().to_string();
    let w = TestWindow::open_helper(
        "e2e fill late hit-test",
        &Helper {
            flags: &["--hit-test-ms", &ms],
            ..Helper::default()
        },
    );
    let work = w.work_area();
    // The driver's own check of the caption point is one of the late hit-tests.
    let point = w.caption_point();
    let asked = w.sent_hit_tests();
    double_click_at(point);
    ensure!(
        wait_until(TIMEOUT, || w.sent_hit_tests() > asked),
        "set-up: wingspan never asked the window to hit-test the double-click ({asked} asked, all the driver's)"
    );
    filled(&s, &w, work).map_err(|e| {
        format!(
            "{e}; its hit-test lines {:?}{}",
            hit_test_lines(&w),
            fill_story(&w, work)
        )
    })?;
    note(format!(
        "answered {} ms late; its hit-test lines: {:?}",
        LATE_HIT_TEST.as_millis(),
        hit_test_lines(&w)
    ));
    finish(&s)
}

/// Past [`HIT_LIFE`] and under Windows' 5 s "not responding": a hung app's hit-test.
const HUNG_HIT_TEST: Duration = Duration::from_millis(4000);

/// A dragged window lands this soon after the button is let go, or the input lagged.
const NO_LAG: Duration = Duration::from_millis(500);

/// Wingspan's hook thread checks every 3 s: by this long after the last move, it has looked.
const HOOK_LOOKED: Duration = Duration::from_millis(3500);

/// A hung app's hit-test holds nothing: another window drags at once, and the hook stays set.
pub fn fill_hung_hit_test_does_not_hold_the_hook(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e dragged while one hangs");
    b.place(540, 380, 420, 300);
    let ms = HUNG_HIT_TEST.as_millis().to_string();
    let h = TestWindow::open_helper(
        "e2e hung hit-test",
        &Helper {
            flags: &["--hit-test-ms", &ms],
            ..Helper::default()
        },
    );
    h.place(40, 40, 440, 300);
    let h_id = log_id(&h);
    // Both found first: the driver's own hit-test of the hung window takes as long as wingspan's.
    let from = b.caption_point();
    let at = h.caption_point();
    let asked = h.sent_hit_tests();
    let start = b.rect();
    let (dx, dy) = (-60, 30);
    let to = POINT {
        x: from.x + dx,
        y: from.y + dy,
    };
    let want = RECT {
        left: start.left + dx,
        top: start.top + dy,
        right: start.right + dx,
        bottom: start.bottom + dy,
    };
    double_click_at(at);
    let clicked = Instant::now();
    // Across the screen to the other window, as a mouse goes.
    for step in 1..=10 {
        move_to(POINT {
            x: at.x + (from.x - at.x) * step / 10,
            y: at.y + (from.y - at.y) * step / 10,
        });
        thread::sleep(Duration::from_millis(10));
    }
    drag_holding(from, to, || Ok(()))?;
    let let_go = Instant::now();
    let mut seen = b.rect();
    let landed = wait_until(NO_LAG, || {
        seen = b.rect();
        near_by(seen, want, 2)
    });
    let lag = let_go.elapsed();
    let hung_for = clicked.elapsed();
    ensure!(
        landed,
        "the other window, dragged by ({dx}, {dy}) from {}, is at {} {} ms after the button was let go, want {}: the input lagged",
        rect_text(start),
        rect_text(seen),
        lag.as_millis(),
        rect_text(want)
    );
    ensure!(
        foreground() == b.hwnd(),
        "the other window's title press did not bring it to the front (foreground: {})",
        foreground_text()
    );
    ensure!(
        h.sent_hit_tests() > asked,
        "set-up: wingspan never asked the hung window to hit-test the double-click ({asked} asked, all the driver's)"
    );
    ensure!(
        hung_for < HUNG_HIT_TEST && !h.is_maximized(),
        "set-up: the drag ended {} ms after the double-click (maximized: {}), not while the {} ms hit-test hung",
        hung_for.as_millis(),
        h.is_maximized(),
        HUNG_HIT_TEST.as_millis()
    );
    note(format!(
        "the other window landed {} ms after its button was let go, {} ms after the double-click on the hung one",
        lag.as_millis(),
        hung_for.as_millis()
    ));
    // Awake again it takes its double-click: maximized, as no gesture came in time.
    ensure!(
        wait_until(HUNG_HIT_TEST + TIMEOUT, || h.is_maximized()),
        "the hung window did not maximize once awake; its log lines: {:?}",
        hit_test_lines(&h)
    );
    let dropped = wait_for(TIMEOUT, || {
        let lines = hit_test_lines(&h);
        ensure!(
            !lines.is_empty(),
            "no `fill: hit-test on {h_id} … no Fill` line for its hit-test, {} ms late",
            HUNG_HIT_TEST.as_millis()
        );
        Ok(lines)
    })?;
    note(format!("{dropped:?}"));
    thread::sleep(HOOK_LOOKED.saturating_sub(let_go.elapsed()));
    let lost = lines_starting("fill: hook lost");
    ensure!(lost.is_empty(), "the hook was lost: {lost:?}");
    let fills = logged("fill", &h_id);
    ensure!(
        fills.is_empty(),
        "the hung window was filled, though its answer came after {} ms: {fills:?}",
        HIT_LIFE.as_millis()
    );
    // Full screen as without wingspan's Fill: its own space if in front, else left alone.
    let entered_h = !logged("enter", &h_id).is_empty();
    note(format!(
        "the hung window, maximized: {}",
        if entered_h {
            "entered (it was in front)"
        } else {
            "left alone (the other window was in front)"
        }
    ));
    if entered_h {
        leave_by_api(&h);
        left_full_screen_anywhere(&h).map_err(|e| format!("the hung window, left: {e}"))?;
    } else {
        restore_by_api(&h);
        ensure!(
            wait_until(TIMEOUT, || !h.is_maximized()),
            "set-up: the hung window did not restore"
        );
    }
    finish(&s)
}

/// At negative x, where workspace and screen coordinates could be mixed up.
pub fn fill_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, work) = open_on_left_screen("e2e fill left screen")?;
    let before = w.frame();
    w.double_click_title();
    filled(&s, &w, work).map_err(|e| format!("after the first double-click: {e}"))?;
    w.double_click_title();
    unfilled(&s, &w, before, 1).map_err(|e| format!("after the second double-click: {e}"))?;
    finish(&s)
}

pub fn fill_by_drag_to_top_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, work) = open_on_left_screen("e2e fill drag left screen")?;
    w.drag_to_top();
    filled(&s, &w, work)?;
    finish(&s)
}

/// An appbar's room: clear of the test windows (from 160, 120) and their captions.
const APPBAR_PX: i32 = 100;

/// A Fill's border guess (8 px against a real 7) lands this close; a wrong offset lands 100 px off.
const LANDING_SLACK: u32 = 2;

/// Its moves since move `mark`, for a failure.
fn moves_since(w: &TestWindow, mark: usize) -> Vec<String> {
    let moves = w.moves();
    moves[mark.min(moves.len())..]
        .iter()
        .map(|&(r, maximized)| format!("{}{}", rect_text(r), if maximized { " max" } else { "" }))
        .collect()
}

/// Since move `mark`: every normal rect near where it ended (a correction hides a wrong landing).
fn went_straight(w: &TestWindow, mark: usize, work: RECT) -> Result<(), String> {
    let moves = w.moves();
    let since = &moves[mark.min(moves.len())..];
    ensure!(
        !since.is_empty(),
        "set-up: its window procedure saw no move since the gesture"
    );
    let end = w.rect();
    // A maximized rect covers the work area, even if its style says so a step late.
    let covers = |r: RECT| {
        r.left <= work.left && r.top <= work.top && r.right >= work.right && r.bottom >= work.bottom
    };
    let astray: Vec<String> = since
        .iter()
        .filter(|&&(r, maximized)| !maximized && !covers(r) && !near_by(r, end, LANDING_SLACK))
        .map(|&(r, _)| rect_text(r))
        .collect();
    ensure!(
        astray.is_empty(),
        "the window passed {astray:?} on its way to {} (work area {}); its moves since: {:?}",
        rect_text(end),
        rect_text(work),
        moves_since(w, mark)
    );
    Ok(())
}

/// Filled by a double-click (or a drag to the top), back by a double-click: straight, exactly.
fn round_trip_straight(s: &Start, w: &TestWindow, work: RECT, drag: bool) -> Result<(), String> {
    let gesture = if drag {
        "a drag to the top"
    } else {
        "a double-click"
    };
    let story = |mark| {
        format!(
            "{}; its moves since: {:?}",
            fill_story(w, work),
            moves_since(w, mark)
        )
    };
    let before = w.frame();
    let start = w.moves().len();
    let mut mark = start;
    if drag {
        w.drag_to_top();
        // The drag's own moves are not the Fill's.
        mark = w.moves().len();
    } else {
        w.double_click_title();
    }
    filled(s, w, work).map_err(|e| {
        // No maximize, no Fill: Windows snapped elsewhere, or not at all.
        let maximized = w.moves().iter().skip(start).any(|&(_, m)| m);
        let setup = if maximized {
            ""
        } else {
            "set-up: Windows never maximized it; "
        };
        format!("after {gesture}: {setup}{e}{}", story(mark))
    })?;
    went_straight(w, mark, work).map_err(|e| format!("after {gesture}: {e}"))?;
    let mark = w.moves().len();
    w.double_click_title();
    unfilled(s, w, before, 0)
        .map_err(|e| format!("after {gesture}, a double-click: {e}{}", story(mark)))?;
    went_straight(w, mark, work).map_err(|e| format!("after {gesture}, a double-click: {e}"))?;
    Ok(())
}

/// The primary's work area starts `APPBAR_PX` in on `edge`: what `WINDOWPLACEMENT` is offset by.
fn fill_with_appbar(ctx: &Ctx, edge: Edge) -> Result<(), String> {
    let _bar = Appbar::reserve(edge, APPBAR_PX)?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e fill appbar double click");
    let (work, monitor) = (a.work_area(), a.monitor());
    let offset = (work.left - monitor.left, work.top - monitor.top);
    let want = match edge {
        Edge::Left => (APPBAR_PX, 0),
        Edge::Top => (0, APPBAR_PX),
    };
    ensure!(
        offset == want,
        "set-up: the window's work area {} is in from its monitor {} by {offset:?}, want {want:?}",
        rect_text(work),
        rect_text(monitor)
    );
    round_trip_straight(&s, &a, work, false)?;
    drop(a);
    let b = TestWindow::open("e2e fill appbar drag");
    // A failed drag still lets the left screen run: each says something of its own.
    let dragged = round_trip_straight(&s, &b, work, true);
    drop(b);
    // There the primary's offset and the screen's own (none) differ: which one Windows means.
    let (c, left_work) = open_on_left_screen("e2e fill appbar left screen")?;
    let left = round_trip_straight(&s, &c, left_work, false)
        .map_err(|e| format!("on the left screen: {e}"));
    if let (Err(a), Err(b)) = (&dragged, &left) {
        return Err(format!("{a}; then {b}"));
    }
    dragged?;
    left?;
    finish(&s)
}

pub fn fill_with_left_appbar(ctx: &Ctx) -> Result<(), String> {
    fill_with_appbar(ctx, Edge::Left)
}

pub fn fill_with_top_appbar(ctx: &Ctx) -> Result<(), String> {
    fill_with_appbar(ctx, Edge::Top)
}

/// Snapped to the left half by `Win+Left`, Snap Assist closed.
pub fn snap_left(w: &TestWindow) -> Result<(), String> {
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    let work = w.work_area();
    chord(&[VK_LWIN, VK_LEFT]);
    let half = wait_until(TIMEOUT, || {
        let frame = w.frame();
        frame.left <= work.left + 1 && frame.bottom >= work.bottom - 1
    });
    chord(&[VK_ESCAPE]);
    ensure!(
        half,
        "set-up: Win+Left did not snap it: {}",
        rect_text(w.frame())
    );
    Ok(())
}

/// Moved and double-clicked with wingspan's main thread held: filled, then back to where the move left it.
fn filled_after_an_unseen_move(ctx: &Ctx, snapped: bool) -> Result<(), String> {
    let left = left_screen()
        .ok_or("set-up: no screen left of the primary")?
        .work;
    let here = primary_screen().work;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = app_window().ok_or("wingspan's window is gone")?;
    for (name, work) in [("to the left screen", left), ("on its screen", here)] {
        set_up_tries(&s, || {
            let w = TestWindow::open(&format!("e2e moved then filled {name}"));
            if snapped {
                snap_left(&w)?;
            }
            // wingspan has seen it there, and it is no opening window any more.
            thread::sleep(OPEN_WAIT);
            let seen = w.frame();
            let held = HeldThread::hold(main)?;
            if snapped {
                // By its title, as a user un-snaps it: its size from before the snap comes back.
                let to = POINT {
                    x: (work.left + work.right) / 2,
                    y: work.top + 150,
                };
                drag(w.caption_point(), to);
                wait_until(TIMEOUT, || !w.in_move_loop());
            } else {
                w.place(work.left + 330, work.top + 40, 640, 420);
            }
            let before = w.frame();
            ensure!(
                !near(before, seen),
                "set-up: it did not move {name}: {}",
                rect_text(before)
            );
            w.double_click_title();
            let maximized = wait_until(TIMEOUT, || w.is_maximized());
            drop(held);
            if !maximized {
                return Ok(Err(format!("{name}: the double-click did not maximize it")));
            }
            let fill = filled(&s, &w, w.work_area());
            if !logged("enter", &log_id(&w)).is_empty() {
                // The held thread had a lock the mouse hook waits for: Windows skipped the hook.
                return Ok(Err(format!(
                    "{name}: wingspan's mouse hook saw no double-click"
                )));
            }
            fill.map_err(|e| format!("{name}: after the double-click: {e}"))?;
            w.double_click_title();
            unfilled(&s, &w, before, 0).map_err(|e| {
                format!(
                    "{name}: after the second double-click: {e}; wingspan last saw it at {}",
                    rect_text(seen)
                )
            })?;
            Ok(Ok(()))
        })?;
    }
    finish(&s)
}

pub fn moved_then_filled_goes_back(ctx: &Ctx) -> Result<(), String> {
    filled_after_an_unseen_move(ctx, false)
}

pub fn snapped_moved_then_filled_goes_back(ctx: &Ctx) -> Result<(), String> {
    filled_after_an_unseen_move(ctx, true)
}

/// A double-click on a snapped window only ends the snap in Windows (gate G13): wingspan fills it, and the next one brings back its place from before the snap.
pub fn snapped_window_fills_at_the_first_double_click(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e snapped then filled");
    let old = w.frame();
    snap_left(&w)?;
    thread::sleep(OPEN_WAIT);
    w.double_click_title();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the double-click: {e}"))?;
    w.double_click_title();
    unfilled(&s, &w, old, 0).map_err(|e| format!("after the second double-click: {e}"))?;
    finish(&s)
}

/// A top appbar offsets only the primary's workspace: full screen on either screen comes back exactly.
pub fn full_screen_with_an_appbar_on_the_primary(ctx: &Ctx) -> Result<(), String> {
    let _bar = Appbar::reserve(Edge::Top, APPBAR_PX)?;
    let app = App::start(&ctx.app);
    let s = Start::now();
    let p = TestWindow::open("e2e appbar primary");
    let l = TestWindow::open("e2e appbar left");
    on_left_screen(&l)?;
    let offset = |w: &TestWindow| {
        let (work, monitor) = (w.work_area(), w.monitor());
        (work.left - monitor.left, work.top - monitor.top)
    };
    ensure!(
        offset(&p) == (0, APPBAR_PX) && offset(&l) != offset(&p),
        "set-up: workspace offsets: the primary's {:?}, the left screen's {:?}; want (0, {APPBAR_PX}) and another",
        offset(&p),
        offset(&l)
    );
    let windows = [("P", &p), ("L", &l)];
    // The cover and the old place go through each screen's own offset, the real frames say.
    for (name, w) in windows {
        w.activate();
        let old = w.frame();
        maximize_by_api(w);
        full_screen(w).map_err(|e| format!("{name}: {e}"))?;
        // The cover spans the monitor: on the primary the topmost appbar lies over its buttons.
        leave_by_api(w);
        left_full_screen(w, old).map_err(|e| format!("{name}, left: {e}"))?;
    }
    // Both full screen again, then a quit: each maximized back, restoring to what Windows held.
    let mut held = Vec::new();
    for (name, w) in windows {
        w.activate();
        let before = w.normal_placement();
        maximize_by_api(w);
        full_screen(w).map_err(|e| format!("{name}, again: {e}"))?;
        held.push((name, w, before));
    }
    app.quit();
    settles(|| {
        for &(name, w, before) in &held {
            ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
            ensure!(w.is_maximized(), "{name} is not maximized");
            let normal = w.normal_placement();
            ensure!(
                near(normal, before),
                "{name} restores to {} (its screen's workspace), want {} as before full screen",
                rect_text(normal),
                rect_text(before)
            );
        }
        Ok(())
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    finish(&s)
}

/// When the helper drops its caption: before wingspan's Fill can land, and well after it has.
const BORDERLESS_AFTER_MS: [u64; 2] = [50, 400];

/// Smaller than this, a window counts as lost.
const LOST_SIZE: (i32, i32) = (200, 150);

/// Past its monitor's edges by more than this, a window counts as lost.
const LOST_SLACK: i32 = 16;

/// Hidden, minimized, cloaked, shrunk or off its monitor: nowhere a user would find it.
fn lost(look: &Look, monitor: RECT) -> bool {
    let RECT {
        left,
        top,
        right,
        bottom,
    } = look.frame;
    !look.shown
        || right - left < LOST_SIZE.0
        || bottom - top < LOST_SIZE.1
        || left < monitor.left - LOST_SLACK
        || top < monitor.top - LOST_SLACK
        || right > monitor.right + LOST_SLACK
        || bottom > monitor.bottom + LOST_SLACK
}

/// Opens maximized, then drops its caption (an app taking over its frame): filled all the same.
pub fn opens_maximized_then_borderless(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    for ms in BORDERLESS_AFTER_MS {
        opened_then_borderless(&s, ms)
            .map_err(|e| format!("caption dropped after {ms} ms: {e}"))?;
    }
    finish(&s)
}

/// The same where the taskbar hides itself: filled over the whole screen with no title bar left, it is no full screen either.
pub fn opens_maximized_then_borderless_without_a_taskbar(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    for ms in BORDERLESS_AFTER_MS {
        opened_then_borderless(&s, ms)
            .map_err(|e| format!("caption dropped after {ms} ms: {e}"))?;
    }
    finish(&s)
}

/// One `--borderless-after-ms` window: filled, never entered, and in view from its first frame on.
fn opened_then_borderless(s: &Start, ms: u64) -> Result<(), String> {
    let title = format!("e2e opens maximized then borderless {ms}");
    let watch = FrameWatch::start(&title);
    let after = ms.to_string();
    let w = TestWindow::open_helper(
        &title,
        &Helper {
            flags: &["--borderless-after-ms", &after],
            ..Helper::default()
        },
    );
    let (work, monitor) = (w.work_area(), w.monitor());
    let dropped = wait_for(TIMEOUT, || {
        let said = w
            .borderless_after()
            .ok_or("the helper did not drop its caption")?;
        ensure!(
            !w.has_caption(),
            "the helper says it dropped its caption, but the window has one"
        );
        Ok(said)
    })
    .map_err(|e| format!("set-up: {e}"))?;
    // Seen full screen by itself, it would get a space after `OWN_SETTLE`.
    let ended = filled(s, &w, work).and_then(|()| {
        holds(OBSERVE, || {
            let enters = enter_lines(&log_id(&w));
            ensure!(enters.is_empty(), "it got a space: {enters:?}");
            Ok(())
        })
    });
    let looks = watch.stop();
    let seen: Vec<String> = looks.iter().map(ToString::to_string).collect();
    ended.map_err(|e| format!("{e}{}; frames seen: {seen:?}", fill_story(&w, work)))?;
    let first = looks
        .iter()
        .position(|l| l.shown)
        .ok_or_else(|| format!("the watch never saw the window shown: {seen:?}"))?;
    if let Some(gone) = looks[first..].iter().find(|l| lost(l, monitor)) {
        return Err(format!(
            "lost at {gone} (monitor {}): hidden, minimized, cloaked, under {LOST_SIZE:?} px or over {LOST_SLACK} px off it; frames seen: {seen:?}",
            rect_text(monitor)
        ));
    }
    let landed = looks
        .windows(2)
        .find(|pair| pair[0].maximized && !pair[1].maximized)
        .map(|pair| pair[1].ms);
    let bare = looks.iter().find(|l| !l.caption).map(|l| l.ms);
    note(format!(
        "{ms} ms: the helper dropped its caption {} ms after it began to show; watched: the Fill landed at {landed:?} ms, the caption went at {bare:?} ms",
        dropped.as_millis()
    ));
    Ok(())
}

/// The maximize button still takes a filled window full screen; left, it is filled again.
pub fn filled_then_button_enters(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e filled then button");
    w.double_click_title();
    // Held for OBSERVE, past FILL_SETTLE: a maximize sooner would count as the app fighting.
    filled(&s, &w, w.work_area())?;
    let old = w.frame();
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// The maximize button right after a Fill: the click is the user's, not the app fighting.
pub fn filled_then_quick_button_enters(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e filled quick button");
    let id = log_id(&w);
    let work = w.work_area();
    w.double_click_title();
    ensure!(
        wait_until(TIMEOUT, || {
            !logged("fill", &id).is_empty() && !w.is_maximized() && near(w.frame(), work)
        }),
        "the window did not fill"
    );
    let seen = Instant::now();
    let old = w.frame();
    w.click_maximize_button();
    let after = seen.elapsed();
    note(format!(
        "clicked {} ms after the Fill was seen done",
        after.as_millis()
    ));
    ensure!(
        after < FILL_SETTLE,
        "set-up: the click came {} ms after the Fill, not within {} ms",
        after.as_millis(),
        FILL_SETTLE.as_millis()
    );
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// An app that maximizes again right after the Fill stays maximized and shown: no space, no loop.
pub fn fill_fight_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = set_up_tries(&s, || {
        let w = TestWindow::open_helper(
            "e2e fill fight",
            &Helper {
                flags: &["--remaximize-ms", "200"],
                ..Helper::default()
            },
        );
        w.double_click_title();
        if wait_until(TIMEOUT, || w.remaximized()) {
            return Ok(Ok(w));
        }
        let id = log_id(&w);
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered the window: {enters:?}");
        let fills = logged("fill", &id);
        ensure!(
            !fills.is_empty(),
            "wingspan did not fill the window (maximized: {})",
            w.is_maximized()
        );
        drop(w);
        Ok(Err(format!(
            "wingspan filled the window more than 200 ms after its maximize, so it did not fight: {fills:?}"
        )))
    })?;
    let id = log_id(&w);
    settles(|| {
        ensure!(w.is_maximized(), "the window is not maximized");
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(&s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let fills = logged("fill", &id);
        ensure!(fills.len() == 1, "fill lines {fills:?}, want one");
        Ok(())
    })?;
    finish(&s)
}

/// How long B's thread is busy right after it maximizes (under Windows' 5 s "not responding").
const BUSY: Duration = Duration::from_millis(4000);

/// wingspan has seen B open by then; B, maximizing right after, is within its grace.
const B_SEEN: Duration = Duration::from_millis(100);

/// On a slow guest B's maximize can still come past the grace, or before wingspan saw it open.
const BUSY_TRIES: u32 = 8;

/// wingspan never waits on the window it fills: a busy app's Fill holds up no other window.
pub fn fill_busy_app_does_not_block(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e not held up");
    let b = set_up_tries_n(&s, BUSY_TRIES, || {
        let b = TestWindow::open_busy_after_maximize("e2e busy after maximize", B_SEEN, BUSY);
        // Logged as wingspan takes B's maximize up, before the Fill: the fill-on-open path.
        let id = log_id(&b);
        let said = |verb| !logged(verb, &id).is_empty();
        if wait_until(TIMEOUT, || said("opened") || said("enter")) && said("opened") {
            return Ok(Ok(b));
        }
        drop(b);
        Ok(Err(
            "wingspan did not see B maximize while opening".to_owned()
        ))
    })?;
    let old = a.frame();
    let clicked = Instant::now();
    a.click_maximize_button();
    let a_id = log_id(&a);
    // Waiting on B, wingspan could take A up only once B is awake again.
    let mut b_awake = false;
    ensure!(
        wait_until(BUSY + TIMEOUT, || {
            let entered = !logged("enter", &a_id).is_empty();
            b_awake |= !entered && b.awake();
            entered
        }),
        "A was not entered"
    );
    let took = clicked.elapsed();
    ensure!(
        !b_awake,
        "A's enter came {} ms after its click, once B was busy no longer: wingspan waited on B",
        took.as_millis()
    );
    note(format!("A's enter {} ms after its click", took.as_millis()));
    // Busy no longer before A's leave: the cloak may wait on a busy window too.
    wait_until(TIMEOUT, || !b.is_maximized());
    full_screen(&a).map_err(|e| format!("A: {e}"))?;
    leave_by_api(&a);
    left_full_screen(&a, old).map_err(|e| format!("A, left: {e}"))?;
    filled(&s, &b, b.work_area()).map_err(|e| format!("B: {e}"))?;
    finish(&s)
}

/// Paused, a double-click on the title bar maximizes as Windows does, nothing more.
pub fn fill_paused_is_stock(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some("enabled = false\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e fill paused");
    w.double_click_title();
    let id = log_id(&w);
    settles(|| {
        ensure!(w.is_maximized(), "the window is not maximized");
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(&s)?;
        let acted: Vec<String> = ["enter", "fill"]
            .iter()
            .flat_map(|verb| logged(verb, &id))
            .collect();
        ensure!(acted.is_empty(), "wingspan acted: {acted:?}");
        Ok(())
    })?;
    finish(&s)
}

/// How long wingspan's hook thread may take to see a lost hook (it checks every 3 s).
const HOOK_CHECK: Duration = Duration::from_secs(10);

/// Windows can remove the mouse hook without a word: wingspan sees the pointer move unseen, sets it again.
pub fn hook_lost_is_set_again(ctx: &Ctx) -> Result<(), String> {
    set_fill_hook_lost(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e hook lost");
    let r = w.rect();
    let spots = [
        POINT {
            x: (r.left + r.right) / 2 - 60,
            y: (r.top + r.bottom) / 2,
        },
        POINT {
            x: (r.left + r.right) / 2 + 60,
            y: (r.top + r.bottom) / 2 + 30,
        },
    ];
    let said = |line: &str| log_lines().iter().any(|l| l == line);
    let mut moves = 0usize;
    ensure!(
        wait_until(HOOK_CHECK, || {
            move_to(spots[moves % 2]);
            moves += 1;
            thread::sleep(Duration::from_millis(100));
            said("fill: hook lost; set again")
        }),
        "no `fill: hook lost; set again` line while the pointer moved: {:?}",
        log_lines()
    );
    w.double_click_title();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the hook was set again: {e}"))?;
    let window = app_window().ok_or("wingspan's window is gone")?;
    for (message, wparam, line) in [
        (
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK,
            "fill: hook set again after unlock",
        ),
        (
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC,
            "fill: hook set again after resume",
        ),
    ] {
        // SAFETY: posting to wingspan's window; no pointers.
        unsafe { PostMessageW(window, message, WPARAM(wparam as usize), LPARAM(0)) }
            .map_err(|e| format!("post to wingspan: {e}"))?;
        ensure!(
            wait_until(TIMEOUT, || said(line)),
            "no {line:?} line: {:?}",
            log_lines()
        );
    }
    finish(&s)
}

/// Two failed re-sets cost two more checks (3 s each) before the third works.
const HOOK_RETRIES: Duration = Duration::from_secs(25);

/// A re-set that fails is tried again at every check, with one `failed` line, until it works.
pub fn hook_reset_is_retried(ctx: &Ctx) -> Result<(), String> {
    set_fill_hook_lost(true);
    set_fill_hook_fail_sets(2);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e hook retried");
    let r = w.rect();
    let spots = [
        POINT {
            x: (r.left + r.right) / 2 - 60,
            y: (r.top + r.bottom) / 2,
        },
        POINT {
            x: (r.left + r.right) / 2 + 60,
            y: (r.top + r.bottom) / 2 + 30,
        },
    ];
    let mut moves = 0usize;
    ensure!(
        wait_until(HOOK_RETRIES, || {
            move_to(spots[moves % 2]);
            moves += 1;
            thread::sleep(Duration::from_millis(100));
            !lines_starting("fill: hook set again after").is_empty()
        }),
        "no `fill: hook set again after N tries` line while the pointer moved: {:?}",
        log_lines()
    );
    let failed: Vec<String> = log_lines()
        .into_iter()
        .filter(|l| l.starts_with("fill: hook ") && l.contains(": failed"))
        .collect();
    ensure!(
        failed.len() == 1,
        "want one `failed` line for the run of failures, found {failed:?}"
    );
    w.double_click_title();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the hook was set again: {e}"))?;
    finish(&s)
}

/// Over three of wingspan's checks: pointer moves its hook never sees.
const UNSEEN_MOVES: Duration = Duration::from_secs(10);

/// Moves the hook cannot see (`SetCursorPos`, or over an elevated window): set again once, not every check.
pub fn unseen_moves_set_the_hook_again_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e unseen moves");
    let r = w.rect();
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let jumping = Instant::now();
    let mut jumps = 0;
    while jumping.elapsed() < UNSEEN_MOVES {
        // A new spot each time, repeating only after 10 s: every check finds the pointer moved.
        let dx = jumps % 101 - 50;
        // SAFETY: plain call; the pointer jumps with no input event, so no hook sees it.
        unsafe { SetCursorPos(x + dx, y) }.map_err(|e| format!("set-up: move cursor: {e}"))?;
        jumps += 1;
        thread::sleep(Duration::from_millis(100));
    }
    let lost = lines_starting("fill: hook lost");
    note(format!(
        "{} `fill: hook lost` lines in {} s of {jumps} jumps",
        lost.len(),
        UNSEEN_MOVES.as_secs()
    ));
    ensure!(lost.len() <= 1, "want at most one: {lost:?}");
    w.double_click_title();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the jumps: {e}"))?;
    finish(&s)
}

/// Without its mouse hook wingspan cannot tell a Fill gesture: every maximize is full screen.
pub fn hook_failure_falls_back(ctx: &Ctx) -> Result<(), String> {
    set_no_fill_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let lines = log_lines();
    ensure!(
        lines
            .iter()
            .any(|l| l.starts_with("fill: hook unavailable")),
        "no `fill: hook unavailable` line: {lines:?}"
    );
    let w = TestWindow::open("e2e no fill hook");
    let old = w.frame();
    w.double_click_title();
    full_screen(&w).map_err(|e| format!("after the double-click: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// The maximize button on a full-screen window: back at its old frame, its space gone, home shown.
pub fn leave_by_button_returns_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let screen = primary_screen();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open("e2e leave by button");
    let old = w.frame();
    maximize_by_api(&w);
    let space = full_screen(&w)?;
    let home = strip_of(&screen.device)
        .and_then(|strip| strip.spaces.first().map(|&(n, _)| n))
        .ok_or_else(|| format!("no `spaces: {}` line: {:?}", screen.device, log_lines()))?;
    strip_is(
        &screen.device,
        &Strip {
            spaces: vec![(home, false), (space, true)],
            shown: space,
        },
    )?;
    w.click_maximize_button();
    left_full_screen(&w, old)?;
    left_at_once(&w)?;
    ensure!(!is_cloaked(h.hwnd()), "the home window is still cloaked");
    strip_is(
        &screen.device,
        &Strip {
            spaces: vec![(home, false)],
            shown: home,
        },
    )?;
    finish(&s)
}

/// Clicked, a leave is by hand: no second look, which takes `RESTORE_SETTLE`.
fn left_at_once(w: &TestWindow) -> Result<(), String> {
    let id = log_id(w);
    let maximized = log_time(&format!("caption uncover {id} reason=maximized"));
    let took = maximized
        .zip(log_time(&format!("leave {id} ")))
        .map(|(from, to)| Duration::from_millis(to.saturating_sub(from)))
        .ok_or("no `caption uncover … reason=maximized` and `leave` lines")?;
    ensure!(
        took < RESTORE_SETTLE,
        "left {} ms after the click",
        took.as_millis()
    );
    note(format!("left {} ms after the click", took.as_millis()));
    Ok(())
}

/// A double-click on a full-screen window's title is a maximize: it leaves, as the button does.
pub fn leave_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open("e2e leave double click");
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    w.double_click_title();
    left_full_screen(&w, old)?;
    left_at_once(&w)?;
    ensure!(!is_cloaked(h.hwnd()), "the home window is still cloaked");
    finish(&s)
}

pub fn close_returns_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open("e2e close");
    maximize_by_api(&w);
    full_screen(&w)?;
    w.close();
    finish(&s)
}

/// A hide-to-tray app hides its window instead of closing it.
pub fn hide_returns_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e hide");
    maximize_by_api(&w);
    full_screen(&w)?;
    w.hide();
    finish(&s)
}

/// Each full-screen space goes right of the one shown; leaving shows the space it came from.
pub fn full_screen_space_is_right_of_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e A");
    let a_old = a.frame();
    maximize_by_api(&a);
    let space_a = full_screen(&a).map_err(|e| format!("A: {e}"))?;
    let home = strip_of(&dev)
        .and_then(|strip| strip.spaces.first().map(|&(n, _)| n))
        .ok_or_else(|| format!("no `spaces: {dev}` line: {:?}", log_lines()))?;

    // B opens on A's space (a dialog's frame: M9 leaves it there), then goes full screen right of it.
    let b = TestWindow::open_dialog("e2e B");
    ensure!(
        !is_cloaked(b.hwnd()) && hidden_by_shell(h.hwnd()),
        "set-up: B did not open on A's space"
    );
    let b_old = b.frame();
    maximize_by_api(&b);
    let space_b = full_screen(&b).map_err(|e| format!("B: {e}"))?;
    strip_is(
        &dev,
        &Strip {
            spaces: vec![(home, false), (space_a, true), (space_b, true)],
            shown: space_b,
        },
    )?;
    let shown = shown_lines(&dev);
    ensure!(
        shown
            .last()
            .is_some_and(|l| field(l, "space") == Some(space_b.to_string().as_str())
                && field(l, "kind") == Some("full")),
        "the last `space shown screen={dev}` line is not B's full-screen space {space_b}: {shown:?}"
    );

    // B leaves: back on A's space, A full screen there; home stays hidden.
    b.click_maximize_button();
    left_full_screen_except(&b, b_old, &[&h]).map_err(|e| format!("B left: {e}"))?;
    ensure!(
        !is_cloaked(a.hwnd()) && !a.is_maximized() && covers(a.frame(), a.monitor()),
        "A is not full screen and shown after B left"
    );
    strip_is(
        &dev,
        &Strip {
            spaces: vec![(home, false), (space_a, true)],
            shown: space_a,
        },
    )?;

    a.activate();
    leave_by_api(&a);
    left_full_screen(&a, a_old).map_err(|e| format!("A left: {e}"))?;
    ensure!(
        !is_cloaked(h.hwnd()) && !is_cloaked(b.hwnd()),
        "home's windows are not all shown"
    );
    finish(&s)
}

pub fn background_maximize_is_ignored(ctx: &Ctx) -> Result<(), String> {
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
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        Ok(())
    })?;
    ensure!(
        !log_lines().iter().any(|l| l.starts_with("enter")),
        "wingspan logged an enter"
    );
    finish(&s)
}

/// An app maximizing again right after the enter is fighting it: it stays maximized on its space.
pub fn already_tracked_is_not_entered_twice(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let mut w = TestWindow::open_helper(
        "e2e twice",
        &Helper {
            flags: &["--maximize-again-after-ms", "200"],
            ..Helper::default()
        },
    );
    let id = log_id(&w);
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.maximized_again()),
        "set-up: the window was never restored from maximized, so it never maximized again: {:?}",
        log_lines()
    );
    holds(OBSERVE, || {
        ensure!(w.is_maximized(), "the window is not maximized");
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        ensure!(hidden_by_shell(h.hwnd()), "the home window is shown");
        one_desktop()?;
        let enters = enter_lines(&id);
        ensure!(enters.len() == 1, "enter lines {enters:?}, want one");
        let leaves = leave_lines(&id);
        ensure!(leaves.is_empty(), "leave lines {leaves:?}, want none");
        Ok(())
    })?;
    w.close();
    finish(&s)
}

/// Left alone, `w` is either full screen or back home at `old`; full screen, it is left by its button.
fn settled_either(s: &Start, w: &TestWindow, old: RECT) -> Result<&'static str, String> {
    log_goes_quiet()?;
    if covers(w.frame(), w.monitor()) && !w.is_maximized() {
        full_screen(w)?;
        w.click_maximize_button();
        left_full_screen(w, old)?;
        return Ok("full screen");
    }
    settles(|| {
        at_start(s)?;
        ensure!(!w.is_maximized(), "the window is maximized");
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        let frame = w.frame();
        ensure!(
            near(frame, old),
            "the window's frame is {frame:?}, neither full screen nor {old:?} as before"
        );
        Ok(())
    })?;
    Ok("home")
}

/// wingspan lags the quick toggles: once quiet, each window is full screen or home, nothing between.
pub fn quick_toggle_settles_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e toggle");
    let old = w.frame();
    for _ in 0..10 {
        w.maximize();
        w.restore();
    }
    let ended = settled_either(&s, &w, old).map_err(|e| format!("after 10 toggles: {e}"))?;
    let mut outcomes = vec![format!("10 toggles: {ended}")];

    for delay in [0, 10, 30, 60, 120, 250] {
        let w = TestWindow::open(&format!("e2e toggle {delay}"));
        let id = log_id(&w);
        let old = w.frame();
        maximize_by_api(&w);
        ensure!(
            wait_until(TIMEOUT, || !enter_lines(&id).is_empty()),
            "delay {delay}: no enter line for {id}"
        );
        thread::sleep(Duration::from_millis(delay));
        w.click_maximize_button();
        let ended = settled_either(&s, &w, old)
            .map_err(|e| format!("clicked {delay} ms after the enter line: {e}"))?;
        outcomes.push(format!("{delay} ms: {ended}"));
    }
    note(outcomes.join(", "));
    finish(&s)
}

pub fn close_during_enter_leaves_nothing(ctx: &Ctx) -> Result<(), String> {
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

/// A full-screen window that stops covering its screen while hidden ends where it is, unseen.
fn shrunk_while_hidden(w: &TestWindow, focused: &TestWindow) -> Result<(), String> {
    let id = log_id(w);
    let monitor = w.monitor();
    w.place(monitor.left + 100, monitor.top + 80, 800, 600);
    settles(|| {
        left_by(&id, "moved")?;
        ensure!(!w.is_maximized(), "the window is maximized");
        ensure!(hidden_by_shell(w.hwnd()), "the window is shown");
        ensure!(
            foreground() == focused.hwnd(),
            "the focus moved (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
}

/// Two full-screen spaces on one screen, left in either order: each leave shows where it came from.
pub fn two_windows_either_order(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e A");

    // A, then B (opened on A's space; a dialog's frame, so M9 leaves it there) full screen; A ends while hidden; B's leave goes home.
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("A: {e}"))?;
    let b = TestWindow::open_dialog("e2e B");
    let b_old = b.frame();
    maximize_by_api(&b);
    full_screen(&b).map_err(|e| format!("B: {e}"))?;
    shrunk_while_hidden(&a, &b).map_err(|e| format!("A ended first: {e}"))?;
    b.click_maximize_button();
    left_full_screen(&b, b_old).map_err(|e| format!("B left second: {e}"))?;
    ensure!(!is_cloaked(a.hwnd()), "A is not shown at home");
    finish(&s).map_err(|e| format!("first order: {e}"))?;

    // Again, the newer one first: C full screen on A's space leaves back to A, still full screen.
    a.activate();
    let a_old = a.frame();
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("A again: {e}"))?;
    let c = TestWindow::open_dialog("e2e C");
    let c_old = c.frame();
    maximize_by_api(&c);
    full_screen(&c).map_err(|e| format!("C: {e}"))?;
    c.click_maximize_button();
    left_full_screen_except(&c, c_old, &[&b]).map_err(|e| format!("C left first: {e}"))?;
    ensure!(
        !a.is_maximized() && covers(a.frame(), a.monitor()) && !is_cloaked(a.hwnd()),
        "A is not full screen and shown after C left"
    );
    leave_by_api(&a);
    left_full_screen(&a, a_old).map_err(|e| format!("A left second: {e}"))?;
    ensure!(
        !is_cloaked(b.hwnd()) && !is_cloaked(c.hwnd()),
        "B or C is not shown at home"
    );
    finish(&s)
}

/// A full-screen window an app shrinks while its space is hidden: it ends there, the user stays put.
pub fn background_leave_does_not_pull_user(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let (a, b) = set_up_tries(&s, || {
        let a = TestWindow::open_helper(
            "e2e A",
            &Helper {
                flags: &["--resize-after-ms", "5000"],
                ..Helper::default()
            },
        );
        maximize_by_api(&a);
        full_screen(&a).map_err(|e| format!("A: {e}"))?;
        // A dialog's frame: M9 leaves it on A's space.
        let b = TestWindow::open_helper(
            "e2e B",
            &Helper {
                flags: &["--kind", "dialog"],
                ..Helper::default()
            },
        );
        maximize_by_api(&b);
        full_screen(&b).map_err(|e| format!("B: {e}"))?;
        if a.resized() {
            drop((a, b));
            return Ok(Err("A shrank before B was full screen".to_owned()));
        }
        Ok(Ok((a, b)))
    })?;
    let id = log_id(&a);
    let shown_before = shown_lines(&dev).len();
    let seen = ForegroundLog::start();
    ensure!(
        wait_until(Duration::from_secs(10), || a.resized()),
        "set-up: A never shrank itself"
    );
    let ended = settles(|| {
        left_by(&id, "moved")?;
        ensure!(hidden_by_shell(a.hwnd()), "A is shown");
        shrunk_to_800x600(&a)?;
        ensure!(
            foreground() == b.hwnd(),
            "the focus moved (foreground: {})",
            foreground_text()
        );
        ensure!(
            !b.is_maximized() && covers(b.frame(), b.monitor()) && !is_cloaked(b.hwnd()),
            "B is not full screen and shown"
        );
        let shown = shown_lines(&dev);
        ensure!(
            shown.len() == shown_before,
            "another space was shown: {:?}",
            &shown[shown_before..]
        );
        Ok(())
    });
    let foregrounds = seen.stop();
    ended?;
    ensure!(
        !foregrounds.contains(&a.hwnd()),
        "A was in the foreground for a moment: {foregrounds:?}"
    );

    // B leaves: home is shown, with A at 800x600.
    b.click_maximize_button();
    wait_for(TIMEOUT, || {
        left_by(&log_id(&b), "toggle")?;
        ensure!(!is_cloaked(a.hwnd()), "A is still cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B is cloaked");
        shrunk_to_800x600(&a)?;
        Ok(())
    })?;
    finish(&s)
}

/// A at the size its helper gave it: `SetWindowPos` 800x600 sets the window rect, not the frame.
pub fn shrunk_to_800x600(a: &TestWindow) -> Result<(), String> {
    let (width, height) = size_of_rect(a.rect());
    ensure!(
        width.abs_diff(800) <= 1 && height.abs_diff(600) <= 1,
        "A's window rect is {width}x{height}, want 800x600"
    );
    Ok(())
}

/// Later than wingspan may still ask for the focus, sooner than a person usually reacts.
const LATE_CLICK: Duration = Duration::from_millis(150);

/// No slide whatever `--animation` says: with it, a click 150 ms after home is shown misses W.
pub fn late_click_is_never_overridden(ctx: &Ctx) -> Result<(), String> {
    let settings = if defaults().animation == Animation::Slide {
        instant_settings()
    } else {
        default_settings()
    };
    let _app = App::start_with(&ctx.app, Some(&settings));
    let s = Start::now();
    let dev = primary_screen().device;
    let a = TestWindow::open("e2e A");
    maximize_by_api(&a);
    full_screen(&a)?;

    // W opens on A's space (a dialog's frame: M9 leaves it there), left of where A will end up.
    let w = TestWindow::open_helper(
        "e2e W",
        &Helper {
            flags: &["--kind", "dialog"],
            ..Helper::default()
        },
    );
    let monitor = w.monitor();
    w.place(monitor.left, monitor.bottom - 400, 150, 300);
    let spot = w.client_middle();
    ensure!(
        foreground() == w.hwnd(),
        "set-up: W is not in the foreground"
    );

    // A stops covering its screen without taking the focus: it ends where it is, and home is shown.
    let shown_before = shown_lines(&dev).len();
    let seen = ForegroundLog::start();
    a.place(monitor.left + 224, monitor.top, 800, 600);
    ensure!(
        wait_until(TIMEOUT, || shown_lines(&dev).len() > shown_before),
        "wingspan did not show home"
    );
    let switched = Instant::now();
    thread::sleep(LATE_CLICK.saturating_sub(switched.elapsed()));
    let before_click = seen.count();
    let clicking = switched.elapsed();
    click_at(spot);
    let clicked = switched.elapsed();
    settles(|| {
        ensure!(
            foreground() == w.hwnd(),
            "W does not have the focus (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| {
        format!(
            "after the click {} ms after home was shown: {e}",
            clicked.as_millis()
        )
    })?;
    let foregrounds = seen.stop();
    let after_click: Vec<String> = foregrounds[before_click.min(foregrounds.len())..]
        .iter()
        .filter(|&&h| h != w.hwnd())
        .map(|&h| describe(h))
        .collect();
    ensure!(
        after_click.is_empty(),
        "after the click {} ms after home was shown, the foreground went to {after_click:?}",
        clicked.as_millis()
    );

    let id = log_id(&a);
    let left = wait_for(TIMEOUT, || left_by(&id, "moved"))?;
    requests_within_budget(&left)?;
    note(format!(
        "clicked {}..{} ms after home was shown; {left}",
        clicking.as_millis(),
        clicked.as_millis()
    ));
    finish(&s)
}

/// `line` is `want`, or `want` and more words.
fn says(line: &str, want: &str) -> bool {
    line == want || line.starts_with(&format!("{want} "))
}

pub fn log_tells_the_story(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let w = TestWindow::open("e2e log");
    let old = w.frame();
    maximize_by_api(&w);
    let space = full_screen(&w)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)?;
    ensure!(app.is_running(), "wingspan stopped");

    let lines = log_lines();
    let ready = format!("spaces: ready ({} screens)", s.screens.len());
    ensure!(lines.contains(&ready), "no {ready:?} line: {lines:?}");
    let id = log_id(&w);
    let (enters, leaves) = (enter_lines(&id), leave_lines(&id));
    ensure!(
        enters.len() == 1 && leaves.len() == 1,
        "{} enter and {} leave lines for {id}; log: {lines:?}",
        enters.len(),
        leaves.len()
    );
    let want = format!("enter {id} screen={dev} space={space}");
    ensure!(
        says(&enters[0], &want),
        "enter line {:?}, want {want:?}",
        enters[0]
    );
    let want = format!("leave {id} reason=toggle");
    ensure!(
        says(&leaves[0], &want),
        "leave line {:?}, want {want:?}",
        leaves[0]
    );
    let at = |line: &String| lines.iter().position(|l| l == line);
    let (enter_at, leave_at) = (at(&enters[0]), at(&leaves[0]));
    ensure!(
        enter_at < leave_at,
        "the leave line comes before the enter line"
    );
    let shown_full = format!("space shown screen={dev} space={space} kind=full ");
    let full_at = lines.iter().position(|l| l.starts_with(&shown_full));
    ensure!(
        full_at.is_some() && full_at < leave_at,
        "no {shown_full:?} line before the leave: {lines:?}"
    );
    let shown_home = lines
        .iter()
        .enumerate()
        .skip(leave_at.unwrap_or(0))
        .find(|(_, l)| {
            l.starts_with(&format!("space shown screen={dev} "))
                && field(l, "kind") == Some("normal")
        });
    ensure!(
        shown_home.is_some(),
        "no `space shown screen={dev} … kind=normal` line after the leave: {lines:?}"
    );
    let dumps: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with(&format!("spaces: {dev} [")))
        .collect();
    ensure!(
        dumps
            .iter()
            .any(|l| l.contains(&format!(", {space}f] shown={space}"))),
        "no `spaces: {dev} […, {space}f] shown={space}` line: {dumps:?}"
    );
    let failed: Vec<&String> = lines.iter().filter(|l| l.contains("failed")).collect();
    ensure!(failed.is_empty(), "failures logged: {failed:?}");
    Ok(())
}

/// Closing the window while the Start menu still closes reopens it (VM): hold for [`OBSERVE`].
pub fn driver_sees_start_menu(_: &Ctx) -> Result<(), String> {
    let w = TestWindow::open("e2e start");
    let seen = ForegroundLog::start();
    chord(&[VK_LWIN]);
    let opened = wait_until(TIMEOUT, start_menu_open);
    let was = foreground_text();
    chord(&[VK_ESCAPE]);
    let closed = wait_until(TIMEOUT, || !start_menu_open())
        && holds(OBSERVE, || {
            ensure!(!start_menu_open(), "the Start menu showed again");
            Ok(())
        })
        .is_ok();
    if !closed {
        w.activate();
    }
    let foregrounds = seen.stop();
    ensure!(
        opened,
        "a lone Win press did not open the Start menu (foreground: {was})"
    );
    ensure!(
        foregrounds.iter().any(|&h| is_start_menu(h)),
        "the foreground log missed the Start menu: {:?}",
        foregrounds.iter().map(|&h| describe(h)).collect::<Vec<_>>()
    );
    ensure!(closed, "Esc did not close the Start menu for good");
    note(format!("Start menu: {was}"));
    Ok(())
}

/// How long the user keeps Win down after Win+Up, where a scenario holds it.
pub const WIN_HOLD: Duration = Duration::from_millis(500);

/// Fails if any of `foregrounds` is the Start menu.
pub fn start_menu_stayed_shut(foregrounds: &[HWND]) -> Result<(), String> {
    let start: Vec<String> = foregrounds
        .iter()
        .filter(|&&h| is_start_menu(h))
        .map(|&h| describe(h))
        .collect();
    ensure!(start.is_empty(), "the Start menu opened: {start:?}");
    Ok(())
}

pub fn win_held_while_entering(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e win held");
    let old = w.frame();
    let seen = ForegroundLog::start();
    w.win_up_holding_win(WIN_HOLD);
    let entered = full_screen(&w).and_then(|_| {
        holds(Duration::from_secs(1), || {
            ensure!(
                foreground() == w.hwnd(),
                "the window lost the focus after Win was let go (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
    });
    let foregrounds = seen.stop();
    entered?;
    start_menu_stayed_shut(&foregrounds)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

pub fn mouse_moving_while_entering(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e mouse moving");
    let old = w.frame();
    let around = w.client_middle();
    w.click_maximize_button();
    let mouse = MovingMouse::start(around);
    let entered = full_screen(&w);
    drop(mouse);
    entered?;
    let id = log_id(&w);
    let line = logged("enter", &id)
        .pop()
        .ok_or_else(|| format!("no enter line for {id}"))?;
    requests_within_budget(&line)?;
    note(line);
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

/// A drag by the title ends full screen: the old size at the new top-left, home shown.
pub fn drag_ends_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open("e2e title drag");
    let (width, height) = size_of_rect(w.frame());
    maximize_by_api(&w);
    full_screen(&w)?;
    // Where the drag starts: with M11, after the caption point showed the caption.
    let from = w.caption_point();
    let full = w.frame();
    let to = POINT {
        x: from.x + 200,
        y: from.y + 200,
    };
    drag(from, to);
    let id = log_id(&w);
    let line = settles(|| {
        let line = left_by(&id, "moved")?;
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        let want = RECT {
            left: full.left + 200,
            top: full.top + 200,
            right: full.left + 200 + width,
            bottom: full.top + 200 + height,
        };
        ensure!(
            near_by(frame, want, 2),
            "the window's frame is {frame:?}, want its old size at the new top-left: {want:?}"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        ensure!(!is_cloaked(h.hwnd()), "the home window is still cloaked");
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(line)
    })?;
    note(line);
    finish(&s)
}

/// Filled where the work area is the whole monitor, then full screen: the cover is the Fill's frame.
pub fn full_screen_from_fill_is_not_dragged_away(ctx: &Ctx) -> Result<(), String> {
    // Before wingspan starts: a Fill reads the work area, so the screen is set up first.
    let (monitor, _hiding) = taskbar_less_screen()?;
    // Mac: the flight's last look is the turn that read the cover as the Fill's frame.
    let _app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let w = TestWindow::open("e2e full screen from fill");
    w.place(monitor.left + 160, monitor.top + 120, 640, 420);
    let work = w.work_area();
    ensure!(
        work == monitor,
        "set-up: the window's work area is {}, want its whole monitor {}",
        rect_text(work),
        rect_text(monitor)
    );
    let small = w.frame();
    w.double_click_title();
    filled(&s, &w, work)
        .map_err(|e| format!("after the double-click: {e}{}", fill_story(&w, work)))?;
    let old = w.frame();
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    // Ruling Z17: M11 lifts a hidden caption above M8's cover, which its client then fills.
    let full = if w.frame().top < monitor.top {
        w.client_on_screen()
    } else {
        w.frame()
    };
    ensure!(
        near(full, old),
        "set-up: full screen at {}, not at the Fill's frame {}, so nothing to test",
        rect_text(full),
        rect_text(old)
    );
    // Down off the top, on its own screen: no longer covering it, a move.
    let from = w.caption_point();
    drag(
        from,
        POINT {
            x: from.x,
            y: from.y + 200,
        },
    );
    let moved = RECT {
        top: full.top + 200,
        bottom: full.bottom + 200,
        ..full
    };
    let b = at_old_size(bounds(old), bounds(moved), bounds(work));
    let want = RECT {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    };
    let id = log_id(&w);
    let line = settles(|| {
        let dragged = lines_starting(&format!("fill: dragged away {id} "));
        ensure!(
            dragged.is_empty(),
            "the hook took it for a filled window and gave it its pre-Fill size: {dragged:?}"
        );
        let line = left_by(&id, "moved")?;
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near_by(frame, want, 2),
            "the window's frame is {}, want its old size where the move left it: {} (before the Fill: {})",
            rect_text(frame),
            rect_text(want),
            rect_text(small)
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        Ok(line)
    })?;
    note(line);
    finish(&s)
}

/// The window on the left screen; with one screen, a set-up failure.
pub fn on_left_screen(w: &TestWindow) -> Result<Screen, String> {
    let left = left_screen().ok_or("set-up: no screen left of the primary")?;
    w.place(left.rect.left + 124, left.rect.top + 100, 640, 420);
    ensure!(
        screen_of(w.hwnd()).is_some_and(|on| on.rect == left.rect),
        "set-up: the window did not go to the left screen"
    );
    Ok(left)
}

/// A full screen on one screen leaves the other's windows alone, never cloaked even for a moment.
pub fn two_screens_switch_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let primary = primary_screen();
    let l = TestWindow::open("e2e L");
    on_left_screen(&l)?;
    let l_old = l.frame();
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e A");
    let a_old = a.frame();

    let watch = CloakWatch::start(&[&l]);
    maximize_by_api(&a);
    let entered = full_screen(&a);
    thread::sleep(OBSERVE);
    let watched = watch.stop();
    entered.map_err(|e| format!("A: {e}"))?;
    watched.map_err(|e| format!("L, on the other screen: {e}"))?;
    let frame = l.frame();
    ensure!(
        near(frame, l_old),
        "L moved: its frame is {frame:?}, want {l_old:?}"
    );

    // L full screen on its screen: A stays shown on the primary.
    let shown_before = shown_lines(&primary.device).len();
    l.activate();
    maximize_by_api(&l);
    full_screen_beside(&l, &[&h]).map_err(|e| format!("L: {e}"))?;
    ensure!(
        !is_cloaked(a.hwnd()) && !a.is_maximized() && covers(a.frame(), a.monitor()),
        "A is not full screen and shown on the primary"
    );
    let shown = shown_lines(&primary.device);
    ensure!(
        shown.len() == shown_before,
        "the primary showed another space: {:?}",
        &shown[shown_before..]
    );

    leave_by_api(&l);
    left_full_screen(&l, l_old).map_err(|e| format!("L left: {e}"))?;
    ensure!(
        hidden_by_shell(h.hwnd()),
        "the primary's home window is shown"
    );
    a.activate();
    leave_by_api(&a);
    left_full_screen(&a, a_old).map_err(|e| format!("A left: {e}"))?;
    finish(&s)
}

/// At negative x: full screen covers the left screen, and leaving puts the window back.
pub fn full_screen_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e left home");
    let left = on_left_screen(&h)?;
    let w = TestWindow::open("e2e left");
    on_left_screen(&w)?;
    w.place(left.rect.left + 200, left.rect.top + 160, 600, 400);
    let old = w.frame();
    w.click_maximize_button();
    let space = full_screen(&w)?;
    let frame = w.frame();
    ensure!(
        covers(frame, left.rect),
        "the frame {frame:?} does not cover the left screen {:?}",
        left.rect
    );
    let strip = strip_of(&left.device);
    ensure!(
        strip
            .as_ref()
            .is_some_and(|st| st.shown == space && st.spaces.last() == Some(&(space, true))),
        "the left screen's strip is {strip:?}, want space {space} last and shown"
    );
    w.click_maximize_button();
    left_full_screen(&w, old)?;
    ensure!(
        !is_cloaked(h.hwnd()),
        "the left home window is still cloaked"
    );
    finish(&s)
}

/// A window opened on a full-screen space goes home with it when the full-screen window leaves.
pub fn other_window_on_full_screen_space_goes_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e A");
    let old = a.frame();
    maximize_by_api(&a);
    full_screen(&a)?;
    // A dialog's frame: M9 leaves it on A's space, as M8 joins it.
    let guest = TestWindow::open_dialog("e2e guest");
    ensure!(
        !is_cloaked(guest.hwnd()) && hidden_by_shell(h.hwnd()),
        "set-up: the guest did not open on A's space"
    );
    let leaving = Instant::now();
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    ensure!(
        !is_cloaked(guest.hwnd()) && !is_cloaked(h.hwnd()),
        "the guest or the home window is not shown at home"
    );
    note(format!(
        "home in {} ms",
        leaving.elapsed().saturating_sub(FOCUS_HOLD).as_millis()
    ));
    finish(&s)
}

/// A dialog-framed window, which M9 leaves alone, opened while a full-screen space is shown joins that space.
pub fn new_window_joins_shown_space(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e A");
    let old = a.frame();
    maximize_by_api(&a);
    let space = full_screen(&a)?;
    let strip = strip_of(&dev);
    // A dialog's frame: M9 leaves it on the shown space, so M8's join is what this sees.
    let c = TestWindow::open_helper(
        "e2e C",
        &Helper {
            flags: &["--kind", "dialog"],
            ..Helper::default()
        },
    );
    holds(OBSERVE, || {
        ensure!(!is_cloaked(c.hwnd()), "C is cloaked");
        ensure!(hidden_by_shell(h.hwnd()), "the home window is shown");
        ensure!(
            !is_cloaked(a.hwnd()) && covers(a.frame(), a.monitor()),
            "A is not full screen and shown"
        );
        ensure!(
            strip_of(&dev) == strip,
            "the strip changed: {:?}",
            strip_of(&dev)
        );
        Ok(())
    })
    .map_err(|e| format!("C opened on space {space}: {e}"))?;
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    ensure!(
        !is_cloaked(c.hwnd()) && !is_cloaked(h.hwnd()),
        "C or the home window is not shown at home"
    );
    finish(&s)
}

/// A window owned by one on a hidden space is hidden with it, wherever the user is.
pub fn dialog_follows_owner(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e owner");
    let a = TestWindow::open("e2e A");
    let old = a.frame();
    maximize_by_api(&a);
    full_screen(&a)?;
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let d = TestWindow::open_helper(
        "e2e dialog",
        &Helper {
            flags: &["--owned-by", &owner, "--no-activate"],
            no_activate: true,
            ..Helper::default()
        },
    );
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(d.hwnd()), "the dialog is shown");
        Ok(())
    })?;
    holds(OBSERVE, || {
        ensure!(hidden_by_shell(d.hwnd()), "the dialog is shown");
        ensure!(hidden_by_shell(h.hwnd()), "its owner is shown");
        ensure!(
            foreground() == a.hwnd(),
            "A lost the focus (foreground: {})",
            foreground_text()
        );
        Ok(())
    })?;
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    ensure!(
        !is_cloaked(d.hwnd()) && !is_cloaked(h.hwnd()),
        "the dialog or its owner is not shown at home"
    );
    finish(&s)
}
