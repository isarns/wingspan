//! The scenarios for how wingspan switches desktops, with Windows' own
//! slide (`animation = slide` in the settings file), and for where the late
//! reorder puts a window's own desktop.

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

/// A settings file that turns Windows' slide on.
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

/// Waits for wingspan's line about its switch to `to`, and checks it went
/// by `path` (`slide` or `instant`). Returns the line.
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

/// How long the slide scenarios look at the window before restoring it:
/// Windows reports the new desktop as current when its slide starts, and
/// in the test VM the slide then plays for about 1.5 s (measured). A
/// restore during it is `slide_leave_during_slide_stays_home`.
pub const SLIDE_PLAYS: Duration = Duration::from_millis(2500);

/// With the slide on, entering and leaving both slide (home is the only
/// desktop, so the own desktop is made right of it), arrive, and end as
/// with the instant switch.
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

/// With the slide on, Win+Up with Win still held for half a second: the
/// slide uses the held Win, arrives, and letting go of Win opens no Start
/// menu.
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

/// With the slide on, a window is maximized while the user holds Ctrl,
/// Shift or Alt: wingspan lets go of what would change the shortcut,
/// slides, and leaves the key down as the user holds it; the window enters
/// as usual and no Start menu opens.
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

/// With the slide on, the window is restored right after the enter is
/// seen, about 0.3 to 0.6 s after Windows started
/// the slide, which in this VM plays for about 1.5 s; there is a desktop
/// left of home. Checked: the leave asked for the slide (it went by the
/// slide, or instantly after the slide did not arrive in time, which the
/// line notes), and the user ends on home and stays there for a while: a
/// slide that came too late must not carry them on to the desktop left of
/// home. Which of the two ways ran is noted; the scenario cannot force
/// the late one.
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

/// With the slide on, a window whose home is not next to its own desktop
/// (another window's own desktop is in between) goes home instantly. A and
/// B are maximized from one home, which ends [home, B's, A's]; the window
/// of the own desktop two away from home is restored while the user looks
/// at it.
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
    // As when the user goes there: Windows' own switch focuses the window
    // there. The driver's API switch does not always do that (measured:
    // after the late reorder moved the desktop on screen, it left the
    // focus with the window on that desktop every time).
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

/// Waits until `w` and `guest` are on `home`, `w` restored at `rect`, home
/// on screen and the desktops exactly `want`, then checks it stays so for
/// a while. Returns how long the waiting took.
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

/// A tracked window is restored while another window the user opened on
/// its own desktop is there too: both end on home, home on screen, the own
/// desktop gone. Which of the two has the focus afterwards is reported,
/// not required: as it removes the own desktop, Windows may activate the
/// other window it moves home (measured), and wingspan does not ask for
/// the focus again after its moment has passed.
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

/// What `decide::reorder_moves` assumes of Windows: `move_desktop(d, i)`
/// puts `d` at place `i` of the new order (as removing it and inserting it
/// there would), moving right as well as left. winvd only documents a move
/// to the left.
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

/// A window is restored as soon as its enter is logged, while its own
/// desktop is still at the end of the row (home is not the last desktop,
/// so it needed the late reorder): it goes home before the reorder's
/// moment, and the reorder never runs: no reorder line, no failure
/// logged, nothing left over.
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

/// A then B are maximized from the same home: B's desktop is made at the
/// end of the row ([home, A's, B's] when B's enter is logged), and within
/// 3 s the late reorder's one logged move makes it [home, B's, A's], with
/// the user still on B's desktop and B focused, and A untouched.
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

/// An own desktop a pass of the late reorder placed is never moved
/// again. With another desktop right of home, A is maximized and its pass
/// moves A's desktop next to home: [home, A's, other]. The user (the
/// driver) then moves A's desktop to the end, [home, other, A's], and B
/// is maximized from home. B's pass places only B's desktop: the row ends
/// exactly [home, B's, other, A's], and the log has no move of A's
/// desktop after the first pass.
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

/// The log's lines for changes of the current desktop that wingspan did
/// not make (see `wingspan::desktops::look_at_screen`), oldest first.
fn unasked_changes() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("desktop changed "))
        .collect()
}

/// For a while after an enter (`wingspan::switches::WATCH_AFTER_ENTER`),
/// wingspan logs each change of the current desktop it did not make (by
/// Windows, or by the user): one `desktop changed to=<desktop> … from=
/// <desktop> …: not by wingspan` line (see
/// `wingspan::desktops::look_at_screen`). A window is maximized; the moment
/// its enter is over (its line logged, and its animation over if it had
/// one: wingspan's own switch, which has no such line), the driver
/// switches home, as a user would with Ctrl+Win+arrow, waits for that
/// line, and switches back to the window's own desktop, well within that
/// while: two lines, to home from the own desktop and back, in that order.
/// The restore's switch home, wingspan's own again, adds none.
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
        // An animated enter is over once its overlay is (`anim: over`):
        // wingspan looks only between actions.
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
    // wingspan reads the desktop when it handles the window's events, not
    // as they happen: the switch back waits for its first line, or a read
    // after it would see the own desktop twice.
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

/// Whether a key is down now.
fn key_is_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
    state < 0
}
