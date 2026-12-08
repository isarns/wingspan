//! The scenarios for the switches M1 compares: Windows' own slide
//! (`WINGSPAN_SWITCH=slide`) and leaving with one call
//! (`WINGSPAN_LEAVE=remove`), plus what both leave modes must do alike.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::core::GUID;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::windows::*;

const SLIDE: (&str, &str) = ("WINGSPAN_SWITCH", "slide");
const REMOVE: (&str, &str) = ("WINGSPAN_LEAVE", "remove");

/// The last `switch` line wingspan logged for a switch to `to`.
fn switch_line(to: GUID) -> Option<String> {
    let start = format!("switch to={to:?} ");
    log_lines()
        .into_iter()
        .rev()
        .find(|l| l.starts_with(&start))
}

/// The value of `name=` in a log line.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    line.split(' ')
        .find_map(|t| t.strip_prefix(prefix.as_str()))
}

/// Waits for wingspan's line about its switch to `to`, and checks it went
/// by `path` (`slide`, `instant` or `remove`). Returns the line.
fn switched_by(to: GUID, path: &str) -> Result<String, String> {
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
fn took(line: &str) -> String {
    field(line, "ms").map_or_else(|| "?".to_owned(), |ms| format!("{ms} ms"))
}

/// How long the slide scenarios look at the window before restoring it:
/// Windows reports the new desktop as current when its slide starts, and
/// in the test VM the slide then plays for about 1.5 s (measured). A
/// restore during it is `slide_leave_during_slide_stays_home`.
const SLIDE_PLAYS: Duration = Duration::from_millis(2500);

/// With the slide on, entering and leaving both slide (the own desktop is
/// right of home), arrive, and end as with the instant switch.
pub fn slide_enter_arrives(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, &[SLIDE]);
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
    let _app = App::start_with(&ctx.app, &[SLIDE]);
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
    let _app = App::start_with(&ctx.app, &[SLIDE]);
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

/// With the slide on, the window is restored while Windows still plays the
/// slide to its own desktop, and there is a desktop left of home: the user
/// ends on home and stays there. (A slide that comes too late must not
/// carry them on to the desktop left of home.)
pub fn slide_leave_during_slide_stays_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, &[SLIDE]);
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
    note(switch_line(home).unwrap_or_default());
    finish(&s)
}

/// With the slide on, a window whose home is not next to its own desktop
/// (another window's own desktop came in between) goes home instantly.
pub fn slide_falls_back_when_not_adjacent(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, &[SLIDE]);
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
    // [home, B's, A's]: A's own desktop is two away from home.
    go_to(own_a);
    restore_by_api(&a);
    let only_b = inserted_after(&s.desktops, home, own_b);
    back_home(&a, home, &only_b, None).map_err(|e| format!("A: {e}"))?;
    let line = switched_by(home, "instant")?;
    ensure!(
        field(&line, "slide") == Some("not_adjacent"),
        "the instant switch does not say why: {line:?}"
    );
    note(line);
    b.show(SW_SHOWNOACTIVATE);
    sent_home_quietly(&b, home, &s.desktops, home, a.hwnd()).map_err(|e| format!("B: {e}"))?;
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
/// other window it moves home (measured, in both leave modes), and
/// wingspan does not ask for the focus again after its moment has passed.
/// With `path`, the switch home must have gone that way.
fn restore_with_a_guest(ctx: &Ctx, env: &[(&str, &str)], path: Option<&str>) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, env);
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
    let line = match path {
        Some(path) => switched_by(s.home, path)?,
        None => switch_line(s.home).unwrap_or_default(),
    };
    let left = logged("leave", &log_id(&a)).pop().unwrap_or_default();
    note(format!(
        "home in {} ms, focus on {focused}; {line}; {left}",
        took.as_millis()
    ));
    finish(&s)
}

/// See [`restore_with_a_guest`]; with whatever switches `--env` sets.
pub fn other_window_on_own_desktop_goes_home(ctx: &Ctx) -> Result<(), String> {
    restore_with_a_guest(ctx, &[], None)
}

/// With the one-call leave: removing the own desktop takes the window
/// (and another window the user put there) home, and the user along.
pub fn leave_by_remove_returns_home(ctx: &Ctx) -> Result<(), String> {
    restore_with_a_guest(ctx, &[REMOVE], Some("remove"))
}

/// With the one-call leave, the user put another desktop between home and
/// the own desktop: the window still lands on home, not on the desktop
/// next to its own, and the user is taken there.
pub fn leave_by_remove_non_adjacent_home(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, &[REMOVE]);
    let s = Start::now();
    let w = TestWindow::open("e2e reordered");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    let between = winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))?;
    let at = winvd::get_desktop(s.home)
        .get_index()
        .map_err(|e| format!("index of home: {e:?}"))?
        + 1;
    winvd::move_desktop(between, at).map_err(|e| format!("reorder: {e:?}"))?;
    let reordered = inserted_after(&inserted_after(&s.desktops, s.home, own), s.home, between);
    ensure!(
        desktops() == reordered,
        "set-up: desktops {}, want {}",
        order(&desktops()),
        order(&reordered)
    );
    ensure!(current() == own, "set-up: the own desktop is not on screen");

    restore_by_api(&w);
    let left = inserted_after(&s.desktops, s.home, between);
    back_home(&w, s.home, &left, None)?;
    note(switched_by(s.home, "remove")?);
    winvd::remove_desktop(between, s.home).map_err(|e| format!("remove: {e:?}"))?;
    finish(&s)
}

/// Whether a key is down now.
fn key_is_down(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
    state < 0
}
