//! The scenarios for rules 4 to 6, for a window that opens maximized, and
//! for the settings file: pause, exclusions, the animation, reloads.

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::GUID;
use wingspan::decide::OPEN_GRACE;
use wingspan::settings::RELOAD_EVERY;
use wingspan::watch::RESTORE_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_anim::anim_lines;
use crate::scenarios_core::*;
use crate::scenarios_switches::*;
use crate::windows::*;

/// The file name the exclusion scenarios give a copy of the driver.
const EXCLUDED_EXE: &str = "Excluded App.EXE";

/// Checks, for [`OBSERVE`], that wingspan leaves `w` alone: the desktops
/// as at the start, `w` on home, and no enter line for `w` beyond the
/// `enters_before` it had before the maximize.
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

/// `w` (on home) restored if it is maximized, then maximized in the
/// foreground: it gets its own desktop, and restored it goes home. Shows
/// that wingspan does look after `w`, so a "left alone" before it was not
/// for some other reason.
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

/// `w` is still tracked on `own`: the desktops are those at the start
/// plus `own` right of home, `w` and the user are on `own`, and wingspan
/// has not let go of `w`.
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

// ------------------------------------------------------------- rules 4-6

/// Rule 4: a tracked window is minimized: wingspan does nothing while it
/// stays minimized; back from minimized, it is still on its own desktop
/// with the user there; restored, it goes home as usual.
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

/// Rule 5: a tracked window goes fullscreen as a browser does (F11:
/// restored, no caption, exactly the monitor, so no longer maximized) and
/// back (maximized again): it never leaves its own desktop, and no
/// animation shows (no `anim:` line after the enter's); restored
/// afterwards, it goes home.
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

/// A tracked window is restored by its program and maximized again about
/// 30 ms later (two `ShowWindow` calls on its own thread, see
/// [`TestWindow::restore_and_maximize`]), within [`RESTORE_SETTLE`]:
/// wingspan does not act on that restore. No leave line, the desktops
/// unchanged and the window on its own desktop for [`OBSERVE`], and no
/// animation shows (no `anim:` line after the enter's); restored for good
/// afterwards, it goes home.
///
/// The set-up needs the window restored for less than [`RESTORE_SETTLE`],
/// which a stalling guest can stretch: then it is tried again with a new
/// window (see [`set_up_tries`]).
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

/// No `anim:` line was logged since `before` were (with `animation = mac`
/// any animation logs one).
fn no_new_animation(before: &[String]) -> Result<(), String> {
    let now = anim_lines();
    let new = &now[before.len().min(now.len())..];
    ensure!(new.is_empty(), "an animation was shown: {new:?}");
    Ok(())
}

/// A window that is not tracked goes fullscreen, and Windows reports it
/// maximized as well (a popup maximized over the whole monitor): it is left
/// alone, as fullscreen is out of scope (PRD section 3). Back to normal
/// and then maximized by hand, it enters as usual.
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

/// Rule 6: the user deletes the own desktop while looking at it, with
/// another desktop as the fallback (Windows takes the user and the window
/// there): wingspan forgets the window. Its restore then moves nothing:
/// no desktop switch, no desktop removed, and the log says `forget`.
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

/// Rule 6: the window is moved off its own desktop by hand (the driver
/// moves it home through the desktop API while the user looks at the own
/// desktop): wingspan notices at once (Windows cloaks the window) and
/// forgets it, before anything else happens to it. Its restore then moves
/// nothing: the user stays on the abandoned own desktop, which keeps its
/// marker (rule 7 removes such a desktop at the next start; here the
/// driver removes it).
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

/// Rule 6: home is deleted while its window is on its own desktop (three
/// desktops, home in the middle; the driver removes home, with the first
/// desktop as the fallback). On restore the window goes to the desktop
/// left of its own desktop (the first), the user with it, and the own
/// desktop is removed.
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

// ------------------------------------------------------ opened maximized

/// A window that opens already maximized (the app remembered its state)
/// is left alone; restored and then maximized by hand, it enters as usual.
pub fn opens_maximized_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e opens maximized",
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
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground"
    );
    left_alone(&s, &w, 0)?;
    still_enters(&s, &w)?;
    finish(&s)
}

/// How long before the end of wingspan's grace a window that is to
/// maximize within it must have done so, as the driver sees it: the driver
/// finds a new window a little after wingspan does.
pub const GRACE_MARGIN: Duration = Duration::from_millis(200);

/// A `--maximize-after-ms` helper's window had the foreground but was not
/// maximized [`TIMEOUT`] later. Seen twice in M3's runs (once in each
/// scenario that uses such a helper), never in 10 rounds of either. The
/// helper's code gives no cause: it maximizes 100 ms, or 2.5 s, after it
/// first has the foreground. A guest that stalls for seconds would do it
/// (the driver's wait wakes up past its end and looks once more, before
/// the helper has run its overdue step). So it is a set-up miss, worth a
/// new window: returns why, with what the helper said.
/// Unless wingspan logged an enter for the window: it enters only a
/// maximized window, so the window was maximized and is no longer, which
/// is never retried away (an error).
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

/// A window shows itself and maximizes itself a moment later while it is
/// the foreground window (an app the user just started, putting back the
/// state it remembered: it takes the foreground as it shows and maximizes
/// 100 ms after it has it). That is within wingspan's grace after it first
/// saw the window, so it is left alone. Maximized by hand later, it enters
/// as usual.
///
/// How long after it began to show the window maximized is what the
/// helper itself measured (see [`TestWindow::maximized_after`]); a guest
/// that stalls past the grace misses the set-up, which is then tried again
/// with a new window (see [`set_up_tries`]), and so does a helper that does
/// not maximize itself in time (see [`not_maximized`]). A window that
/// maximized within the grace but is not in the foreground is tried again
/// only if wingspan did not enter it.
pub fn maximize_right_after_open_is_left_alone(ctx: &Ctx) -> Result<(), String> {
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
            // Within the grace, an enter is wingspan's failure, not the
            // guest's: its switch would have taken the foreground. Its
            // line comes just after the switch, so it is waited for.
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
    left_alone(&s, &w, 0)?;
    still_enters(&s, &w)?;
    finish(&s)
}

/// The same window maximizing itself 2.5 s after it first has the
/// foreground, well after wingspan's grace: that counts as a maximize by
/// hand, and it enters. A helper that does not maximize itself in time is
/// a set-up miss, tried again with a new window (see [`not_maximized`]).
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

/// When (ms after wingspan started, as its log says) it logged the first
/// line starting with `start`.
fn logged_ms(start: &str) -> Option<u64> {
    log_text().lines().find_map(|line| {
        let (ms, msg) = line.trim_start().split_once(' ')?;
        msg.starts_with(start).then(|| ms.parse().ok()).flatten()
    })
}

/// A window that is open before wingspan starts is maximized by hand right
/// after wingspan is ready, well within a second of wingspan first seeing
/// it: it was not opening then, so it gets its own desktop at once.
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
    let (ready, enter) = (logged_ms("ready:"), logged_at("enter", &id));
    let (Some(ready), Some(enter)) = (ready, enter) else {
        return Err(format!(
            "no ready or enter line: ready {ready:?}, enter {enter:?}"
        ));
    };
    // The enter line comes after the maximize, so this bounds it.
    ensure!(
        enter.saturating_sub(ready) < OPEN_GRACE.as_millis() as u64,
        "set-up: entered {} ms after the ready line, not within wingspan's first {} ms",
        enter.saturating_sub(ready),
        OPEN_GRACE.as_millis()
    );
    note(format!("entered {} ms after the ready line", enter - ready));
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

// -------------------------------------------------------------- settings

/// Paused (`enabled = false`): a maximize by hand is left alone. Unpaused
/// by editing the file while wingspan runs, the next maximize enters.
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

/// Pausing does not let go of a window already tracked: paused while a
/// window is on its own desktop, the window still goes home on restore
/// (rule 2), and a maximize after that is left alone.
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

/// A program on the exclusion list, named there in another letter case
/// and among other names with spaces around the commas, is left alone when
/// its window is maximized by hand, while another program's window still
/// enters.
pub fn excluded_app_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(EXCLUDED_EXE);
    let _app = App::start_with(
        &ctx.app,
        Some("exclude = notepad.exe ,  excluded app.exe , game.exe\n"),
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

/// The exclusion list is edited while wingspan runs: a program's window
/// enters; once the file lists the program, its next maximize is left
/// alone; once the file no longer lists it, the maximize after that enters
/// again. No restart.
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

    let line = app.write_settings("exclude = EXCLUDED APP.EXE\n")?;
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

/// How long the excluded window stays maximized in each round of
/// [`settings_torn_write_is_survived`].
const ROUND: Duration = Duration::from_millis(300);

/// Until `until`, rounds of: `x` maximized in the foreground, left alone
/// for [`ROUND`], restored. Then waits for `until`. Returns the rounds.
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

/// An editor saves the settings file in steps, and wingspan looks at it in
/// between: the driver empties the file, a second later writes half of the
/// new content (`enabled = true` and the start of the `exclude` line, which
/// on its own lists no program), and a second after that all of it.
/// wingspan reads the file only once it has stopped changing: the log has
/// no look at it (no reload, no skipped one) before the last write and
/// exactly one reload after it, which takes the whole content. A program
/// excluded before and after, maximized and restored by hand over and over
/// all along, is left alone the whole time.
pub fn settings_torn_write_is_survived(ctx: &Ctx) -> Result<(), String> {
    const WHOLE: &str = "enabled = true\nexclude = excluded app.exe\n";
    const HALF: &str = "enabled = true\nexcl";
    const STEP: Duration = Duration::from_secs(1);
    let exe = renamed_driver(EXCLUDED_EXE);
    let app = App::start_with(&ctx.app, Some("exclude = excluded app.exe\n"));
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

/// The `animation` setting chooses how wingspan switches, and a change
/// applies without a restart: with the driver's settings (`off` unless
/// `--animation` says otherwise) the enter and the leave switch instantly
/// without trying the slide; with `animation = slide` both slide; with
/// `animation = mac` both are instant again (under the Mac-style
/// animation's overlay). Home is the only desktop, so the own desktop is made
/// right next to it, where the slide reaches it.
pub fn slide_setting_selects_slide(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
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
        let what = settings.map_or("the driver's settings", str::trim);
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
