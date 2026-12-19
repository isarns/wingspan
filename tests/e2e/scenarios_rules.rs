//! Scenarios for rules 4 to 6, windows that open maximized, and the settings file.

use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowW, IsWindow, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::{GUID, w};
use wingspan::decide::{OPEN_GRACE, STORE_FRAME_CLASS, app_label};
use wingspan::settings::RELOAD_EVERY;
use wingspan::watch::RESTORE_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_anim::anim_lines;
use crate::scenarios_core::*;
use crate::scenarios_switches::*;
use crate::windows::*;

/// The file name the exclusion scenarios give a copy of the driver; listed with a lower-case ë.
const EXCLUDED_EXE: &str = "Ëxcluded App.EXE";

/// For [`OBSERVE`]: desktops as at the start, `w` on home, no enter beyond `enters_before`.
pub fn left_alone(s: &Start, w: &TestWindow, enters_before: usize) -> Result<(), String> {
    left_alone_for(OBSERVE, s, w, enters_before)
}

/// [`left_alone`], checked for `period`.
fn left_alone_for(
    period: Duration,
    s: &Start,
    w: &TestWindow,
    enters_before: usize,
) -> Result<(), String> {
    let id = log_id(w);
    holds(period, || {
        at_start(s)?;
        ensure!(desktop_of(w.hwnd()) == Some(s.home), "the window left home");
        let enters = logged("enter", &id);
        ensure!(
            enters.len() == enters_before,
            "wingspan entered: {:?}",
            &enters[enters_before.min(enters.len())..]
        );
        Ok(())
    })
}

/// Proves wingspan looks after `w`, so an earlier "left alone" had no other cause.
pub fn still_enters(s: &Start, w: &TestWindow) -> Result<(), String> {
    if w.is_maximized() {
        restore_by_api(w);
        ensure!(
            wait_until(TIMEOUT, || !w.is_maximized()),
            "the window did not restore"
        );
        // wingspan logs nothing when it sees an untracked window restored.
        thread::sleep(OPEN_WAIT);
    }
    if foreground() != w.hwnd() {
        w.activate();
    }
    maximize_by_api(w);
    entered(w, s.home, &s.desktops).map_err(|e| format!("maximized by hand later: {e}"))?;
    restore_by_api(w);
    back_home(w, s.home, &s.desktops, None).map_err(|e| format!("restored later: {e}"))
}

/// Desktops as at the start plus `own` right of home, `w` and the user on `own`, `w` not let go.
fn still_tracked(s: &Start, w: &TestWindow, own: GUID) -> Result<(), String> {
    let want = inserted_after(&s.desktops, s.home, own);
    let now = desktops();
    ensure!(
        now == want,
        "desktops {}, want {}",
        order(&now),
        order(&want)
    );
    ensure!(
        desktop_of(w.hwnd()) == Some(own),
        "the window left its own desktop"
    );
    ensure!(current() == own, "its own desktop left the screen");
    let id = log_id(w);
    let let_go: Vec<String> = ["leave", "forget"]
        .iter()
        .flat_map(|verb| logged(verb, &id))
        .collect();
    ensure!(
        let_go.is_empty(),
        "wingspan let go of the window: {let_go:?}"
    );
    Ok(())
}

/// Creates a desktop (at the end of the row).
pub fn new_desktop() -> Result<GUID, String> {
    winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))
}

/// Waits for a `forget` line for `w`.
fn forgotten(w: &TestWindow) -> Result<String, String> {
    let id = log_id(w);
    wait_for(TIMEOUT, || {
        logged("forget", &id)
            .pop()
            .ok_or_else(|| format!("no forget line for {id}"))
    })
}

pub fn minimize_keeps_tracking(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e minimize");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    w.minimize();
    ensure!(
        wait_until(TIMEOUT, || w.is_minimized()),
        "set-up: the window did not minimize"
    );
    holds(OBSERVE, || still_tracked(&s, &w, own)).map_err(|e| format!("while minimized: {e}"))?;
    w.restore();
    ensure!(
        wait_until(TIMEOUT, || !w.is_minimized() && w.is_maximized()),
        "set-up: the window did not come back maximized"
    );
    holds(OBSERVE, || still_tracked(&s, &w, own))
        .map_err(|e| format!("back from minimized: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

pub fn fullscreen_keeps_tracking(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e fullscreen",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    let animated = anim_lines();
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || w.is_fullscreen() && !w.is_maximized()),
        "set-up: the window is not fullscreen and restored (at {:?}, monitor {:?}, maximized {})",
        w.rect(),
        w.monitor(),
        w.is_maximized()
    );
    holds(OBSERVE, || still_tracked(&s, &w, own)).map_err(|e| format!("while fullscreen: {e}"))?;
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || !w.is_fullscreen() && w.is_maximized()),
        "set-up: the window did not come back maximized"
    );
    holds(OBSERVE, || still_tracked(&s, &w, own))
        .map_err(|e| format!("back from fullscreen: {e}"))?;
    no_new_animation(&animated).map_err(|e| format!("to fullscreen and back: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// A stalling guest can stretch the 30 ms restore past [`RESTORE_SETTLE`]: then a new window.
pub fn restore_then_maximize_within_settle_stays(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, own, timing, animated) = set_up_tries(&s, || {
        let w = TestWindow::open("e2e restore and maximize");
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops)?;
        let animated = anim_lines();
        let timing = w.restore_and_maximize();
        if timing.restored < RESTORE_SETTLE && w.is_maximized() {
            return Ok(Ok((w, own, timing, animated)));
        }
        let why = format!(
            "restored for {} ms (want under {} ms; both steps {} ms), maximized {}",
            timing.restored.as_millis(),
            RESTORE_SETTLE.as_millis(),
            timing.took.as_millis(),
            w.is_maximized()
        );
        drop(w);
        Ok(Err(why))
    })?;
    holds(OBSERVE, || still_tracked(&s, &w, own))
        .map_err(|e| format!("after the restore and maximize: {e}"))?;
    no_new_animation(&animated).map_err(|e| format!("after the restore and maximize: {e}"))?;
    note(format!(
        "restored for {} ms, both steps {} ms",
        timing.restored.as_millis(),
        timing.took.as_millis()
    ));
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// No `anim:` line since `before` (with `animation = mac` any animation logs one).
fn no_new_animation(before: &[String]) -> Result<(), String> {
    let now = anim_lines();
    let new = &now[before.len().min(now.len())..];
    ensure!(new.is_empty(), "an animation was shown: {new:?}");
    Ok(())
}

/// Windows reports a monitor-sized popup maximized too; fullscreen is out of scope (PRD section 3).
pub fn fullscreen_alone_does_not_enter(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e fullscreen alone",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || w.is_fullscreen() && w.is_maximized()),
        "set-up: the window is not fullscreen and maximized (at {:?}, monitor {:?}, maximized {})",
        w.rect(),
        w.monitor(),
        w.is_maximized()
    );
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    left_alone(&s, &w, 0)?;
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || !w.is_fullscreen() && !w.is_maximized()),
        "set-up: the window did not come back from fullscreen"
    );
    thread::sleep(OPEN_WAIT);
    still_enters(&s, &w)?;
    finish(&s)
}

pub fn own_deleted_forgets(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let home = current();
    let other = new_desktop()?;
    let s = Start::now();
    ensure!(
        s.home == home && s.desktops == [home, other],
        "set-up: desktops {}, home on screen: {}",
        order(&s.desktops),
        s.home == home
    );
    let w = TestWindow::open("e2e own deleted");
    maximize_by_api(&w);
    let own = entered(&w, home, &s.desktops)?;
    winvd::remove_desktop(own, other).map_err(|e| format!("remove the own desktop: {e:?}"))?;
    let on_other = || {
        let now = desktops();
        ensure!(
            now == s.desktops,
            "desktops {}, want {}",
            order(&now),
            order(&s.desktops)
        );
        ensure!(
            current() == other,
            "the user is not on the fallback desktop"
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(other),
            "the window is not on the fallback desktop"
        );
        Ok(())
    };
    wait_for(TIMEOUT, on_other).map_err(|e| format!("set-up, after the removal: {e}"))?;
    restore_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || !w.is_maximized()),
        "the window did not restore"
    );
    let line = forgotten(&w)?;
    let id = log_id(&w);
    holds(OBSERVE, || {
        on_other()?;
        let leaves = logged("leave", &id);
        ensure!(leaves.is_empty(), "wingspan left instead: {leaves:?}");
        Ok(())
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    note(line);
    go_to(home);
    finish(&s)
}

/// Rule 6: Windows cloaks the moved window, so it is forgotten at once; the desktop stays marked.
pub fn moved_off_own_forgets(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e moved off");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    winvd::move_window_to_desktop(s.home, &w.hwnd())
        .map_err(|e| format!("move the window home: {e:?}"))?;
    ensure!(
        wait_until(TIMEOUT, || desktop_of(w.hwnd()) == Some(s.home)),
        "set-up: the window did not move home"
    );
    let line = forgotten(&w).map_err(|e| format!("after the move, before the restore: {e}"))?;
    restore_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || !w.is_maximized()),
        "the window did not restore"
    );
    let with_own = inserted_after(&s.desktops, s.home, own);
    let id = log_id(&w);
    holds(OBSERVE, || {
        let now = desktops();
        ensure!(
            now == with_own,
            "desktops {}, want {}",
            order(&now),
            order(&with_own)
        );
        ensure!(current() == own, "the user was taken off the own desktop");
        ensure!(
            desktop_of(w.hwnd()) == Some(s.home),
            "the window is not on home"
        );
        ensure!(
            marked() == [own],
            "marked desktops {}, want the abandoned own desktop",
            order(&marked())
        );
        let leaves = logged("leave", &id);
        ensure!(leaves.is_empty(), "wingspan left instead: {leaves:?}");
        Ok(())
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    note(line);
    go_to(s.home);
    winvd::remove_desktop(own, s.home)
        .map_err(|e| format!("remove the abandoned own desktop: {e:?}"))?;
    finish(&s)
}

pub fn home_deleted_leave_goes_left(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let first = current();
    let (home, last) = (new_desktop()?, new_desktop()?);
    go_to(home);
    let s = Start::now();
    ensure!(
        s.desktops == [first, home, last],
        "set-up: desktops {}",
        order(&s.desktops)
    );
    let w = TestWindow::open("e2e home deleted");
    ensure!(
        desktop_of(w.hwnd()) == Some(home),
        "set-up: the window did not open on home"
    );
    maximize_by_api(&w);
    let own = entered(&w, home, &s.desktops)?;
    winvd::remove_desktop(home, first).map_err(|e| format!("remove home: {e:?}"))?;
    wait_for(TIMEOUT, || {
        let now = desktops();
        ensure!(
            now == [first, own, last],
            "desktops {}, want {}",
            order(&now),
            order(&[first, own, last])
        );
        ensure!(current() == own, "the own desktop left the screen");
        ensure!(
            desktop_of(w.hwnd()) == Some(own),
            "the window left its own desktop"
        );
        Ok(())
    })
    .map_err(|e| format!("set-up, after removing home: {e}"))?;
    restore_by_api(&w);
    back_home(&w, first, &[first, last], None)
        .map_err(|e| format!("after the restore (want the first desktop): {e}"))?;
    let id = log_id(&w);
    let leaves = logged("leave", &id);
    ensure!(
        leaves.len() == 1 && !leaves[0].contains("failed"),
        "leave lines {leaves:?}, want one without a failure"
    );
    note(&leaves[0]);
    finish(&Start {
        home: first,
        desktops: vec![first, last],
    })
}

/// Opens filled; a double-click then gives it the app's own size, the button its own desktop.
pub fn opens_maximized_fills(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e opens maximized",
        &Helper {
            flags: &["--show-maximized"],
            ..Helper::default()
        },
    );
    filled(&s, &w, w.work_area())?;
    let id = log_id(&w);
    let lines = log_lines();
    let line_of = |verb: &str| {
        lines
            .iter()
            .position(|l| l.split(' ').next() == Some(verb) && l.split(' ').any(|t| t == id))
    };
    ensure!(
        line_of("opened").is_some() && line_of("fill") > line_of("opened"),
        "want `opened maximized`, then `fill` for {id}: {lines:?}"
    );
    let own = framed(FIRST_PLACE, &w);
    w.double_click_title();
    // Its own place exactly, as Windows held it.
    unfilled(&s, &w, own, 0).map_err(|e| format!("after a double-click: {e}"))?;
    note(format!(
        "put back at {:?}, its own frame {own:?}",
        w.frame()
    ));
    let rect = w.rect();
    w.click_maximize_button();
    entered(&w, s.home, &s.desktops).map_err(|e| format!("after the maximize button: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, Some(rect))
        .map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// The frame of window rect `place`, with the borders `w` has now (it must be normal).
fn framed(place: RECT, w: &TestWindow) -> RECT {
    let (rect, frame) = (w.rect(), w.frame());
    RECT {
        left: place.left + frame.left - rect.left,
        top: place.top + frame.top - rect.top,
        right: place.right + frame.right - rect.right,
        bottom: place.bottom + frame.bottom - rect.bottom,
    }
}

/// Maximized when wingspan starts: filled, as if it opened so.
pub fn maximized_at_start_is_filled(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e maximized at start",
        &Helper {
            flags: &["--show-maximized"],
            ..Helper::default()
        },
    );
    ensure!(
        w.is_maximized(),
        "set-up: the window did not open maximized"
    );
    let _app = App::start(&ctx.app);
    filled(&s, &w, w.work_area())?;
    let lines = log_lines();
    let id = log_id(&w);
    let ready = lines.iter().position(|l| l.starts_with("ready:"));
    let fill = lines
        .iter()
        .position(|l| l.starts_with("fill ") && l.split(' ').any(|t| t == id));
    ensure!(
        ready.is_some() && fill > ready,
        "want `ready:`, then `fill` for {id}: {lines:?}"
    );
    finish(&s)
}

/// An excluded app's window maximized at the start, or opening maximized, stays maximized.
pub fn opens_maximized_excluded_stays(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(EXCLUDED_EXE);
    let s = Start::now();
    let open = |title| {
        TestWindow::open_helper(
            title,
            &Helper {
                exe: Some(&exe),
                flags: &["--show-maximized"],
                ..Helper::default()
            },
        )
    };
    let early = open("e2e excluded maximized at start");
    ensure!(
        early.is_maximized(),
        "set-up: the window did not open maximized"
    );
    let _app = App::start_with(&ctx.app, Some("exclude = ëxcluded app.exe\n"));
    let late = open("e2e excluded opens maximized");
    for (name, w) in [("at the start", &early), ("opened later", &late)] {
        let id = log_id(w);
        holds(OBSERVE, || {
            ensure!(w.is_maximized(), "the window is not maximized");
            ensure!(desktop_of(w.hwnd()) == Some(s.home), "the window left home");
            at_start(&s)?;
            let acted: Vec<String> = ["enter", "fill"]
                .iter()
                .flat_map(|verb| logged(verb, &id))
                .collect();
            ensure!(acted.is_empty(), "wingspan acted: {acted:?}");
            Ok(())
        })
        .map_err(|e| format!("{name}: {e}"))?;
    }
    finish(&s)
}

/// The driver finds a new window after wingspan does: maximize this much before the grace ends.
pub const GRACE_MARGIN: Duration = Duration::from_millis(200);

/// A helper not maximized in time is a set-up miss, unless wingspan entered it (an error).
fn not_maximized(w: &TestWindow) -> Result<String, String> {
    let (held, visible, said) = (foreground_text(), w.is_visible(), w.maximized_after());
    let enters = logged("enter", &log_id(w));
    ensure!(
        enters.is_empty(),
        "wingspan entered the window, which is not maximized {:?} after it had the foreground (foreground now: {held}): {enters:?}",
        patient(TIMEOUT)
    );
    let said = said.map_or("not yet".to_owned(), |after| {
        format!("{} ms after it began to show", after.as_millis())
    });
    Ok(format!(
        "the window did not maximize itself {:?} after it had the foreground (foreground now: {held}; the window visible: {visible}; the helper says it maximized: {said})",
        patient(TIMEOUT)
    ))
}

/// The helper times its own maximize; a guest stalling past the grace misses and retries.
pub fn maximize_right_after_open_fills(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, after) = set_up_tries(&s, || {
        let w = TestWindow::open_helper(
            "e2e maximize right after open",
            &Helper {
                flags: &["--maximize-after-ms", "100"],
                no_wait: true,
                takes_foreground: true,
                ..Helper::default()
            },
        );
        if !wait_until(TIMEOUT, || {
            w.is_maximized() && w.maximized_after().is_some()
        }) {
            let why = not_maximized(&w)?;
            drop(w);
            return Ok(Err(why));
        }
        let after = w
            .maximized_after()
            .unwrap_or_else(|| w.appeared().elapsed());
        let why = if after + GRACE_MARGIN >= OPEN_GRACE {
            format!(
                "the window maximized {} ms after it began to show, not well within wingspan's grace of {} ms",
                after.as_millis(),
                OPEN_GRACE.as_millis()
            )
        } else if foreground() != w.hwnd() {
            let held = foreground_text();
            // Within the grace, an enter is wingspan's failure: its switch takes the foreground.
            let id = log_id(&w);
            if wait_until(OBSERVE, || !logged("enter", &id).is_empty()) {
                return Err(format!(
                    "wingspan entered the window that maximized {} ms after it began to show (the foreground then: {held}): {:?}",
                    after.as_millis(),
                    logged("enter", &id)
                ));
            }
            format!("the window is not in the foreground (foreground: {held})")
        } else {
            return Ok(Ok((w, after)));
        };
        drop(w);
        Ok(Err(why))
    })?;
    note(format!(
        "maximized itself {} ms after it began to show",
        after.as_millis()
    ));
    filled(&s, &w, w.work_area())?;
    still_enters(&s, &w)?;
    finish(&s)
}

pub fn maximize_later_enters(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = set_up_tries(&s, || {
        let w = TestWindow::open_helper(
            "e2e maximize later",
            &Helper {
                flags: &["--maximize-after-ms", "2500"],
                no_wait: true,
                takes_foreground: true,
                ..Helper::default()
            },
        );
        if wait_until(TIMEOUT, || w.is_maximized()) {
            return Ok(Ok(w));
        }
        let why = not_maximized(&w)?;
        drop(w);
        Ok(Err(why))
    })?;
    let after = w.appeared().elapsed();
    ensure!(
        after > OPEN_GRACE,
        "set-up: the window maximized {} ms after it appeared, within wingspan's grace",
        after.as_millis()
    );
    note(format!(
        "maximized itself {} ms after it appeared",
        after.as_millis()
    ));
    entered(&w, s.home, &s.desktops)?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// Ms after wingspan started of its first line starting with `start`.
fn logged_ms(start: &str) -> Option<u64> {
    log_text().lines().find_map(|line| {
        let (ms, msg) = line.trim_start().split_once(' ')?;
        msg.starts_with(start).then(|| ms.parse().ok()).flatten()
    })
}

/// Existing windows count as opened long ago, so a maximize right after `ready:` enters at once.
pub fn existing_window_can_be_entered_at_once(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let w = TestWindow::open("e2e existing");
    let _app = App::start(&ctx.app);
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let id = log_id(&w);
    // An animated enter says `anim:` as it starts, before the grow; its `enter` line comes after.
    let enter = [logged_at("anim:", &id), logged_at("enter", &id)]
        .into_iter()
        .flatten()
        .min();
    let ready = logged_ms("ready:");
    let (Some(ready), Some(enter)) = (ready, enter) else {
        return Err(format!(
            "no ready or enter line: ready {ready:?}, enter {enter:?}"
        ));
    };
    // The enter's first line comes after the maximize, so this bounds it.
    ensure!(
        enter.saturating_sub(ready) < OPEN_GRACE.as_millis() as u64,
        "set-up: the enter began {} ms after the ready line, not within wingspan's first {} ms",
        enter.saturating_sub(ready),
        OPEN_GRACE.as_millis()
    );
    note(format!(
        "the enter began {} ms after the ready line",
        enter - ready
    ));
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

pub fn paused_does_not_enter(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("enabled = false\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e paused");
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize"
    );
    left_alone(&s, &w, 0).map_err(|e| format!("paused: {e}"))?;
    let line = app.write_settings("enabled = true\n")?;
    still_enters(&s, &w).map_err(|e| format!("unpaused: {e}"))?;
    let want = "settings: enabled=false animation=off exclude=0";
    ensure!(
        log_lines().iter().any(|l| l == want),
        "no {want:?} line at the start: {:?}",
        log_lines()
    );
    note(line);
    finish(&s)
}

pub fn paused_still_leaves(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e pause while tracked");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    app.write_settings("enabled = false\n")?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("restored while paused: {e}"))?;
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize again"
    );
    left_alone(&s, &w, 1).map_err(|e| format!("maximized again while paused: {e}"))?;
    finish(&s)
}

/// Listed in another letter case, among other names with spaces around the commas.
pub fn excluded_app_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(EXCLUDED_EXE);
    let _app = App::start_with(
        &ctx.app,
        Some("exclude = notepad.exe ,  ëxcluded app.exe , game.exe\n"),
    );
    let s = Start::now();
    let x = TestWindow::open_helper(
        "e2e excluded",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: the excluded window did not maximize"
    );
    ensure!(
        foreground() == x.hwnd(),
        "set-up: the excluded window is not in the foreground"
    );
    left_alone(&s, &x, 0)?;
    restore_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || !x.is_maximized()),
        "the excluded window did not restore"
    );
    let w = TestWindow::open("e2e not excluded");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("a window not excluded: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None)
        .map_err(|e| format!("a window not excluded, restored: {e}"))?;
    finish(&s)
}

pub fn exclusion_applies_without_restart(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(EXCLUDED_EXE);
    let app = App::start(&ctx.app);
    let s = Start::now();
    let x = TestWindow::open_helper(
        "e2e exclusion",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    maximize_by_api(&x);
    entered(&x, s.home, &s.desktops).map_err(|e| format!("not excluded yet: {e}"))?;
    restore_by_api(&x);
    back_home(&x, s.home, &s.desktops, None).map_err(|e| format!("not excluded yet: {e}"))?;

    let line = app.write_settings("exclude = ëXCLUDED APP.EXE\n")?;
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: the window did not maximize"
    );
    left_alone(&s, &x, 1).map_err(|e| format!("once excluded: {e}"))?;
    restore_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || !x.is_maximized()),
        "the window did not restore"
    );

    app.write_settings("exclude =\n")?;
    still_enters(&s, &x).map_err(|e| format!("no longer excluded: {e}"))?;
    note(line);
    finish(&s)
}

/// The Settings app's frame, if one is shown.
fn settings_frame() -> Option<HWND> {
    // SAFETY: plain query with static strings.
    let frame = unsafe { FindWindowW(w!("ApplicationFrameWindow"), w!("Settings")) }.ok()?;
    // SAFETY: plain query.
    unsafe { IsWindowVisible(frame) }.as_bool().then_some(frame)
}

/// Closes the Settings app when dropped, whatever the scenario's outcome.
struct SettingsClosed;

impl Drop for SettingsClosed {
    fn drop(&mut self) {
        if let Some(frame) = settings_frame() {
            // SAFETY: posting to a window that exists; no pointers.
            let _ = unsafe { PostMessageW(frame, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            // SAFETY: plain query.
            wait_until(TIMEOUT, || !unsafe { IsWindow(frame) }.as_bool());
        }
    }
}

unsafe extern "system" fn collect_pid(child: HWND, pids: LPARAM) -> BOOL {
    // SAFETY: `hosted_exe` passes its `Vec<u32>`, alive during the call.
    unsafe { &mut *(pids.0 as *mut Vec<u32>) }.push(window_pid(child));
    TRUE
}

/// The exe of the app a Store frame hosts: its child window from another process.
fn hosted_exe(frame: HWND) -> Option<String> {
    let mut pids: Vec<u32> = Vec::new();
    // SAFETY: `pids` outlives the call, which runs `collect_pid` on this thread only.
    let _ = unsafe { EnumChildWindows(frame, Some(collect_pid), LPARAM(&raw mut pids as isize)) };
    let owner = window_pid(frame);
    let app = pids.into_iter().find(|&pid| pid != 0 && pid != owner)?;
    Some(exe_path(app)).filter(|path| !path.is_empty())
}

/// Starts the Settings app: its frame.
fn open_settings() -> Result<HWND, String> {
    Command::new("cmd")
        .args(["/d", "/c", "start", "", "ms-settings:"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("set-up: start Settings: {e}"))?;
    wait_for(TIMEOUT * 3, || {
        settings_frame().ok_or_else(|| "set-up: no Settings window".to_owned())
    })
}

/// The exe of the app the Settings frame hosts, once the app is in it (seconds under emulation).
fn settings_app(frame: HWND) -> Result<String, String> {
    wait_for(TIMEOUT * 3, || {
        hosted_exe(frame).ok_or_else(|| "set-up: the Settings frame hosts no app".to_owned())
    })
}

/// Named after the app, not `ApplicationFrameHost.exe`; excluded by the app's exe, not the host's.
pub fn store_app_is_itself(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    // One left open earlier goes first; this one goes at the end.
    drop(SettingsClosed);
    let _closed = SettingsClosed;
    let frame = open_settings()?;
    let hosted = settings_app(frame)?;
    let description = wingspan::desktops::version_string(&hosted, "FileDescription");
    let name = app_label(description.as_deref(), Some(&hosted));
    let exe = wingspan::settings::file_name(&hosted).to_owned();
    ensure!(
        exe != "ApplicationFrameHost.exe",
        "set-up: the hosted app is {hosted}"
    );
    let x = TestWindow::adopt(frame, "Settings", &name);
    if x.is_maximized() {
        restore_by_api(&x);
    }
    // Past the opening grace, so a maximize counts as by hand.
    thread::sleep(OPEN_GRACE + OPEN_WAIT);
    ensure!(
        foreground() == frame,
        "set-up: Settings is not in the foreground (foreground: {})",
        foreground_text()
    );
    maximize_by_api(&x);
    entered(&x, s.home, &s.desktops).map_err(|e| format!("{STORE_FRAME_CLASS}: {e}"))?;
    let enter = logged("enter", &log_id(&x)).pop().unwrap_or_default();
    restore_by_api(&x);
    back_home(&x, s.home, &s.desktops, None).map_err(|e| format!("restored: {e}"))?;

    app.write_settings(&format!(
        "exclude = ApplicationFrameHost.exe, {}\n",
        exe.to_uppercase()
    ))?;
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: Settings did not maximize"
    );
    left_alone(&s, &x, 1).map_err(|e| format!("{exe} excluded: {e}"))?;
    restore_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || !x.is_maximized()),
        "Settings did not restore"
    );

    app.write_settings("exclude = ApplicationFrameHost.exe\n")?;
    thread::sleep(OPEN_WAIT);
    maximize_by_api(&x);
    entered(&x, s.home, &s.desktops).map_err(|e| format!("only the host excluded: {e}"))?;
    restore_by_api(&x);
    back_home(&x, s.home, &s.desktops, None).map_err(|e| format!("restored again: {e}"))?;
    note(format!("{exe} ({hosted}): {enter}"));
    app.quit();
    finish(&s)
}

/// A Store app's frame can show maximized before it names its app: excluded, it is not filled.
pub fn store_app_opens_maximized_excluded_stays(ctx: &Ctx) -> Result<(), String> {
    drop(SettingsClosed);
    let frame = open_settings()?;
    let exe = wingspan::settings::file_name(&settings_app(frame)?).to_owned();
    let x = TestWindow::adopt(frame, "Settings", "Settings");
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: Settings did not maximize"
    );
    // Closed maximized, it opens maximized.
    drop(SettingsClosed);
    let s = Start::now();
    let _app = App::start_with(&ctx.app, Some(&format!("exclude = {exe}\n")));
    let _closed = SettingsClosed;
    let x = TestWindow::adopt(open_settings()?, "Settings", "Settings");
    let id = log_id(&x);
    let filled = || logged("fill", &id);
    wait_until(TIMEOUT, || x.is_maximized() || !filled().is_empty());
    ensure!(
        filled().is_empty(),
        "wingspan filled Settings: {:?}",
        filled()
    );
    ensure!(x.is_maximized(), "set-up: Settings did not open maximized");
    holds(OBSERVE, || {
        ensure!(x.is_maximized(), "Settings is not maximized");
        ensure!(desktop_of(x.hwnd()) == Some(s.home), "Settings left home");
        at_start(&s)?;
        let acted: Vec<String> = ["enter", "fill"]
            .iter()
            .flat_map(|verb| logged(verb, &id))
            .collect();
        ensure!(acted.is_empty(), "wingspan acted: {acted:?}");
        Ok(())
    })?;
    let seen = logged("opened", &id);
    restore_by_api(&x);
    note(format!(
        "{exe}: {}",
        seen.first()
            .map_or("maximized at first sight", String::as_str)
    ));
    finish(&s)
}

/// How long the excluded window stays maximized each round.
const ROUND: Duration = Duration::from_millis(300);

/// Rounds of `x` maximized in front, left alone [`ROUND`], restored, until `until`; the count.
fn left_alone_until(s: &Start, x: &TestWindow, until: Instant) -> Result<usize, String> {
    let mut rounds = 0;
    while Instant::now() + ROUND < until {
        maximize_by_api(x);
        ensure!(
            wait_until(TIMEOUT, || x.is_maximized()),
            "set-up: the window did not maximize"
        );
        ensure!(
            foreground() == x.hwnd(),
            "set-up: the window is not in the foreground (foreground: {})",
            foreground_text()
        );
        left_alone_for(ROUND, s, x, 0)?;
        restore_by_api(x);
        ensure!(
            wait_until(TIMEOUT, || !x.is_maximized()),
            "the window did not restore"
        );
        rounds += 1;
    }
    thread::sleep(until.saturating_duration_since(Instant::now()));
    Ok(rounds)
}

/// An editor's stepwise save (empty, half, whole): read only once it stops changing, once.
pub fn settings_torn_write_is_survived(ctx: &Ctx) -> Result<(), String> {
    const WHOLE: &str = "enabled = true\nexclude = ëxcluded app.exe\n";
    const HALF: &str = "enabled = true\nexcl";
    const STEP: Duration = Duration::from_secs(1);
    let exe = renamed_driver(EXCLUDED_EXE);
    let app = App::start_with(&ctx.app, Some("exclude = ëxcluded app.exe\n"));
    let s = Start::now();
    let x = TestWindow::open_helper(
        "e2e torn write",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    let file = app.settings_file();
    let write = |text: &str| {
        fs::write(file, text).unwrap_or_else(|e| panic!("write {}: {e}", file.display()))
    };
    let looks = |lines: &[String]| -> Vec<String> {
        lines
            .iter()
            .filter(|l| l.starts_with("settings reload"))
            .cloned()
            .collect()
    };
    let lines_before = log_lines().len();

    let started = Instant::now();
    write("");
    let mut rounds = left_alone_until(&s, &x, started + STEP)
        .map_err(|e| format!("while the file is empty: {e}"))?;
    write(HALF);
    rounds += left_alone_until(&s, &x, started + 2 * STEP)
        .map_err(|e| format!("while the file is half written: {e}"))?;
    write(WHOLE);
    let last_write = Instant::now();
    let lines = log_lines();
    let written = lines.len();
    let early = looks(&lines[lines_before..]);
    ensure!(
        early.is_empty(),
        "wingspan looked at the file before it stopped changing: {early:?}"
    );

    // Until the reload, and one more look after it.
    let mut seen_at = None;
    while seen_at.is_none_or(|at: Instant| at.elapsed() < RELOAD_EVERY + Duration::from_millis(500))
    {
        ensure!(
            seen_at.is_some() || last_write.elapsed() < RELOAD_TIMEOUT,
            "no `settings reloaded` line {RELOAD_TIMEOUT:?} after the last write"
        );
        rounds += left_alone_until(&s, &x, Instant::now() + 2 * ROUND)
            .map_err(|e| format!("after the last write: {e}"))?;
        if seen_at.is_none() && !looks(&log_lines()[written..]).is_empty() {
            seen_at = Some(Instant::now());
        }
    }
    let lines = log_lines();
    let late = looks(&lines[written..]);
    ensure!(
        late.len() == 1 && late[0].starts_with("settings reloaded"),
        "want exactly one reload after the last write: {late:?}"
    );
    let since: Vec<&String> = lines[lines_before..]
        .iter()
        .filter(|l| l.starts_with("settings: "))
        .collect();
    ensure!(
        since == ["settings: enabled=true animation=off exclude=1"],
        "settings taken since the first write: {since:?}"
    );
    note(format!(
        "{}, seen {} ms after the last write; the excluded window maximized {rounds} times",
        late[0],
        seen_at.map_or(0, |at| at.duration_since(last_write).as_millis())
    ));
    finish(&s)
}

/// The lines wingspan logged about switching to `to`, oldest first.
fn switches_to(to: GUID) -> Vec<String> {
    let start = format!("switch to={to:?} ");
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with(&start))
        .collect()
}

/// Home is the only desktop, so the own desktop is right next to it, where the slide reaches.
pub fn slide_setting_selects_slide(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(&instant_settings()));
    let s = Start::now();
    ensure!(
        s.desktops == [s.home],
        "set-up: {} desktops, want only home",
        s.desktops.len()
    );
    let w = TestWindow::open("e2e animation setting");
    let mut notes = Vec::new();
    for (settings, path) in [
        (None, "instant"),
        (Some("animation = slide\n"), "slide"),
        (Some("animation = mac\n"), "instant"),
    ] {
        let what = settings.map_or("animation = off", str::trim);
        if let Some(text) = settings {
            app.write_settings(text)?;
        }
        if foreground() != w.hwnd() {
            w.activate();
        }
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops).map_err(|e| format!("{what}: {e}"))?;
        let there = switched_by(own, path).map_err(|e| format!("{what}, entering: {e}"))?;
        if path == "slide" {
            thread::sleep(SLIDE_PLAYS);
        }
        let home_switches = switches_to(s.home).len();
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("{what}: {e}"))?;
        let back = wait_for(TIMEOUT, || {
            switches_to(s.home)
                .get(home_switches)
                .cloned()
                .ok_or_else(|| "no switch line for the leave".to_owned())
        })
        .map_err(|e| format!("{what}, leaving: {e}"))?;
        ensure!(
            field(&back, "path") == Some(path),
            "{what}, leaving: switched another way: {back:?}, want path={path}"
        );
        if path == "instant" {
            for line in [&there, &back] {
                ensure!(
                    field(line, "slide").is_none(),
                    "{what}: the slide was tried: {line:?}"
                );
            }
        }
        notes.push(format!("{what}: {} in, {} back", took(&there), took(&back)));
    }
    note(notes.join("; "));
    finish(&s)
}
