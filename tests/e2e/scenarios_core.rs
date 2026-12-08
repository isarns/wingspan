//! The scenarios for rules 1 to 3 with the default settings.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LWIN, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE};
use windows::core::GUID;
use wingspan::decide::{is_own_desktop_name, own_desktop_name};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::windows::*;

// ------------------------------------------------------------- scenarios

/// wingspan starts, says it is ready, and quits within a second of being
/// asked, leaving no process behind.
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
    ensure!(
        after.starts_with(&before) && after.matches(" started").count() == 1,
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

/// The driver's own helpers do what scenarios rely on: a test window
/// takes the foreground when opened, follows maximize/restore/minimize/
/// hide, and `reset` clears windows and desktops.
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

pub fn maximize_by_api(w: &TestWindow) {
    w.show(SW_MAXIMIZE);
}

pub fn restore_by_api(w: &TestWindow) {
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
    let maximizing = Instant::now();
    maximize(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("after the maximize: {e}"))?;
    let there = maximizing.elapsed().saturating_sub(FOCUS_HOLD);
    let restoring = Instant::now();
    restore(&w);
    back_home(&w, s.home, &s.desktops, same_rect.then_some(rect))
        .map_err(|e| format!("after the restore: {e}"))?;
    let back = restoring.elapsed().saturating_sub(FOCUS_HOLD);
    // Both include the driver's input and its polling (10 ms by default).
    note(format!(
        "own desktop in {} ms, home in {} ms",
        there.as_millis(),
        back.as_millis()
    ));
    finish(&s)
}

/// A program maximizes its focused window: it gets its own desktop.
pub fn maximize_by_api_enters(ctx: &Ctx) -> Result<(), String> {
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

pub fn maximize_by_win_up(ctx: &Ctx) -> Result<(), String> {
    round_trip(ctx, "e2e win up", TestWindow::win_up, restore_by_api, true)
}

pub fn maximize_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e title double click",
        TestWindow::double_click_title,
        restore_by_api,
        true,
    )
}

pub fn maximize_by_button_click(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e button",
        TestWindow::click_maximize_button,
        restore_by_api,
        true,
    )
}

/// Dragging moves the window, so it does not come back to its old place.
pub fn maximize_by_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e drag",
        TestWindow::drag_to_top,
        restore_by_api,
        false,
    )
}

pub fn restore_returns_home(ctx: &Ctx) -> Result<(), String> {
    round_trip(ctx, "e2e restore", maximize_by_api, restore_by_api, true)
}

pub fn restore_by_win_down(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e win down",
        maximize_by_api,
        TestWindow::win_down,
        true,
    )
}

pub fn restore_by_title_double_click(ctx: &Ctx) -> Result<(), String> {
    round_trip(
        ctx,
        "e2e restore double click",
        maximize_by_api,
        TestWindow::double_click_title,
        true,
    )
}

pub fn close_returns_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open("e2e close");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    w.close();
    finish(&s)
}

/// A hide-to-tray app hides its window instead of closing it.
pub fn hide_returns_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e hide");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    w.hide();
    finish(&s)
}

/// Home in the middle of three desktops: the own desktop goes right after
/// it (the late reorder moves it there a second after the enter), and the
/// others keep their order throughout.
pub fn own_desktop_is_right_of_home(ctx: &Ctx) -> Result<(), String> {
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
        "indexes: own {:?}, last {:?}, want 2 and 3",
        index(own),
        index(last)
    );
    restore_by_api(&w);
    back_home(&w, middle, &s.desktops, None)?;
    finish(&s)
}

/// A window that maximizes itself while another program has the
/// foreground is left alone.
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
pub fn already_tracked_is_not_entered_twice(ctx: &Ctx) -> Result<(), String> {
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
///
/// wingspan is still working through the ten toggles when the driver is
/// done with them: its last enter can start after the window already
/// looks settled, and the leave right after it removes that desktop
/// again. So the check after the ten starts once wingspan's log has gone
/// quiet ([`LOG_QUIET`]).
pub fn quick_toggle_settles_home(ctx: &Ctx) -> Result<(), String> {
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
    let quiet = log_goes_quiet().map_err(|e| format!("after 10 toggles: {e}"))?;
    note(format!(
        "log quiet for {} ms, {} ms after the toggles",
        LOG_QUIET.as_millis(),
        quiet.as_millis()
    ));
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

/// The new desktop disappears at various moments while wingspan sets it
/// up: the window ends on home, nothing is left over, and the window's
/// later restore changes nothing.
pub fn own_desktop_removed_during_enter(ctx: &Ctx) -> Result<(), String> {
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
pub fn forget_when_own_desktop_removed(ctx: &Ctx) -> Result<(), String> {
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
pub fn sent_home_quietly(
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
pub fn two_windows_either_order(ctx: &Ctx) -> Result<(), String> {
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
pub fn background_restore_does_not_pull_user(ctx: &Ctx) -> Result<(), String> {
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
    winvd::remove_desktop(third, s.home).map_err(|e| format!("remove the third desktop: {e:?}"))?;
    finish(&s)
}

/// How long after wingspan's switch the user clicks in
/// `late_click_is_never_overridden`: later than wingspan may still ask
/// for the focus, sooner than a person usually reacts.
const LATE_CLICK: Duration = Duration::from_millis(150);

/// A tracked window restores itself while the user looks at its own
/// desktop, with W (another program's window, pinned to all desktops) in
/// front. wingspan takes the user home and may ask for the window's focus
/// right after the switch; 150 ms after the switch the user clicks in W.
/// W keeps the focus from then on, and every focus request wingspan
/// logged came within its budget after the switch.
///
/// With the instant switch (no settings file: `animation = off`): with
/// Windows' slide, Windows reports home on screen when the slide starts,
/// and a click 150 ms later falls while the slide still plays and never
/// reaches W (measured), whatever wingspan does.
pub fn late_click_is_never_overridden(ctx: &Ctx) -> Result<(), String> {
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

    let seen = ForegroundLog::start();
    a.show(SW_SHOWNOACTIVATE);
    ensure!(
        wait_until(TIMEOUT, || current() == s.home),
        "wingspan did not take the user home"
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
            "after the click {} ms after the switch: {e}",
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
        "after the click {} ms after the switch, the foreground went to {after_click:?}",
        clicked.as_millis()
    );

    let id = log_id(&a);
    let left = wait_for(TIMEOUT, || {
        logged("leave", &id)
            .pop()
            .ok_or_else(|| format!("no leave line for {id}"))
    })?;
    let want = format!("leave {id} reason=restore visible=true");
    ensure!(
        left.starts_with(&want),
        "leave line {left:?}, want {want:?} (and the focus outcome)"
    );
    requests_within_budget(&left)?;
    note(format!(
        "clicked {}..{} ms after the switch; {left}",
        clicking.as_millis(),
        clicked.as_millis()
    ));

    winvd::unpin_window(w.hwnd()).map_err(|e| format!("unpin W: {e:?}"))?;
    finish(&s)
}

/// `list` with `own` inserted right after `home`.
pub fn inserted_after(list: &[GUID], home: GUID, own: GUID) -> Vec<GUID> {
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
pub fn log_tells_the_story(ctx: &Ctx) -> Result<(), String> {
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

/// The driver's Start-menu check works: a lone press of Win opens the
/// Start menu, the driver recognises it, and Esc closes it again, for
/// good.
///
/// "For good" is held for [`OBSERVE`] before the test window closes:
/// closing it while the Start menu still finishes closing makes Windows
/// hand the activation back to the Start menu, which shows again (measured
/// in the test VM, with this driver and M1's alike: the cleanup then found
/// the menu open in 5 of 6 runs; with the window kept 2.5 s, in none).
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

/// How long the user keeps Win down after Win+Up in the scenarios that
/// hold it.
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

/// Win+Up the way people often press it: Win stays down for half a second
/// after Up is let go, while wingspan enters. The window gets its own
/// desktop and keeps the focus, and letting go of Win opens no Start menu.
pub fn win_held_while_entering(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e win held");
    let seen = ForegroundLog::start();
    w.win_up_holding_win(WIN_HOLD);
    let entered = entered(&w, s.home, &s.desktops).and_then(|_| {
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
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)?;
    finish(&s)
}

/// The user keeps moving the mouse while a double-click on the title bar
/// gives the window its own desktop: it still ends there with the focus.
pub fn mouse_moving_while_entering(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e mouse moving");
    let around = w.client_middle();
    w.double_click_title();
    let mouse = MovingMouse::start(around);
    let entered = entered(&w, s.home, &s.desktops);
    drop(mouse);
    entered?;
    let id = log_id(&w);
    let line = logged("enter", &id)
        .pop()
        .ok_or_else(|| format!("no enter line for {id}"))?;
    requests_within_budget(&line)?;
    note(line);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)?;
    finish(&s)
}

/// The user drags the title bar of the window on its own desktop down
/// from the top edge, which restores it, and keeps the button down while
/// wingspan sends it home: it ends restored on home with nothing left over.
pub fn restore_by_title_drag(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e title drag");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let from = w.caption_point();
    let to = POINT {
        x: from.x,
        y: from.y + 300,
    };
    let id = log_id(&w);
    drag_holding(from, to, || {
        // wingspan moves the window and switches while the button is down.
        let left = wait_for(TIMEOUT, || {
            logged("leave", &id)
                .pop()
                .ok_or_else(|| format!("no leave line for {id} while the button is down"))
        })?;
        ensure!(
            current() == s.home,
            "home is not on screen yet while the button is down"
        );
        note(left);
        Ok(())
    })?;
    back_home(&w, s.home, &s.desktops, None)?;
    finish(&s)
}
