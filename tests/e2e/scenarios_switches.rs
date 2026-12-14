//! Scenarios for Windows' slide (`animation = slide`) and the late reorder's placement.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::core::GUID;
use wingspan::switches::REORDER_DELAY;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::windows::*;

pub const SLIDE: &str = "animation = slide\n";

/// The last `switch` line wingspan logged for a switch to `to`.
pub fn switch_line(to: GUID) -> Option<String> {
    let start = format!("switch to={to:?} ");
    log_lines()
        .into_iter()
        .rev()
        .find(|l| l.starts_with(&start))
}

/// The value of `name=` in a log line.
pub fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    line.split(' ')
        .find_map(|t| t.strip_prefix(prefix.as_str()))
}

/// Waits for the switch line to `to` and checks it went by `path`; returns the line.
pub fn switched_by(to: GUID, path: &str) -> Result<String, String> {
    let line = wait_for(TIMEOUT, || {
        switch_line(to).ok_or_else(|| format!("no switch line for {:08X}", to.data1))
    })?;
    ensure!(
        field(&line, "path") == Some(path),
        "switch went another way: {line:?}, want path={path}"
    );
    Ok(line)
}

/// How long the switch in `line` took, as wingspan logged it.
pub fn took(line: &str) -> String {
    field(line, "ms").map_or_else(|| "?".to_owned(), |ms| format!("{ms} ms"))
}

/// Windows reports the new desktop when its slide starts; in the VM the slide plays ~1.5 s.
pub const SLIDE_PLAYS: Duration = Duration::from_millis(2500);

/// Home is the only desktop, so the own desktop is made right of it, where the slide reaches.
pub fn slide_enter_arrives(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    let w = TestWindow::open("e2e slide");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    let there = switched_by(own, "slide").map_err(|e| format!("entering: {e}"))?;
    thread::sleep(SLIDE_PLAYS);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)?;
    let back = switched_by(s.home, "slide").map_err(|e| format!("leaving: {e}"))?;
    note(format!(
        "slide in {}, slide back {}",
        took(&there),
        took(&back)
    ));
    finish(&s)
}

pub fn slide_with_win_held_arrives(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    let w = TestWindow::open("e2e slide win held");
    let seen = ForegroundLog::start();
    w.win_up_holding_win(WIN_HOLD);
    let entered = entered(&w, s.home, &s.desktops).and_then(|own| {
        holds(Duration::from_secs(1), || {
            ensure!(
                foreground() == w.hwnd(),
                "the window lost the focus after Win was let go (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
        .map(|()| own)
    });
    let foregrounds = seen.stop();
    let own = entered?;
    start_menu_stayed_shut(&foregrounds)?;
    let there = switched_by(own, "slide")?;
    thread::sleep(SLIDE_PLAYS);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)?;
    let back = switched_by(s.home, "slide").map_err(|e| format!("leaving: {e}"))?;
    note(format!(
        "slide in {} (Win held), slide back {}",
        took(&there),
        took(&back)
    ));
    finish(&s)
}

pub fn slide_with_modifiers_held_arrives(ctx: &Ctx) -> Result<(), String> {
    const HELD: [(VIRTUAL_KEY, &str); 3] = [
        (VK_LCONTROL, "Ctrl"),
        (VK_LSHIFT, "Shift"),
        (VK_LMENU, "Alt"),
    ];
    let _app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    let mut notes = Vec::new();
    for (vk, name) in HELD {
        let w = TestWindow::open(&format!("e2e slide {name} held"));
        let seen = ForegroundLog::start();
        send(&[key(vk, false)], "keys");
        maximize_by_api(&w);
        let entered = entered(&w, s.home, &s.desktops)
            .and_then(|own| switched_by(own, "slide"))
            .and_then(|line| {
                ensure!(
                    key_is_down(vk),
                    "{name} is no longer down while the user holds it"
                );
                Ok(line)
            });
        send(&[key(vk, true)], "keys");
        let foregrounds = seen.stop();
        let line = entered.map_err(|e| format!("{name} held: {e}"))?;
        start_menu_stayed_shut(&foregrounds).map_err(|e| format!("{name} held: {e}"))?;
        notes.push(format!("{name} {}", took(&line)));
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("{name} held: {e}"))?;
    }
    note(format!("slide in with a key held: {}", notes.join(", ")));
    finish(&s)
}

/// A late slide must not carry the user past home; the path is noted (late cannot be forced).
pub fn slide_leave_during_slide_stays_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(SLIDE));
    let home = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    go_to(home);
    let s = Start::now();
    let w = TestWindow::open("e2e slide quick");
    maximize_by_api(&w);
    entered(&w, home, &s.desktops)?;
    restore_by_api(&w);
    back_home(&w, home, &s.desktops, None)?;
    holds(OBSERVE, || {
        ensure!(current() == home, "the user left home");
        Ok(())
    })?;
    let line = switch_line(home).ok_or("no switch line for the leave")?;
    let path = field(&line, "path");
    ensure!(
        path == Some("slide")
            || (path == Some("instant") && field(&line, "slide") == Some("timeout")),
        "the leave did not ask for the slide: {line:?}"
    );
    note(line);
    finish(&s)
}

pub fn slide_falls_back_when_not_adjacent(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    let home = s.home;
    let a = TestWindow::open("e2e A");
    maximize_by_api(&a);
    let own_a = entered(&a, home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    go_to(home);
    let b = TestWindow::open("e2e B");
    let with_a = desktops();
    maximize_by_api(&b);
    let own_b = entered(&b, home, &with_a).map_err(|e| format!("B: {e}"))?;
    let now = desktops();
    let next_to_home = now
        .iter()
        .position(|&d| d == home)
        .and_then(|h| now.get(h + 1));
    let ((far, own_far), (near, own_near)) = if next_to_home == Some(&own_b) {
        ((&a, own_a), (&b, own_b))
    } else {
        ((&b, own_b), (&a, own_a))
    };
    go_to(own_far);
    // As a user going there: the driver's API switch does not always focus that window.
    far.activate();
    restore_by_api(far);
    let only_near = inserted_after(&s.desktops, home, own_near);
    back_home(far, home, &only_near, None).map_err(|e| format!("the far one: {e}"))?;
    let line = switched_by(home, "instant")?;
    ensure!(
        field(&line, "slide") == Some("not_adjacent"),
        "the instant switch does not say why: {line:?}"
    );
    note(line);
    near.show(SW_SHOWNOACTIVATE);
    sent_home_quietly(near, home, &s.desktops, home, far.hwnd())
        .map_err(|e| format!("the near one: {e}"))?;
    finish(&s)
}

/// `w`, `guest` on `home`, `w` at `rect`, home on screen, desktops `want`, and it stays so.
fn landed(
    w: &TestWindow,
    guest: &TestWindow,
    home: GUID,
    want: &[GUID],
    rect: RECT,
) -> Result<Duration, String> {
    let check = || {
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
            desktop_of(guest.hwnd()) == Some(home),
            "the other window is not on home"
        );
        ensure!(current() == home, "home is not on screen");
        let at = w.rect();
        ensure!(at == rect, "the window is at {at:?}, want {rect:?}");
        Ok(())
    };
    let started = Instant::now();
    wait_for(TIMEOUT, check)?;
    let took = started.elapsed();
    holds(OBSERVE, check)?;
    Ok(took)
}

/// Focus is reported, not required: removing the desktop, Windows may activate the other.
pub fn other_window_on_own_desktop_goes_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e A");
    let normal = a.rect();
    maximize_by_api(&a);
    let own = entered(&a, s.home, &s.desktops)?;
    let guest = TestWindow::open("e2e guest");
    ensure!(
        desktop_of(guest.hwnd()) == Some(own),
        "set-up: the guest did not open on the own desktop"
    );
    restore_by_api(&a);
    let took = landed(&a, &guest, s.home, &s.desktops, normal)?;
    let focused = if foreground() == a.hwnd() {
        "the window".to_owned()
    } else if foreground() == guest.hwnd() {
        "the other window".to_owned()
    } else {
        foreground_text()
    };
    let line = switch_line(s.home).unwrap_or_default();
    let left = logged("leave", &log_id(&a)).pop().unwrap_or_default();
    note(format!(
        "home in {} ms, focus on {focused}; {line}; {left}",
        took.as_millis()
    ));
    finish(&s)
}

/// What `decide::reorder_moves` assumes, undocumented by winvd: `move_desktop` moves right too.
pub fn move_desktop_index_is_the_new_place(_: &Ctx) -> Result<(), String> {
    let create = || {
        winvd::create_desktop()
            .and_then(|d| d.get_id())
            .map_err(|e| format!("create a desktop: {e:?}"))
    };
    let first = current();
    let (b, c, d) = (create()?, create()?, create()?);
    ensure!(
        desktops() == [first, b, c, d],
        "set-up: desktops {}",
        order(&desktops())
    );
    let mut steps = Vec::new();
    for (desktop, to, want) in [
        (b, 2, [first, c, b, d]),
        (b, 3, [first, c, d, b]),
        (b, 0, [b, first, c, d]),
        (d, 1, [b, d, first, c]),
    ] {
        winvd::move_desktop(desktop, to).map_err(|e| format!("move: {e:?}"))?;
        let moved = wait_for(TIMEOUT, || {
            let now = desktops();
            ensure!(
                now == want,
                "after moving {:08X} to {to}: desktops {}, want {}",
                desktop.data1,
                order(&now),
                order(&want)
            );
            Ok(())
        });
        steps.push(format!(
            "{:08X} to {to}: {}",
            desktop.data1,
            order(&desktops())
        ));
        moved?;
    }
    note(steps.join("; "));
    Ok(())
}

/// The lines wingspan logged about reordering desktops.
fn reorder_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("reorder"))
        .collect()
}

pub fn reorder_is_skipped_after_quick_leave(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let home = current();
    let right = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    let s = Start::now();
    ensure!(
        s.home == home && s.desktops == [home, right],
        "set-up: desktops {}, home on screen: {}",
        order(&s.desktops),
        s.home == home
    );
    let w = TestWindow::open("e2e quick leave");
    let id = log_id(&w);
    maximize_by_api(&w);
    wait_for(TIMEOUT, || {
        logged("enter", &id)
            .pop()
            .ok_or_else(|| format!("no enter line for {id}"))
    })?;
    let at_enter = desktops();
    restore_by_api(&w);
    ensure!(
        at_enter.len() == 3 && at_enter[..2] == s.desktops[..],
        "when the enter was logged the desktops were {}, want the new one at the end of {}",
        order(&at_enter),
        order(&s.desktops)
    );
    back_home(&w, home, &s.desktops, None)?;
    let enter_ms = logged_at("enter", &id).ok_or("no enter line")?;
    let leave_ms = logged_at("leave", &id).ok_or("no leave line")?;
    let gap = leave_ms.saturating_sub(enter_ms);
    ensure!(
        gap < REORDER_DELAY.as_millis() as u64,
        "set-up: the leave came {gap} ms after the enter, after the reorder's moment"
    );
    // Past the moment the reorder would have run.
    holds(OBSERVE, || {
        let reorders = reorder_lines();
        ensure!(reorders.is_empty(), "wingspan reordered: {reorders:?}");
        Ok(())
    })?;
    let failed: Vec<String> = log_lines()
        .into_iter()
        .filter(|l| l.contains("failed"))
        .collect();
    ensure!(failed.is_empty(), "failures logged: {failed:?}");
    note(format!("left {gap} ms after the enter (log times)"));
    finish(&s)
}

pub fn late_reorder_places_two_windows(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let home = s.home;
    let a = TestWindow::open("e2e A");
    maximize_by_api(&a);
    let own_a = entered(&a, home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    go_to(home);
    let b = TestWindow::open("e2e B");
    let b_id = log_id(&b);
    let with_a = desktops();
    maximize_by_api(&b);
    wait_for(TIMEOUT, || {
        logged("enter", &b_id)
            .pop()
            .ok_or_else(|| format!("no enter line for {b_id}"))
    })?;
    let at_enter = desktops();
    let own_b = entered(&b, home, &with_a).map_err(|e| format!("B: {e}"))?;
    let mut made_at_end = with_a.clone();
    made_at_end.push(own_b);
    ensure!(
        at_enter == made_at_end,
        "when B's enter was logged the desktops were {}, want {} (B's at the end)",
        order(&at_enter),
        order(&made_at_end)
    );
    let placed = [home, own_b, own_a];
    ensure!(
        desktops() == placed,
        "desktops {}, want {}",
        order(&desktops()),
        order(&placed)
    );
    ensure!(
        desktop_of(a.hwnd()) == Some(own_a) && a.is_maximized(),
        "A left its own desktop"
    );
    let reorders = reorder_lines();
    let want = format!("reorder own={own_b:?} to=1 ms=");
    ensure!(
        reorders.len() == 1 && reorders[0].starts_with(&want),
        "reorder lines {reorders:?}, want one starting {want:?}"
    );
    note(&reorders[0]);

    restore_by_api(&b);
    let only_a = inserted_after(&s.desktops, home, own_a);
    back_home(&b, home, &only_a, None).map_err(|e| format!("B: {e}"))?;
    a.show(SW_SHOWNOACTIVATE);
    sent_home_quietly(&a, home, &s.desktops, home, b.hwnd()).map_err(|e| format!("A: {e}"))?;
    finish(&s)
}

pub fn late_reorder_leaves_placed_desktops_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let home = current();
    let other = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    let s = Start::now();
    ensure!(
        s.home == home && s.desktops == [home, other],
        "set-up: desktops {}, home on screen: {}",
        order(&s.desktops),
        s.home == home
    );
    let a = TestWindow::open("e2e A");
    maximize_by_api(&a);
    let own_a = entered(&a, home, &s.desktops).map_err(|e| format!("A: {e}"))?;
    let a_moved = format!("reorder own={own_a:?} to=1 ms=");
    wait_for(TIMEOUT, || {
        let reorders = reorder_lines();
        ensure!(
            reorders.len() == 1 && reorders[0].starts_with(&a_moved),
            "reorder lines {reorders:?}, want one starting {a_moved:?}"
        );
        Ok(())
    })
    .map_err(|e| format!("A's pass: {e}"))?;

    // The user moves A's desktop to the end of the row.
    go_to(home);
    winvd::move_desktop(own_a, 2).map_err(|e| format!("move A's desktop: {e:?}"))?;
    let by_user = [home, other, own_a];
    wait_for(TIMEOUT, || {
        let now = desktops();
        ensure!(
            now == by_user,
            "set-up: desktops {}, want {}",
            order(&now),
            order(&by_user)
        );
        Ok(())
    })?;

    let b = TestWindow::open("e2e B");
    maximize_by_api(&b);
    // Waits for B's pass to put B's desktop right of home.
    let own_b = entered(&b, home, &by_user).map_err(|e| format!("B: {e}"))?;
    let b_moved = format!("reorder own={own_b:?} to=1 ms=");
    wait_for(TIMEOUT, || {
        ensure!(
            reorder_lines().iter().any(|l| l.starts_with(&b_moved)),
            "no line starting {b_moved:?}"
        );
        Ok(())
    })
    .map_err(|e| format!("B's pass: {e}"))?;
    // A move of A's desktop in the same pass would come right after B's.
    let placed = [home, own_b, other, own_a];
    holds(OBSERVE, || {
        let now = desktops();
        ensure!(
            now == placed,
            "desktops {}, want {}",
            order(&now),
            order(&placed)
        );
        let reorders = reorder_lines();
        ensure!(
            reorders.len() == 2
                && reorders[0].starts_with(&a_moved)
                && reorders[1].starts_with(&b_moved),
            "reorder lines {reorders:?}, want A's first pass and then B's only"
        );
        ensure!(
            desktop_of(a.hwnd()) == Some(own_a) && a.is_maximized(),
            "A left its own desktop"
        );
        Ok(())
    })?;
    note(reorder_lines().join("; "));

    restore_by_api(&b);
    back_home(&b, home, &by_user, None).map_err(|e| format!("B: {e}"))?;
    a.show(SW_SHOWNOACTIVATE);
    sent_home_quietly(&a, home, &s.desktops, home, b.hwnd()).map_err(|e| format!("A: {e}"))?;
    finish(&s)
}

/// The log time of the last `verb` line for `id`.
fn last_logged_at(verb: &str, id: &str) -> Option<u64> {
    log_text().lines().rev().find_map(|line| {
        let (ms, msg) = line.trim_start().split_once(' ')?;
        let mut words = msg.split(' ');
        (words.next() == Some(verb) && words.any(|w| w == id))
            .then(|| ms.parse().ok())
            .flatten()
    })
}

/// The `reorder` lines with their log times, oldest first.
fn timed_reorder_lines() -> Vec<(u64, String)> {
    log_text()
        .lines()
        .filter_map(|line| {
            let (ms, msg) = line.trim_start().split_once(' ')?;
            let ms = ms.parse().ok()?;
            msg.starts_with("reorder").then(|| (ms, msg.to_owned()))
        })
        .collect()
}

/// Two windows entered within the delay need two moves: one a pass, a whole delay apart.
pub fn late_reorder_moves_one_desktop_a_pass(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let home = current();
    let other = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    let s = Start::now();
    ensure!(
        s.home == home && s.desktops == [home, other],
        "set-up: desktops {}, home on screen: {}",
        order(&s.desktops),
        s.home == home
    );
    let a = TestWindow::open("e2e A");
    let b = TestWindow::open("e2e B");
    let (a_id, b_id) = (log_id(&a), log_id(&b));
    let entered_at = |id: &str, before: usize| {
        wait_for(TIMEOUT, || {
            ensure!(logged("enter", id).len() > before, "no enter line for {id}");
            last_logged_at("enter", id).ok_or_else(|| format!("no time on {id}'s enter"))
        })
    };
    let a_entered = set_up_tries(&s, || {
        let (a_before, b_before) = (logged("enter", &a_id).len(), logged("enter", &b_id).len());
        b.activate();
        maximize_by_api(&b);
        let b_at = entered_at(&b_id, b_before)?;
        go_to(home);
        a.activate();
        maximize_by_api(&a);
        let a_at = entered_at(&a_id, a_before)?;
        let early: Vec<String> = timed_reorder_lines()
            .into_iter()
            .filter(|&(ms, _)| ms > b_at && ms < a_at)
            .map(|(_, line)| line)
            .collect();
        if early.is_empty() {
            return Ok(Ok(a_at));
        }
        restore_by_api(&a);
        ensure!(
            wait_until(TIMEOUT, || logged("leave", &a_id).len() > a_before),
            "A did not leave"
        );
        restore_by_api(&b);
        Ok(Err(format!(
            "B's pass came before A's enter ({} ms after B's): {early:?}",
            a_at.saturating_sub(b_at)
        )))
    })?;
    let own_a = desktop_of(a.hwnd()).ok_or("A is on no desktop")?;
    let own_b = desktop_of(b.hwnd()).ok_or("B is on no desktop")?;
    let placed = [home, own_a, own_b, other];
    let passes = wait_for(REORDER_DELAY * 2 + REORDER_WAIT, || {
        let passes: Vec<(u64, String)> = timed_reorder_lines()
            .into_iter()
            .filter(|&(ms, _)| ms > a_entered)
            .collect();
        ensure!(
            passes.len() >= 2,
            "reorder lines since A's enter: {passes:?}"
        );
        Ok(passes)
    })?;
    holds(OBSERVE, || {
        let now = desktops();
        ensure!(
            now == placed,
            "desktops {}, want {}",
            order(&now),
            order(&placed)
        );
        let since = timed_reorder_lines()
            .into_iter()
            .filter(|&(ms, _)| ms > a_entered)
            .count();
        ensure!(since == 2, "{since} reorder lines since A's enter, want 2");
        Ok(())
    })?;
    let (first, second) = (&passes[0], &passes[1]);
    ensure!(
        first
            .1
            .starts_with(&format!("reorder own={own_a:?} to=1 ms="))
            && second
                .1
                .starts_with(&format!("reorder own={own_b:?} to=2 ms=")),
        "reorder lines {passes:?}, want A's desktop to 1, then B's to 2"
    );
    // The timer's ticks may round its delay down a little.
    let gap = second.0 - first.0;
    ensure!(
        gap + 50 >= REORDER_DELAY.as_millis() as u64,
        "the second move came {gap} ms after the first, want a whole reorder delay"
    );
    note(format!("second move {gap} ms after the first"));

    restore_by_api(&a);
    let only_b = inserted_after(&s.desktops, home, own_b);
    back_home(&a, home, &only_b, None).map_err(|e| format!("A: {e}"))?;
    b.show(SW_SHOWNOACTIVATE);
    sent_home_quietly(&b, home, &s.desktops, home, a.hwnd()).map_err(|e| format!("B: {e}"))?;
    finish(&s)
}

/// A leave just before a pending pass puts the move off by a whole delay after the leave.
pub fn late_reorder_waits_after_a_leave(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let home = current();
    let other = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    let s = Start::now();
    ensure!(
        s.home == home && s.desktops == [home, other],
        "set-up: desktops {}, home on screen: {}",
        order(&s.desktops),
        s.home == home
    );
    let a = TestWindow::open("e2e A");
    let b = TestWindow::open("e2e B");
    let (a_id, b_id) = (log_id(&a), log_id(&b));
    let (left_at, a_at) = set_up_tries(&s, || {
        let (a_before, b_before) = (logged("enter", &a_id).len(), logged("leave", &b_id).len());
        b.activate();
        maximize_by_api(&b);
        let own_b = entered(&b, home, &s.desktops).map_err(|e| format!("B: {e}"))?;
        go_to(home);
        a.activate();
        maximize_by_api(&a);
        wait_for(TIMEOUT, || {
            ensure!(
                logged("enter", &a_id).len() > a_before,
                "no enter line for A"
            );
            Ok(())
        })?;
        let a_at = last_logged_at("enter", &a_id).ok_or("no time on A's enter")?;
        b.show(SW_SHOWNOACTIVATE);
        wait_for(TIMEOUT, || {
            ensure!(
                logged("leave", &b_id).len() > b_before,
                "no leave line for B"
            );
            Ok(())
        })?;
        let left_at = last_logged_at("leave", &b_id).ok_or("no time on B's leave")?;
        let early: Vec<String> = timed_reorder_lines()
            .into_iter()
            .filter(|&(ms, _)| ms > a_at && ms < left_at)
            .map(|(_, line)| line)
            .collect();
        if early.is_empty() {
            return Ok(Ok((left_at, a_at)));
        }
        restore_by_api(&a);
        ensure!(
            wait_until(TIMEOUT, || logged("leave", &a_id).len() > a_before),
            "A did not leave"
        );
        Ok(Err(format!(
            "A's pass came before B's leave ({} ms after A's enter): {early:?}; B's desktop {own_b:?}",
            left_at.saturating_sub(a_at)
        )))
    })?;
    let own_a = desktop_of(a.hwnd()).ok_or("A is on no desktop")?;
    let placed = inserted_after(&s.desktops, home, own_a);
    let pass = wait_for(REORDER_DELAY * 2 + REORDER_WAIT, || {
        timed_reorder_lines()
            .into_iter()
            .find(|&(ms, _)| ms > left_at)
            .ok_or_else(|| "no reorder line since B's leave".to_owned())
    })?;
    ensure!(
        pass.1
            .starts_with(&format!("reorder own={own_a:?} to=1 ms=")),
        "reorder line {pass:?}, want A's desktop to 1"
    );
    // The timer's ticks may round its delay down a little.
    let gap = pass.0 - left_at;
    ensure!(
        gap + 50 >= REORDER_DELAY.as_millis() as u64,
        "the move came {gap} ms after B's leave, want a whole reorder delay"
    );
    holds(OBSERVE, || {
        let now = desktops();
        ensure!(
            now == placed,
            "desktops {}, want {}",
            order(&now),
            order(&placed)
        );
        Ok(())
    })?;
    note(format!(
        "B left {} ms after A's enter; A's desktop moved {gap} ms after that",
        left_at.saturating_sub(a_at)
    ));
    restore_by_api(&a);
    back_home(&a, home, &s.desktops, None).map_err(|e| format!("A: {e}"))?;
    finish(&s)
}

/// Lines for desktop changes wingspan did not make (`desktops::look_at_screen`), oldest first.
fn unasked_changes() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("desktop changed "))
        .collect()
}

pub fn unasked_switch_is_logged(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e unasked switch");
    let id = log_id(&w);
    maximize_by_api(&w);
    let own = wait_for(TIMEOUT, || {
        let enters = logged("enter", &id);
        let line = enters
            .last()
            .filter(|l| !l.starts_with("enter failed"))
            .ok_or_else(|| format!("no enter line: {enters:?}"))?;
        let own = desktops()
            .into_iter()
            .find(|d| line.contains(&format!("own={d:?}")))
            .ok_or_else(|| format!("its own desktop is gone: {line}"))?;
        ensure!(current() == own, "its own desktop is not on screen");
        // An animated enter ends with its overlay (`anim: over`); wingspan looks between actions.
        let lines = log_lines();
        let count = |verb: &str| {
            let start = format!("anim: {verb} {id} ");
            lines.iter().filter(|l| l.starts_with(&start)).count()
        };
        ensure!(count("asked") == count("over"), "its animation is not over");
        Ok(own)
    })?;
    let since_enter = Instant::now();
    go_to(s.home);
    // wingspan reads the desktop as it handles events: switch back only after its first line.
    wait_for(TIMEOUT, || {
        ensure!(
            !unasked_changes().is_empty(),
            "no `desktop changed` line for the switch home ({} ms after the enter line)",
            since_enter.elapsed().as_millis()
        );
        Ok(())
    })?;
    go_to(own);
    let switched_ms = since_enter.elapsed().as_millis();
    let want = [(s.home, own), (own, s.home)];
    let is_one = |line: &str, (to, from): (GUID, GUID)| {
        line.starts_with(&format!("desktop changed to={to:?} "))
            && field(line, "from") == Some(format!("{from:?}").as_str())
            && line.ends_with(": not by wingspan")
    };
    wait_for(TIMEOUT, || {
        let lines = unasked_changes();
        ensure!(
            lines.len() >= want.len(),
            "{} `desktop changed` lines, want {} (the driver's switches took {switched_ms} ms from the enter line): {lines:?}",
            lines.len(),
            want.len()
        );
        Ok(())
    })?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    holds(OBSERVE, || {
        let lines = unasked_changes();
        ensure!(
            lines.len() == want.len()
                && lines
                    .iter()
                    .zip(want)
                    .all(|(line, change)| is_one(line, change)),
            "want a `desktop changed` line to home from the own desktop, then one back, and no other: {lines:?}"
        );
        Ok(())
    })?;
    note(format!(
        "the driver's two switches within {switched_ms} ms of the enter line; {}",
        unasked_changes().join("; ")
    ));
    finish(&s)
}

fn key_is_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
    state < 0
}
