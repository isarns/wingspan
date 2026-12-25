//! Scenarios for rules 4 to 6, windows that open maximized, and the settings file.

use std::fs;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_LWIN, VK_RIGHT, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowW, IsWindow, IsWindowVisible, PostMessageW, WM_CLOSE,
};
use windows::core::{GUID, w};
use wingspan::decide::{LATE_FOR, OPEN_GRACE, OWN_SETTLE, STORE_FRAME_CLASS, app_label};
use wingspan::look::CMD_SHOW_ALL;
use wingspan::settings::RELOAD_EVERY;
use wingspan::watch::RESTORE_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::{anim_lines, settled_anim_lines};
use crate::scenarios_core::*;
use crate::scenarios_gates::centre;
use crate::scenarios_life::{keeper_done, keeper_started};
use crate::scenarios_spaces::{in_front, shows};
use crate::scenarios_tray::command;
use crate::windows::*;

/// The file name the exclusion scenarios give a copy of the driver; listed with a lower-case ë.
const EXCLUDED_EXE: &str = "Ëxcluded App.EXE";

/// For [`OBSERVE`]: as at the start, `w` shown, no enter beyond `enters_before`.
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
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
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
    let _ = s;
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
    let old = w.frame();
    maximize_by_api(w);
    full_screen(w).map_err(|e| format!("maximized by hand later: {e}"))?;
    leave_by_api(w);
    left_full_screen(w, old)
        .map(|_| ())
        .map_err(|e| format!("left later: {e}"))
}

/// `w` still on its full-screen space, shown, `home` still hidden, never let go.
fn still_tracked(w: &TestWindow, home: &TestWindow) -> Result<(), String> {
    one_desktop()?;
    ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
    ensure!(
        hidden_by_shell(home.hwnd()),
        "the home window is shown, so the full-screen space is not"
    );
    let leaves = leave_lines(&log_id(w));
    ensure!(
        leaves.is_empty(),
        "wingspan let go of the window: {leaves:?}"
    );
    Ok(())
}

/// Creates a desktop (at the end of the row).
pub fn new_desktop() -> Result<GUID, String> {
    winvd::create_desktop()
        .and_then(|d| d.get_id())
        .map_err(|e| format!("create a desktop: {e:?}"))
}

/// Minimized, home is shown and its space kept; it comes back to its space restored, or by the keys.
pub fn minimize_keeps_tracking(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let screen = primary_screen();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open("e2e minimize");
    let old = w.frame();
    maximize_by_api(&w);
    let own = full_screen(&w)?;
    let minimized = |how: &str| {
        w.minimize();
        ensure!(
            wait_until(TIMEOUT, || w.is_minimized()),
            "set-up: the window did not minimize ({how})"
        );
        let home_shown = || {
            ensure!(w.is_minimized(), "the window is no longer minimized");
            ensure!(!is_cloaked(h.hwnd()), "the home window is hidden");
            let strip = strip_of(&screen.device);
            ensure!(
                strip
                    .as_ref()
                    .is_some_and(|x| x.shown != own && x.spaces.contains(&(own, true))),
                "want home shown and the full-screen space {own} kept: {strip:?}"
            );
            let leaves = leave_lines(&log_id(&w));
            ensure!(
                leaves.is_empty(),
                "wingspan let go of the window: {leaves:?}"
            );
            Ok(())
        };
        wait_for(TIMEOUT, home_shown)
            .and_then(|()| holds(OBSERVE, home_shown))
            .map_err(|e| format!("while minimized ({how}): {e}"))
    };
    minimized("then by the keys")?;
    move_to(POINT {
        x: (screen.rect.left + screen.rect.right) / 2,
        y: (screen.rect.top + screen.rect.bottom) / 2,
    });
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        ensure!(!w.is_minimized(), "the window is still minimized");
        still_tracked(&w, &h)
    })
    .map_err(|e| format!("its space shown by the keys: {e}"))?;
    minimized("then restored")?;
    w.restore();
    ensure!(
        wait_until(TIMEOUT, || !w.is_minimized()),
        "set-up: the window did not come back from minimized"
    );
    wait_for(TIMEOUT, || still_tracked(&w, &h))
        .and_then(|()| holds(OBSERVE, || still_tracked(&w, &h)))
        .map_err(|e| format!("back from minimized: {e}"))?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    full_screen(&w).map_err(|e| format!("back from minimized: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

pub fn fullscreen_keeps_tracking(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e fullscreen",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    let animated = settled_anim_lines()?;
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || w.is_fullscreen()),
        "set-up: the window is not fullscreen (at {:?}, monitor {:?}, maximized {})",
        w.rect(),
        w.monitor(),
        w.is_maximized()
    );
    holds(OBSERVE, || still_tracked(&w, &h)).map_err(|e| format!("while fullscreen: {e}"))?;
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || !w.is_fullscreen() && !w.is_maximized()),
        "set-up: the window did not come back from fullscreen"
    );
    holds(OBSERVE, || still_tracked(&w, &h)).map_err(|e| format!("back from fullscreen: {e}"))?;
    no_new_animation(&animated).map_err(|e| format!("to fullscreen and back: {e}"))?;
    full_screen(&w).map_err(|e| format!("back from fullscreen: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// Smaller for 30 ms, then covering again: under [`RESTORE_SETTLE`], so still full screen.
pub fn transient_resize_keeps_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let (w, old, timing, animated) = set_up_tries(&s, || {
        let w = TestWindow::open("e2e transient resize");
        let old = w.frame();
        maximize_by_api(&w);
        full_screen(&w)?;
        let animated = settled_anim_lines()?;
        let timing = w.shrink_and_cover();
        if timing.restored < RESTORE_SETTLE {
            return Ok(Ok((w, old, timing, animated)));
        }
        let why = format!(
            "small for {} ms (want under {} ms; both steps {} ms)",
            timing.restored.as_millis(),
            RESTORE_SETTLE.as_millis(),
            timing.took.as_millis()
        );
        drop(w);
        Ok(Err(why))
    })?;
    let as_before = || {
        still_tracked(&w, &h)?;
        ensure!(!w.is_maximized(), "the window is maximized");
        let (frame, client) = (w.frame(), w.client_on_screen());
        ensure!(
            covers(frame, w.monitor()),
            "the window's frame {frame:?} no longer covers its screen"
        );
        ensure!(
            client == w.monitor(),
            "its title bar is on screen: client {client:?}"
        );
        Ok(())
    };
    // Windows cuts the height the app asks for to about its screens' (max track), so wingspan has a last step to make.
    wait_for(TIMEOUT, as_before)
        .and_then(|()| holds(OBSERVE, as_before))
        .map_err(|e| format!("after the shrink and cover: {e}"))?;
    no_new_animation(&animated).map_err(|e| format!("after the shrink and cover: {e}"))?;
    note(format!(
        "small for {} ms, both steps {} ms",
        timing.restored.as_millis(),
        timing.took.as_millis()
    ));
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// No `anim:` line since `before` (with `animation = mac` any animation logs one).
fn no_new_animation(before: &[String]) -> Result<(), String> {
    let now = anim_lines();
    let new = &now[before.len().min(now.len())..];
    ensure!(new.is_empty(), "an animation was shown: {new:?}");
    Ok(())
}

/// Covering exactly its screen as its app made it, on a space of its own that is shown, `home` hidden.
pub(crate) fn own_space(w: &TestWindow, home: &TestWindow) -> Result<(), String> {
    ensure!(w.is_fullscreen(), "it no longer covers its screen");
    let enters = enter_lines(&log_id(w));
    ensure!(
        enters
            .last()
            .is_some_and(|l| field(l, "back") == Some("own")),
        "no `enter … back=own` line last: {enters:?}"
    );
    in_front(w, &[home])
}

/// Home alone shown again, `w` at its size from before.
pub(crate) fn own_space_gone(w: &TestWindow, home: &TestWindow, old: RECT) -> Result<(), String> {
    ensure!(w.frame() == old, "not back at {old:?}: {:?}", w.frame());
    for x in [w, home] {
        ensure!(!is_cloaked(x.hwnd()), "{} is cloaked", named(x.hwnd()));
    }
    let strip = strip_of(&primary_screen().device);
    ensure!(
        strip.as_ref().is_some_and(|strip| strip.spaces.len() == 1),
        "not one space: {strip:?}"
    );
    Ok(())
}

/// A window's own full screen (F11, a video): a space of its own, there and back by key, gone when it ends; a moment's gets none.
pub fn own_full_screen_gets_a_space_while_it_lasts(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e fullscreen alone",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    let (old, id) = (w.frame(), log_id(&w));
    let device = primary_screen().device;
    let pressed = Instant::now();
    w.press_f11();
    w.press_f11();
    ensure!(
        wait_until(TIMEOUT, || !w.is_fullscreen() && !w.is_maximized()),
        "set-up: the window did not come back from fullscreen"
    );
    if pressed.elapsed() < OWN_SETTLE {
        left_alone(&s, &w, 0).map_err(|e| format!("a moment only: {e}"))?;
    } else {
        note("too slow for a moment's full screen");
        wait_for(TIMEOUT, || own_space_gone(&w, &h, old))?;
    }
    for round in 1..=2 {
        w.press_f11();
        wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("round {round}: {e}"))?;
        let space = entered_space(&id)?;
        move_to(centre(primary_screen().rect));
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || in_front(&h, &[&w]))
            .map_err(|e| format!("round {round}, home: {e}"))?;
        // Behind, it is a pixel short: no end of its full screen.
        holds(OBSERVE, || in_front(&h, &[&w]))
            .map_err(|e| format!("round {round}, home for a while: {e}"))?;
        win_ctrl(VK_RIGHT);
        wait_for(TIMEOUT, || {
            shows(&device, space)?;
            own_space(&w, &h)
        })
        .map_err(|e| format!("round {round}, back: {e}"))?;
        w.press_f11();
        wait_for(TIMEOUT, || {
            left_by(&id, "own")?;
            own_space_gone(&w, &h, old)
        })
        .map_err(|e| format!("round {round}, ended: {e}"))?;
    }
    thread::sleep(OPEN_WAIT);
    still_enters(&s, &w)?;
    finish(&s)
}

/// Filled where the taskbar hides by itself, its Fill and its own full screen are one rectangle: F11 gets a space all the same, and it is still filled after.
pub fn filled_window_full_screen_by_itself_gets_a_space(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    filled_then_full_screen(ctx, "--fullscreen-sized", true)
}

/// Filled beside a taskbar, it is as big as a maximized window: an app that maximizes for its full screen is not taken for one before it has grown.
pub fn filled_window_full_screen_by_maximizing_gets_a_space(ctx: &Ctx) -> Result<(), String> {
    filled_then_full_screen(ctx, "--fullscreen-toggle", false)
}

fn filled_then_full_screen(ctx: &Ctx, flag: &str, whole: bool) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e filled fullscreen",
        &Helper {
            flags: &[flag],
            ..Helper::default()
        },
    );
    let (before, id) = (w.frame(), log_id(&w));
    ensure!(
        (w.work_area() == w.monitor()) == whole,
        "set-up: the work area is {:?} of {:?}",
        w.work_area(),
        w.monitor()
    );
    w.double_click_title();
    filled(&s, &w, w.work_area())?;
    let at = w.frame();
    thread::sleep(OPEN_WAIT);
    for round in 1..=3 {
        w.press_f11();
        wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("round {round}: {e}"))?;
        w.press_f11();
        wait_for(TIMEOUT, || {
            left_by(&id, "own")?;
            own_space_gone(&w, &h, at)
        })
        .map_err(|e| format!("round {round}, ended: {e}"))?;
    }
    w.double_click_title();
    wait_for(TIMEOUT, || {
        ensure!(w.frame() == before, "still at {:?}", w.frame());
        Ok(())
    })
    .map_err(|e| format!("its old size: {e}"))?;
    finish(&s)
}

/// An app that maximizes for its full screen, where the taskbar hides itself: maximized or full screen, its rectangle is the same. A space each time, and the window as its app made it.
pub fn full_screen_by_maximizing_without_a_taskbar_gets_a_space(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e fullscreen maximized",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    let (old, id) = (w.frame(), log_id(&w));
    thread::sleep(OPEN_WAIT);
    for round in 1..=3 {
        w.press_f11();
        wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("round {round}: {e}"))?;
        ensure!(w.is_maximized(), "round {round}: no longer maximized");
        w.press_f11();
        wait_for(TIMEOUT, || {
            left_by(&id, "own")?;
            own_space_gone(&w, &h, old)
        })
        .map_err(|e| format!("round {round}, ended: {e}"))?;
    }
    finish(&s)
}

/// An app that never had a title bar of Windows', where the taskbar hides itself: its maximize button takes it full screen and back, as any other's. With no sizing frame either, maximized it is exactly its screen.
pub fn captionless_app_without_a_taskbar_enters_and_leaves(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    captionless_there_and_back(ctx, &["--custom-frame", "--captionless"])?;
    captionless_there_and_back(ctx, &["--borderless", "--captionless"])
        .map_err(|e| format!("no frame: {e}"))
}

/// The same beside a taskbar, where on wingspan's cover it looks full screen by itself until its maximize has moved it.
pub fn captionless_app_beside_a_taskbar_enters_and_leaves(ctx: &Ctx) -> Result<(), String> {
    captionless_there_and_back(ctx, &["--custom-frame", "--captionless"])
}

fn captionless_there_and_back(ctx: &Ctx, flags: &[&str]) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open_helper(
        "e2e captionless",
        &Helper {
            flags,
            ..Helper::default()
        },
    );
    let old = w.frame();
    thread::sleep(OPEN_WAIT);
    for round in 1..=5 {
        maximize_by_api(&w);
        full_screen(&w).map_err(|e| format!("round {round}: {e}"))?;
        leave_by_api(&w);
        left_full_screen(&w, old).map_err(|e| format!("round {round}, the leave: {e}"))?;
    }
    finish(&s)
}

/// F11 as soon as the window is up (a player told to start full screen): its own full screen, not a maximize to be filled.
pub fn full_screen_while_opening_is_not_filled(ctx: &Ctx) -> Result<(), String> {
    full_screen_at_once(ctx)
}

/// The same where the taskbar hides itself: only the title bar it gave up tells it from a maximize.
pub fn full_screen_while_opening_without_a_taskbar_is_not_filled(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    full_screen_at_once(ctx)
}

/// Filled as it opens and full screen in that same second, where the taskbar hides itself: that one may pass for the app taking over its frame, the next gets its space.
pub fn full_screen_from_an_opening_fill_gets_a_space_later(ctx: &Ctx) -> Result<(), String> {
    let _hiding = AutoHide::primary()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e filled fullscreen at once",
        &Helper {
            flags: &["--show-maximized", "--fullscreen-sized"],
            no_wait: true,
            ..Helper::default()
        },
    );
    wait_for(TIMEOUT, || {
        ensure!(
            !w.is_maximized() && near(w.frame(), w.work_area()),
            "not filled yet"
        );
        Ok(())
    })?;
    let at = w.frame();
    // Its Fill has settled by then.
    thread::sleep((OPEN_GRACE * 3 / 5).saturating_sub(w.appeared().elapsed()));
    f11_while_opening(&w)?;
    thread::sleep(OPEN_WAIT);
    w.press_f11();
    wait_for(TIMEOUT, || {
        ensure!(
            w.frame() == at,
            "at once: not back at {at:?}: {:?}",
            w.frame()
        );
        Ok(())
    })?;
    thread::sleep(OPEN_WAIT);
    w.press_f11();
    wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("later: {e}"))?;
    w.press_f11();
    wait_for(TIMEOUT, || own_space_gone(&w, &h, at)).map_err(|e| format!("later, ended: {e}"))?;
    finish(&s)
}

/// F11 in the first second, when wingspan takes a maximize for the app's own.
fn f11_while_opening(w: &TestWindow) -> Result<(), String> {
    w.press_f11();
    let after = w.appeared().elapsed();
    ensure!(
        after < OPEN_GRACE,
        "set-up: F11 came {} ms after it opened, too late to test anything",
        after.as_millis()
    );
    Ok(())
}

fn full_screen_at_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    // Used last before it: on a desktop in use the focus goes back to that one.
    h.activate();
    for round in 1..=4 {
        let mut w = TestWindow::open_helper(
            &format!("e2e fullscreen at once {round}"),
            &Helper {
                flags: &["--fullscreen-toggle"],
                no_wait: true,
                ..Helper::default()
            },
        );
        f11_while_opening(&w)?;
        wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("round {round}: {e}"))?;
        let filled = lines_about("fill", &log_id(&w));
        ensure!(filled.is_empty(), "round {round}: filled: {filled:?}");
        w.close();
        wait_for(TIMEOUT, || in_front(&h, &[]))
            .map_err(|e| format!("round {round}, closed: {e}"))?;
    }
    finish(&s)
}

/// A borderless window that opens over its whole screen (a game, a slide show): its own space, gone as it closes.
pub fn borderless_window_opened_full_screen_gets_a_space(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    // Used last before it: on a desktop in use the focus goes back to that one.
    h.activate();
    let mut w = TestWindow::open_helper(
        "e2e borderless",
        &Helper {
            flags: &["--borderless", "--frame", &frame_arg(primary_screen().rect)],
            ..Helper::default()
        },
    );
    let id = log_id(&w);
    wait_for(TIMEOUT, || own_space(&w, &h))?;
    holds(OBSERVE, || own_space(&w, &h)).map_err(|e| format!("later: {e}"))?;
    w.close();
    wait_for(TIMEOUT, || {
        left_by(&id, "closed")?;
        in_front(&h, &[])
    })?;
    finish(&s)
}

/// Show all windows takes its space away and leaves it full screen; no new space till its next time.
pub fn show_all_leaves_an_own_full_screen_as_it_is(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let w = TestWindow::open_helper(
        "e2e fullscreen shown",
        &Helper {
            flags: &["--fullscreen-toggle"],
            ..Helper::default()
        },
    );
    let (old, id) = (w.frame(), log_id(&w));
    w.press_f11();
    wait_for(TIMEOUT, || own_space(&w, &h))?;
    command(&app, CMD_SHOW_ALL)?;
    let left = || {
        left_by(&id, "show-all")?;
        ensure!(w.is_fullscreen(), "it no longer covers its screen");
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        let enters = enter_lines(&id).len();
        ensure!(enters == 1, "entered {enters} times");
        Ok(())
    };
    wait_for(TIMEOUT, left)?;
    holds(OWN_SETTLE + OBSERVE, left).map_err(|e| format!("later: {e}"))?;
    w.press_f11();
    wait_for(TIMEOUT, || own_space_gone(&w, &h, old))?;
    w.press_f11();
    wait_for(TIMEOUT, || own_space(&w, &h)).map_err(|e| format!("its next time: {e}"))?;
    w.press_f11();
    wait_for(TIMEOUT, || own_space_gone(&w, &h, old)).map_err(|e| format!("ended: {e}"))?;
    finish(&s)
}

/// Win+Shift+Left: on the other screen it ends full screen, at its old size, on the space shown there.
pub fn moved_to_other_screen_ends_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let left = left_screen().ok_or("set-up: no screen left of the primary")?;
    let primary = primary_screen();
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e moved");
    // Its own rect's: the invisible border differs by scaling.
    let (width, height) = size_of_rect(a.rect());
    maximize_by_api(&a);
    full_screen(&a)?;
    chord(&[VK_LWIN, VK_SHIFT, VK_LEFT]);
    let id = log_id(&a);
    let line = settles(|| {
        let line = left_by(&id, "screen")?;
        ensure!(
            screen_of(a.hwnd()).is_some_and(|on| on.rect == left.rect),
            "the window is not on the left screen (frame {:?})",
            a.frame()
        );
        ensure!(!a.is_maximized(), "the window is maximized");
        let (w_now, h_now) = size_of_rect(a.rect());
        ensure!(
            w_now.abs_diff(width) <= 1 && h_now.abs_diff(height) <= 1,
            "the window is {w_now}x{h_now}, want its old size {width}x{height}"
        );
        ensure!(!is_cloaked(a.hwnd()), "the window is cloaked");
        ensure!(
            !is_cloaked(h.hwnd()),
            "the primary's home window is still cloaked"
        );
        Ok(line)
    })?;
    let strip = strip_of(&primary.device);
    ensure!(
        strip
            .as_ref()
            .is_some_and(|st| st.spaces.len() == 1 && !st.spaces[0].1),
        "the primary's strip is {strip:?}, want home alone"
    );
    note(line);
    finish(&s)
}

/// Opens filled; a double-click then gives it the app's own size, the button full screen.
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
    let old = w.frame();
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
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
            ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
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
        // By the helper's word: wingspan may fill it before a poll sees it maximized.
        if !wait_until(TIMEOUT, || w.maximized_after().is_some()) {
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
        // Entered at once, it may be maximized for less than a poll.
        if wait_until(TIMEOUT, || {
            w.is_maximized() || !enter_lines(&log_id(&w)).is_empty()
        }) {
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
    full_screen(&w)?;
    // Its frame as it opened, with a normal window's borders (full screen is one; maximized is not).
    let old = framed(FIRST_PLACE, &w);
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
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
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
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
    let want = "settings: enabled=false animation=mac exclude=0";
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    app.write_settings("enabled = false\n")?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("left while paused: {e}"))?;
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
    // Each process's first window opens at the same place: X aside, or w opens hidden under it.
    x.place(0, FIRST_PLACE.bottom + 40, 300, 120);
    let w = TestWindow::open("e2e not excluded");
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("a window not excluded: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("a window not excluded, left: {e}"))?;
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
    let old = x.frame();
    maximize_by_api(&x);
    full_screen(&x).map_err(|e| format!("not excluded yet: {e}"))?;
    leave_by_api(&x);
    left_full_screen(&x, old).map_err(|e| format!("not excluded yet: {e}"))?;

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

/// A Store app hidden at a kill, then closed as soon as the keeper has shown it: a frame Windows keeps does not come back empty.
pub fn keeper_leaves_a_closed_store_app_closed(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let keeper = keeper_started(None)?;
    let s = Start::now();
    drop(SettingsClosed);
    let _closed = SettingsClosed;
    let a = TestWindow::open("e2e store frame A");
    let frame = open_settings()?;
    settings_app(frame)?;
    // It takes the front itself, seconds later under emulation.
    ensure!(
        wait_until(TIMEOUT * 3, || foreground() == frame),
        "set-up: Settings is not in the foreground (foreground: {})",
        foreground_text()
    );
    a.activate_hidden();
    maximize_by_api(&a);
    full_screen(&a)?;
    wait_for(TIMEOUT, || {
        ensure!(is_cloaked(frame), "set-up: Settings is not hidden");
        Ok(())
    })?;
    app.terminate();
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(frame), "Settings is not shown after the kill");
        Ok(())
    })?;
    // SAFETY: plain query; a stale handle just answers no.
    let in_view = || unsafe { IsWindowVisible(frame) }.as_bool() && !is_cloaked(frame);
    // SAFETY: posting to a window that exists; no pointers.
    let _ = unsafe { PostMessageW(frame, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    ensure!(
        wait_until(TIMEOUT, || !in_view()),
        "set-up: Settings did not close"
    );
    // SAFETY: plain query.
    let kept = unsafe { IsWindow(frame) }.as_bool();
    note(format!(
        "closed: its frame is {}",
        if kept { "kept" } else { "gone" }
    ));
    holds(LATE_FOR + OBSERVE, || {
        ensure!(!in_view(), "the closed app's frame came back");
        Ok(())
    })?;
    keeper_done(keeper)?;
    finish(&s)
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
    let old = x.frame();
    maximize_by_api(&x);
    full_screen(&x).map_err(|e| format!("{STORE_FRAME_CLASS}: {e}"))?;
    let enter = logged("enter", &log_id(&x)).pop().unwrap_or_default();
    leave_by_api(&x);
    left_full_screen(&x, old).map_err(|e| format!("left: {e}"))?;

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
    let old = x.frame();
    maximize_by_api(&x);
    full_screen(&x).map_err(|e| format!("only the host excluded: {e}"))?;
    leave_by_api(&x);
    left_full_screen(&x, old).map_err(|e| format!("left again: {e}"))?;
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
        ensure!(!is_cloaked(x.hwnd()), "Settings is cloaked");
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
        since == ["settings: enabled=true animation=mac exclude=1"],
        "settings taken since the first write: {since:?}"
    );
    note(format!(
        "{}, seen {} ms after the last write; the excluded window maximized {rounds} times",
        late[0],
        seen_at.map_or(0, |at| at.duration_since(last_write).as_millis())
    ));
    finish(&s)
}

/// An excluded app's window is still a window of its space: hidden while a full screen is shown.
pub fn excluded_window_hides_with_its_space(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(EXCLUDED_EXE);
    let _app = App::start_with(&ctx.app, Some("exclude = ëxcluded app.exe\n"));
    let s = Start::now();
    let x = TestWindow::open_helper(
        "e2e excluded",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    // Each process's first window opens at the same place: X aside, or A opens hidden under it.
    x.place(0, FIRST_PLACE.bottom + 40, 300, 120);
    let a = TestWindow::open("e2e A");
    let old = a.frame();
    maximize_by_api(&a);
    full_screen(&a)?;
    holds(OBSERVE, || {
        ensure!(hidden_by_shell(x.hwnd()), "the excluded window is shown");
        Ok(())
    })?;
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    ensure!(
        !is_cloaked(x.hwnd()),
        "the excluded window is still cloaked"
    );
    let acted: Vec<String> = ["enter", "fill"]
        .iter()
        .flat_map(|verb| logged(verb, &log_id(&x)))
        .collect();
    ensure!(
        acted.is_empty(),
        "wingspan acted on the excluded window: {acted:?}"
    );
    finish(&s)
}
