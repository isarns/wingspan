//! M8's keys, follow and away: the keys switch the screen under the pointer; a hidden window brought up shows its space.

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_LEFT, VK_RIGHT, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZESTART, FindWindowExW, GW_OWNER, GetWindow, OBJID_WINDOW, SW_MINIMIZE,
    SW_SHOWNORMAL,
};
use windows::core::{PCWSTR, w};
use wingspan::cloak::{Shell, is_shell_cloaked};
use wingspan::decide::{FIGHT_TRIES, PLACE_SETTLE};
use wingspan::layout::{Entry, Hidden};
use wingspan::look::CMD_ENABLED;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::{anim_lines, overlay, shown_since};
use crate::scenarios_core::{
    maximize_by_api, on_left_screen, open_on_left_screen, shrunk_to_800x600, start_menu_stayed_shut,
};
use crate::scenarios_gates::{ViewClosed, WinEvents, alt_tab_to, centre, wait_for_button};
use crate::scenarios_life::restart_shell;
use crate::scenarios_overview::{close_lines, closed, open_expanded};
use crate::scenarios_rules::new_desktop;
use crate::scenarios_taskbar::reveal_taskbar;
use crate::scenarios_titlebar::caption_lines;
use crate::scenarios_tray::{command, logs};
use crate::windows::*;

/// The screen's first space.
pub fn home_of(device: &str) -> Result<SpaceNo, String> {
    strip_of(device)
        .and_then(|strip| strip.spaces.first().map(|&(n, _)| n))
        .ok_or_else(|| format!("no `spaces: {device}` line: {:?}", log_lines()))
}

/// The screen's last `spaces:` line says `space` is shown.
pub fn shows(device: &str, space: SpaceNo) -> Result<(), String> {
    let now = strip_of(device);
    ensure!(
        now.as_ref().is_some_and(|strip| strip.shown == space),
        "the last `spaces: {device}` line says {now:?}, want space {space} shown"
    );
    Ok(())
}

/// Shown and focused, with `hidden` cloaked by the shell; one Windows desktop.
pub fn in_front(w: &TestWindow, hidden: &[&TestWindow]) -> Result<(), String> {
    ensure!(!is_cloaked(w.hwnd()), "{} is cloaked", named(w.hwnd()));
    ensure!(
        foreground() == w.hwnd(),
        "{} is not focused (foreground: {})",
        named(w.hwnd()),
        foreground_text()
    );
    for h in hidden {
        ensure!(
            hidden_by_shell(h.hwnd()),
            "{} is not cloaked",
            named(h.hwnd())
        );
    }
    one_desktop()
}

/// How many log lines are exactly `keys: <device> <what>`.
pub fn keys_lines(device: &str, what: &str) -> usize {
    let line = format!("keys: {device} {what}");
    log_lines().iter().filter(|l| **l == line).count()
}

/// The screen shows `space`, `w` in front, `hidden` cloaked; the last `follow <w> by=…` line.
fn followed(
    device: &str,
    space: SpaceNo,
    w: &TestWindow,
    hidden: &[&TestWindow],
) -> Result<String, String> {
    let id = log_id(w);
    wait_for(TIMEOUT, || {
        shows(device, space)?;
        in_front(w, hidden)?;
        let lines = logged("follow", &id);
        let line = lines
            .last()
            .ok_or_else(|| format!("no `follow {id} by=…` line"))?;
        ensure!(
            matches!(field(line, "by"), Some("uncloak" | "foreground")),
            "not `by=uncloak|foreground`: {line:?}"
        );
        Ok(line.clone())
    })
}

/// Out of the way of a window the driver opens next (at `FIRST_PLACE`), which it must click.
fn aside(w: &TestWindow) {
    let work = primary_screen().work;
    w.place(work.right - 210, work.bottom - 250, 200, 240);
}

/// A home window and a full screen on the primary screen: (screen's device, home, its space).
pub fn home_and_full(h: &TestWindow, a: &TestWindow) -> Result<(String, SpaceNo, SpaceNo), String> {
    let device = primary_screen().device;
    ensure!(
        !is_cloaked(h.hwnd()),
        "set-up: {} is cloaked",
        named(h.hwnd())
    );
    if foreground() != a.hwnd() {
        a.activate();
    }
    maximize_by_api(a);
    let space = full_screen(a).map_err(|e| format!("{}: {e}", a.title()))?;
    Ok((device.clone(), home_of(&device)?, space))
}

pub fn keys_switch_screen_under_pointer(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let primary = primary_screen();
    let lh = TestWindow::open("e2e left home");
    let left = on_left_screen(&lh)?;
    let mut l = TestWindow::open("e2e L");
    on_left_screen(&l)?;
    let h = TestWindow::open("e2e home");
    let mut a = TestWindow::open("e2e A");
    let (_, home, space_a) = home_and_full(&h, &a)?;
    l.activate();
    maximize_by_api(&l);
    let space_l = full_screen_beside(&l, &[&h]).map_err(|e| format!("L: {e}"))?;
    let left_home = home_of(&left.device)?;

    let seen = ForegroundLog::start();
    move_to(centre(primary.rect));
    win_ctrl(VK_LEFT);
    let first = wait_for(TIMEOUT, || {
        ensure!(
            keys_lines(&primary.device, "left") == 1,
            "no one `keys: {} left` line",
            primary.device
        );
        shows(&primary.device, home)?;
        in_front(&h, &[&a])?;
        shows(&left.device, space_l)?;
        ensure!(
            !is_cloaked(l.hwnd()) && covers(l.frame(), left.rect),
            "L is not full screen and shown on the left screen"
        );
        Ok(())
    })
    .map_err(|e| format!("pointer on the primary screen: {e}"));

    // P17's cost: armed (the left screen can step), yet nothing is left of the primary's home.
    let passed = first.and_then(|()| {
        let armed_pass = || -> Result<(), String> {
            let shown = (
                shown_lines(&primary.device).len(),
                shown_lines(&left.device).len(),
            );
            let before = log_lines().len();
            win_ctrl(VK_LEFT);
            wait_for(TIMEOUT, || {
                let lines = log_lines();
                let new = lines.get(before..).unwrap_or_default();
                let passes = new.iter().filter(|l| *l == "keys: pass").count();
                ensure!(passes == 1, "{passes} `keys: pass` lines, want 1");
                Ok(())
            })?;
            thread::sleep(OBSERVE);
            let now = (
                shown_lines(&primary.device).len(),
                shown_lines(&left.device).len(),
            );
            ensure!(
                now == shown,
                "a space was shown: `space shown` lines {shown:?} then {now:?}"
            );
            shows(&primary.device, home)?;
            shows(&left.device, space_l)?;
            in_front(&h, &[&a])
        };
        armed_pass().map_err(|e| format!("pointer on the primary screen at its home: {e}"))
    });

    let second = passed.and_then(|()| {
        move_to(centre(left.rect));
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || {
            ensure!(
                keys_lines(&left.device, "left") == 1,
                "no one `keys: {} left` line",
                left.device
            );
            shows(&left.device, left_home)?;
            in_front(&lh, &[&l, &a])?;
            shows(&primary.device, home)?;
            ensure!(
                !is_cloaked(h.hwnd()),
                "the primary's home window is cloaked"
            );
            Ok(())
        })
        .map_err(|e| format!("pointer on the left screen: {e}"))
    });
    let foregrounds = seen.stop();
    second?;
    start_menu_stayed_shut(&foregrounds)?;
    ensure!(!start_menu_open(), "the Start menu is open");
    note(format!(
        "A on space {space_a}, L on space {space_l}; both screens went home"
    ));
    a.close();
    l.close();
    finish(&s)
}

/// With no space that way anywhere the keys are not taken: Windows gets them (one desktop: nothing).
pub fn keys_pass_through_at_end(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let primary = primary_screen();
    let h = TestWindow::open("e2e home only");
    let seen = ForegroundLog::start();
    let before = log_lines().len();
    move_to(centre(primary.rect));
    win_ctrl(VK_RIGHT);
    win_ctrl(VK_LEFT);
    thread::sleep(OBSERVE);
    let foregrounds = seen.stop();
    let lines = log_lines();
    let acted: Vec<&String> = lines
        .get(before..)
        .unwrap_or_default()
        .iter()
        .filter(|l| {
            l.starts_with("space shown")
                || (l.starts_with("keys: ") && !l.starts_with("keys: hook"))
        })
        .collect();
    ensure!(acted.is_empty(), "wingspan acted on the keys: {acted:?}");
    one_desktop()?;
    in_front(&h, &[])?;
    start_menu_stayed_shut(&foregrounds)?;
    finish(&s)
}

/// Paused from the menu, the keys still switch.
pub fn keys_while_paused_switch(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let mut a = TestWindow::open("e2e paused A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    command(&app, CMD_ENABLED)?;
    logs(r#"tray: tooltip "wingspan (paused)""#)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(
            keys_lines(&device, "left") == 1,
            "no one `keys: {device} left` line"
        );
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("Win+Ctrl+Left: {e}"))?;
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        ensure!(
            keys_lines(&device, "right") == 1,
            "no one `keys: {device} right` line"
        );
        shows(&device, space_a)?;
        in_front(&a, &[&h])
    })
    .map_err(|e| format!("Win+Ctrl+Right: {e}"))?;
    a.close();
    finish(&s)
}

/// `Win+↓` on a full-screen window leaves full screen as its own toggle would: never minimized.
pub fn leave_by_win_down(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e win down");
    let old = a.frame();
    let (device, _, _) = home_and_full(&h, &a)?;
    let seen = ForegroundLog::start();
    win(VK_DOWN);
    let line = left_full_screen_by(&a, old, "win-down");
    let foregrounds = seen.stop();
    ensure!(!a.is_minimized(), "the window is minimized");
    let line = line?;
    start_menu_stayed_shut(&foregrounds)?;
    ensure!(
        keys_lines(&device, "leave") == 1,
        "no one `keys: {device} leave` line: {:?}",
        log_tail(10)
    );
    ensure!(!is_cloaked(h.hwnd()), "the home window is still cloaked");
    note(line);
    finish(&s)
}

/// `Win+↑` on a full-screen window does nothing (Windows would maximize it: a leave).
pub fn win_up_on_full_screen_does_nothing(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let a = TestWindow::open("e2e win up full");
    let old = a.frame();
    let (device, _, space) = home_and_full(&h, &a)?;
    let id = log_id(&a);
    let seen = ForegroundLog::start();
    win(VK_UP);
    thread::sleep(OBSERVE);
    let still = full_screen(&a).map_err(|e| format!("after Win+Up: {e}"));
    let foregrounds = seen.stop();
    still?;
    start_menu_stayed_shut(&foregrounds)?;
    let leaves = leave_lines(&id);
    ensure!(leaves.is_empty(), "leave lines {leaves:?}");
    let enters = enter_lines(&id);
    ensure!(
        enters.len() == 1 && entered_space(&id)? == space,
        "enter lines {enters:?}, want one, space {space}"
    );
    ensure!(
        keys_lines(&device, "stay") == 1,
        "no one `keys: {device} stay` line: {:?}",
        log_tail(10)
    );
    leave_by_api(&a);
    left_full_screen(&a, old).map_err(|e| format!("A left: {e}"))?;
    finish(&s)
}

/// Its own taskbar button (per G4a).
pub fn follow_taskbar_click(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let own = renamed_driver("e2e-follow.exe");
    let b = TestWindow::open_helper(
        "e2e follow B",
        &Helper {
            exe: Some(&own),
            ..Default::default()
        },
    );
    aside(&b);
    let mut a = TestWindow::open("e2e follow A");
    let (device, home, _) = home_and_full(&b, &a)?;
    // M9 lowers the taskbar behind a full screen: bring it up, then read the button where it is now.
    reveal_taskbar(&primary_screen())?;
    let button = settled_button(&b)?;
    click_at(centre(button));
    let line = followed(&device, home, &b, &[&a]);
    no_stray_front(&format!("B's taskbar button at {button:?}"))?;
    note(line?);
    a.close();
    finish(&s)
}

/// A thumbnail of a group's flyout (per G4a), in a fresh Explorer: UIA reads that flyout once per Explorer.
pub fn follow_taskbar_group_click(ctx: &Ctx) -> Result<(), String> {
    let restarted = restart_shell()?;
    // G6: the shell's cloak answers 2 to 3 s after a restart.
    ensure!(
        wait_until(Duration::from_secs(30), || Shell::connect().is_ok()),
        "set-up: the shell's cloak does not answer after the Explorer restart ({restarted})"
    );
    ensure!(
        wait_until(Duration::from_secs(30), || !taskbar_buttons().is_empty()),
        "set-up: the taskbar lists no buttons 30 s after the Explorer restart ({restarted})"
    );
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let grouped = renamed_driver("e2e-group.exe");
    let in_group = |title: &str| {
        TestWindow::open_helper(
            title,
            &Helper {
                exe: Some(&grouped),
                ..Default::default()
            },
        )
    };
    let group = [in_group("e2e follow G1"), in_group("e2e follow G2")];
    group.iter().for_each(aside);
    let mut a = TestWindow::open("e2e follow A");
    let (device, home, _) = home_and_full(&group[1], &a)?;
    let mut button = RECT::default();
    let mut thumbnail = None;
    for click in 1..=2 {
        // M9 lowers the taskbar behind a full screen: bring it up, then read the button where it is now.
        reveal_taskbar(&primary_screen())?;
        button = settled_button(&group[0])?;
        click_at(centre(button));
        if wait_until(TIMEOUT, || {
            thumbnail = shell_items()
                .into_iter()
                .filter(|item| item.name.starts_with("e2e follow G"))
                .min_by_key(|item| (item.rect.left, item.rect.top));
            thumbnail.is_some()
        }) {
            break;
        }
        // A pin beside the button opened instead: no second click.
        no_stray_front(&format!("group button click {click} at {button:?}"))?;
        note(format!(
            "group button click {click}: no thumbnail named \"e2e follow G…\" ({})",
            shell_views_text()
        ));
        let _closed = ViewClosed;
        thread::sleep(Duration::from_secs(1));
    }
    let Some(mut thumbnail) = thumbnail else {
        return Err(format!(
            "no thumbnail named \"e2e follow G…\" after 2 clicks on the group button at {button:?} ({})",
            shell_views_text()
        ));
    };
    let first = thumbnail.rect;
    // The flyout slides up as it opens: click where its thumbnail stops.
    for _ in 0..15 {
        thread::sleep(Duration::from_millis(200));
        let now = shell_items()
            .into_iter()
            .find(|item| item.name == thumbnail.name);
        match now {
            Some(now) if now.rect != thumbnail.rect => thumbnail = now,
            _ => break,
        }
    }
    note(format!(
        "group button at {button:?}; thumbnail {:?} first at {first:?}, then {:?}",
        thumbnail.name, thumbnail.rect
    ));
    let target = if thumbnail.name.starts_with(group[1].title()) {
        &group[1]
    } else {
        &group[0]
    };
    click_at(centre(thumbnail.rect));
    let line = followed(&device, home, target, &[&a]);
    no_stray_front(&format!("group thumbnail {:?}", thumbnail.name))?;
    let line = line.map_err(|e| format!("group thumbnail {:?}: {e}", thumbnail.name))?;
    note(format!(
        "Explorer restarted ({restarted}); group thumbnail {:?}: {line}",
        thumbnail.name
    ));
    a.close();
    finish(&s)
}

/// A taskbar click that brought another program's window to the front (a pin beside the button) leaves it over every later scenario: fail with its title, and the run stops.
fn no_stray_front(click: &str) -> Result<(), String> {
    let front = foreground();
    let shell = Some(window_pid(front)) == shell_pid() && class_name(front) != "CabinetWClass";
    if front.is_invalid() || shell || test_windows().contains(&front) {
        return Ok(());
    }
    Err(stop_the_run(format!(
        "{click} brought {} ({}) to the front, not a test window",
        named(front),
        describe(front)
    )))
}

/// Its taskbar button once two reads 500 ms apart agree: the centred taskbar slides its buttons as one comes.
fn settled_button(w: &TestWindow) -> Result<RECT, String> {
    let mut last = wait_for_button(w)?;
    for _ in 0..10 {
        thread::sleep(Duration::from_millis(500));
        let now = wait_for_button(w)?;
        if now == last {
            return Ok(now);
        }
        last = now;
    }
    Err(format!(
        "set-up: the taskbar button of {:?} still moves after 5 s",
        w.title()
    ))
}

/// `Alt+Tab` to the home window hidden behind a full screen (per G4b).
pub fn follow_alt_tab(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e alt home");
    let mut a = TestWindow::open("e2e alt A");
    let (device, home, _) = home_and_full(&h, &a)?;
    let closed = ViewClosed;
    let (alt, list) = alt_tab_to(h.title());
    drop(alt);
    let line =
        followed(&device, home, &h, &[&a]).map_err(|e| format!("{e} (Alt+Tab list: {list})"))?;
    drop(closed);
    note(line);
    a.close();
    finish(&s)
}

/// `Win+Tab` opens Mission Control, not Task View (R104); as on a Mac the hidden home window is only in its space's preview, so that is the pick: home shown, its window focused, the full screen cloaked.
pub fn follow_mission_control(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e mission home");
    let mut a = TestWindow::open("e2e mission A");
    let (device, home, _) = home_and_full(&h, &a)?;
    open_expanded(&device, primary_screen().work)?;
    let bar = wait_for(TIMEOUT, || {
        let bar = overview_bar(&device)?;
        ensure!(
            bar.expanded && bar.shown != 0 && bar.holds(0, h.hwnd()),
            "set-up: {device}'s bar does not hold {} on its first space, a hidden one: {bar:?}",
            named(h.hwnd())
        );
        Ok(bar)
    })?;
    let closes = close_lines().len();
    click_at(centre(bar.previews[0]));
    closed("preview", closes)?;
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })?;
    a.close();
    finish(&s)
}

/// The home window's own program brings it to the front while a full screen is shown.
pub fn follow_activation(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open_helper("e2e self activate", &Helper::default());
    aside(&b);
    let mut a = TestWindow::open("e2e activation A");
    let (device, home, _) = home_and_full(&b, &a)?;
    ensure!(
        hidden_by_shell(b.hwnd()),
        "set-up: the home window is not cloaked"
    );
    b.take_foreground_itself();
    let line = followed(&device, home, &b, &[&a])?;
    note(line);
    a.close();
    finish(&s)
}

/// A second full screen made on home goes right of home, left of the first.
pub fn second_full_screen_goes_right_of_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e home");
    let mut a = TestWindow::open("e2e A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("Win+Ctrl+Left: {e}"))?;
    let mut b = TestWindow::open("e2e B");
    maximize_by_api(&b);
    let space_b = full_screen(&b).map_err(|e| format!("B: {e}"))?;
    strip_is(
        &device,
        &Strip {
            spaces: vec![(home, false), (space_b, true), (space_a, true)],
            shown: space_b,
        },
    )?;
    b.close();
    a.close();
    finish(&s)
}

/// A window picked two spaces away brings its space right after the one shown; the keys leave the order.
pub fn picked_window_brings_its_space_beside(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e order home");
    let mut a = TestWindow::open("e2e order A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || in_front(&h, &[&a])).map_err(|e| format!("set-up: {e}"))?;
    let mut b = TestWindow::open("e2e order B");
    maximize_by_api(&b);
    let space_b = full_screen(&b).map_err(|e| format!("B: {e}"))?;
    win_ctrl(VK_LEFT);
    let is = |second, third, shown| {
        strip_is(
            &device,
            &Strip {
                spaces: vec![(home, false), (second, true), (third, true)],
                shown,
            },
        )
    };
    is(space_b, space_a, home).map_err(|e| format!("by the keys: {e}"))?;
    a.activate_hidden();
    followed(&device, space_a, &a, &[&h, &b])?;
    is(space_a, space_b, space_a).map_err(|e| format!("A picked: {e}"))?;
    win_ctrl(VK_RIGHT);
    is(space_a, space_b, space_b).map_err(|e| format!("by the keys again: {e}"))?;
    b.close();
    a.close();
    finish(&s)
}

/// No window is the foreground when it is cloaked; after each switch the focus is on the shown space.
pub fn focus_moves_off_before_cloak(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e focus B");
    let mut a = TestWindow::open("e2e focus A");
    let (device, home, space_a) = home_and_full(&b, &a)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&b, &[&a])
    })
    .map_err(|e| format!("set-up: Win+Ctrl+Left: {e}"))?;
    let events = WinEvents::start()?;
    let since = Instant::now();
    for round in 1..=5 {
        win_ctrl(VK_RIGHT);
        wait_for(TIMEOUT, || {
            shows(&device, space_a)?;
            in_front(&a, &[&b])
        })
        .map_err(|e| format!("Win+Ctrl+Right {round}: {e}"))?;
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || {
            shows(&device, home)?;
            in_front(&b, &[&a])
        })
        .map_err(|e| format!("Win+Ctrl+Left {round}: {e}"))?;
    }
    // Late events of the last switch.
    thread::sleep(Duration::from_millis(300));
    let seen = events.since(since);
    drop(events);
    let ours = [a.hwnd().0 as isize, b.hwnd().0 as isize];
    let mut front = b.hwnd().0 as isize;
    let mut cloaks = 0;
    let mut bad = Vec::new();
    for event in &seen {
        if event.kind == EVENT_SYSTEM_FOREGROUND {
            front = event.hwnd;
        } else if event.kind == EVENT_OBJECT_CLOAKED && ours.contains(&event.hwnd) {
            cloaks += 1;
            if event.hwnd == front {
                bad.push(format!(
                    "+{} ms {}",
                    event.at.duration_since(since).as_millis(),
                    describe(HWND(event.hwnd as *mut _))
                ));
            }
        }
    }
    ensure!(
        cloaks >= 10,
        "set-up: {cloaks} EVENT_OBJECT_CLOAKED for A and B in 10 switches, want 10 or more"
    );
    ensure!(
        bad.is_empty(),
        "cloaked while the foreground window: {bad:?}"
    );
    note(format!(
        "{cloaks} cloaks of A and B, none of the foreground window"
    ));
    a.close();
    finish(&s)
}

/// Explorer answers an activation late and shows the window a switch has just hidden (here the driver does): hidden again, not followed.
pub fn window_shown_late_is_hidden_again(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e late show home");
    let mut a = TestWindow::open("e2e late show A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    let shell = Shell::connect().map_err(|e| format!("set-up: {e:?}"))?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("set-up: Win+Ctrl+Left: {e}"))?;
    win_ctrl(VK_RIGHT);
    let on_a = || {
        shows(&device, space_a)?;
        in_front(&a, &[&h])
    };
    wait_for(TIMEOUT, on_a).map_err(|e| format!("set-up: Win+Ctrl+Right: {e}"))?;
    shell
        .show(h.hwnd())
        .map_err(|e| format!("set-up: the driver's own show: {e:?}"))?;
    let id = log_id(&h);
    wait_for(TIMEOUT, || {
        ensure!(
            log_lines()
                .iter()
                .any(|l| l.starts_with(&format!("hide again {id}:"))),
            "no `hide again {id}` line; follow lines: {:?}",
            logged("follow", &id)
        );
        on_a()
    })
    .and_then(|()| holds(OBSERVE, on_a))
    .map_err(|e| format!("home's window shown late: {e}"))?;
    a.close();
    finish(&s)
}

/// Left and right pressed at once, then the other way round: both count, though the way back opens only as the first is made.
pub fn keys_there_and_back_at_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e there and back home");
    let mut a = TestWindow::open("e2e there and back A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    let pressed = |lefts: usize, rights: usize| {
        let (left, right) = (keys_lines(&device, "left"), keys_lines(&device, "right"));
        ensure!(
            (left, right) == (lefts, rights),
            "{left} left and {right} right `keys:` lines, want {lefts} and {rights}"
        );
        Ok(())
    };
    win_ctrl(VK_LEFT);
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        pressed(1, 1)?;
        shows(&device, space_a)?;
        in_front(&a, &[&h])
    })
    .map_err(|e| format!("left, then right: {e}"))?;
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("set-up: Win+Ctrl+Left: {e}"))?;
    win_ctrl(VK_RIGHT);
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        pressed(3, 2)?;
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("right, then left: {e}"))?;
    a.close();
    finish(&s)
}

/// The same while Windows reports windows coming in front, as it does right after each switch: no press is lost.
pub fn keys_there_and_back_as_windows_come_forward(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e there and back events home");
    let mut a = TestWindow::open("e2e there and back events A");
    let (device, home, _) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    let at_home = || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    };
    wait_for(TIMEOUT, at_home).map_err(|e| format!("set-up: Win+Ctrl+Left: {e}"))?;
    let front = h.hwnd().0 as isize;
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                notify(EVENT_SYSTEM_FOREGROUND, HWND(front as *mut _));
                thread::sleep(Duration::from_millis(1));
            }
        });
        let rounds = (1..=10).try_for_each(|round| {
            win_ctrl(VK_RIGHT);
            win_ctrl(VK_LEFT);
            wait_for(TIMEOUT, || {
                let (left, right) = (keys_lines(&device, "left"), keys_lines(&device, "right"));
                ensure!(
                    (left, right) == (round + 1, round),
                    "{left} left and {right} right `keys:` lines, want {} and {round}",
                    round + 1
                );
                at_home()
            })
            .map_err(|e| format!("round {round}: {e}"))
        });
        done.store(true, Ordering::Relaxed);
        rounds
    })?;
    a.close();
    finish(&s)
}

/// Windows gives each window an "IME" window it owns, hidden a moment after it: told of one that does not read as hidden by the shell yet (its app's own cloak here), no screen moves.
pub fn hidden_helper_told_late_moves_nothing(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e helper home");
    let mut a = TestWindow::open("e2e helper A");
    let (device, _, space_a) = home_and_full(&h, &a)?;
    let helper = ime_of(h.hwnd()).ok_or("set-up: home has no IME window")?;
    let on: BOOL = TRUE;
    // SAFETY: `on` outlives the call; the window is this process's own.
    unsafe { DwmSetWindowAttribute(helper, DWMWA_CLOAK, (&raw const on).cast(), 4) }
        .map_err(|e| format!("set-up: the helper's cloak: {e}"))?;
    ensure!(
        is_cloaked(h.hwnd()) && !is_shell_cloaked(helper),
        "set-up: home hidden, its helper not by the shell alone"
    );
    notify(EVENT_OBJECT_UNCLOAKED, helper);
    holds(OBSERVE, || {
        shows(&device, space_a)?;
        in_front(&a, &[&h])
    })?;
    let lines = log_lines().into_iter();
    let follows: Vec<String> = lines.filter(|l| l.starts_with("follow ")).collect();
    ensure!(follows.is_empty(), "a switch of its own: {follows:?}");
    a.close();
    finish(&s)
}

/// As Windows tells it to every listener.
fn notify(event: u32, window: HWND) {
    // SAFETY: plain call; listeners get the event with no pointers.
    unsafe { NotifyWinEvent(event, window, OBJID_WINDOW.0, CHILDID_SELF as i32) };
}

fn ime_of(owner: HWND) -> Option<HWND> {
    let next = |after: HWND| {
        // SAFETY: plain query; a window gone meanwhile ends the walk.
        unsafe { FindWindowExW(HWND::default(), after, w!("IME"), PCWSTR::null()) }.ok()
    };
    // SAFETY: plain query.
    let owned = |h: &HWND| unsafe { GetWindow(*h, GW_OWNER) }.is_ok_and(|o| o == owner);
    std::iter::successors(next(HWND::default()), |&h| next(h)).find(owned)
}

/// S13: the overlay never takes the foreground, so the keyboard hook still hears the keys.
pub fn keys_work_while_the_overlay_shows(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = mac\n"));
    let s = Start::now();
    overlay(&app)?;
    let h = TestWindow::open("e2e overlay home");
    let mut a = TestWindow::open("e2e overlay A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    // B and C open on a full-screen space: dialogs' frames, so M9 leaves them there as M8 joins them.
    let mut b = TestWindow::open_dialog("e2e overlay B");
    maximize_by_api(&b);
    let space_b = full_screen(&b).map_err(|e| format!("B: {e}"))?;
    let mut c = TestWindow::open_dialog("e2e overlay C");
    let id = log_id(&c);
    move_to(centre(primary_screen().rect));

    let seen = ForegroundLog::start();
    let since = log_lines().len();
    maximize_by_api(&c);
    let up = shown_since(&id, since);
    win_ctrl(VK_LEFT);
    win_ctrl(VK_LEFT);
    let pressed = log_lines().len();
    let done = wait_for(TIMEOUT, || {
        ensure!(
            keys_lines(&device, "left") == 2,
            "{} `keys: {device} left` lines, want 2",
            keys_lines(&device, "left")
        );
        shows(&device, space_a)?;
        in_front(&a, &[&h, &b, &c])
    });
    let foregrounds = seen.stop();
    ensure!(up, "set-up: no `anim: shown {id}` line: {:?}", anim_lines());
    let over_first = log_lines()
        .get(since..pressed)
        .unwrap_or_default()
        .iter()
        .any(|l| l.starts_with("anim: over ") && l.split(' ').any(|word| word == id));
    ensure!(
        !over_first,
        "set-up: C's flight was over before both keys were sent: {:?}",
        anim_lines()
    );
    done?;
    let space_c = entered_space(&id)?;
    strip_is(
        &device,
        &Strip {
            spaces: vec![
                (home, false),
                (space_a, true),
                (space_b, true),
                (space_c, true),
            ],
            shown: space_a,
        },
    )?;
    let ours: Vec<String> = foregrounds
        .iter()
        .filter(|&&f| window_pid(f) == app.pid())
        .map(|&f| describe(f))
        .collect();
    ensure!(
        ours.is_empty(),
        "wingspan's windows took the foreground: {ours:?}"
    );
    c.close();
    b.close();
    a.close();
    finish(&s)
}

/// P29: a window closed while hidden leaves the journal at once; another hidden one stays listed.
pub fn closed_hidden_window_leaves_the_journal(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut closed = TestWindow::open("e2e closed hidden 1");
    let kept = TestWindow::open("e2e closed hidden 2");
    let a = TestWindow::open("e2e closed hidden A");
    let old = a.frame();
    home_and_full(&closed, &a)?;
    let (one, two) = (closed.hwnd().0 as isize, kept.hwnd().0 as isize);
    let hidden_in = |listed: &[Entry], h: isize| {
        listed
            .iter()
            .any(|e| e.hwnd == h && e.hidden == Some(Hidden::Cloak))
    };
    let listed = journal();
    ensure!(
        hidden_in(&listed, one) && hidden_in(&listed, two),
        "set-up: the journal does not list both home windows hidden: {listed:?}"
    );
    closed.close();
    thread::sleep(OBSERVE);
    ensure!(
        hidden_by_shell(kept.hwnd()),
        "set-up: the other home window is no longer cloaked"
    );
    let listed = journal();
    ensure!(
        !listed.iter().any(|e| e.hwnd == one),
        "the closed window is still in the journal {OBSERVE:?} later: {listed:?}"
    );
    ensure!(
        hidden_in(&listed, two),
        "the other hidden window left the journal: {listed:?}"
    );
    leave_by_api(&a);
    left_full_screen(&a, old)?;
    finish(&s)
}

/// A window its app hid on a hidden space, shown again once that space is back: not left cloaked.
pub fn hidden_app_reopened_is_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e reopen home");
    let mut a = TestWindow::open("e2e reopen A");
    let (device, home, _) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    h.hide();
    thread::sleep(OBSERVE);
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || shows(&device, home))?;
    reopened(&h)?;
    a.close();
    finish(&s)
}

/// The same of a full-screen window, whose space goes as its app hides it.
pub fn hidden_full_screen_reopened_is_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e reopen home");
    let mut a = TestWindow::open("e2e reopen A");
    let (device, home, _) = home_and_full(&h, &a)?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || in_front(&h, &[&a]))?;
    shows(&device, home)?;
    a.hide();
    thread::sleep(OBSERVE);
    reopened(&a)?;
    a.close();
    finish(&s)
}

fn reopened(w: &TestWindow) -> Result<(), String> {
    w.show(SW_SHOWNORMAL);
    wait_for(TIMEOUT, || {
        ensure!(
            !is_cloaked(w.hwnd()),
            "{} is still cloaked",
            named(w.hwnd())
        );
        Ok(())
    })
}

/// Ruling 4: a dialog that takes the foreground from a hidden space shows its owner's space.
pub fn activating_dialog_shows_its_owner(ctx: &Ctx) -> Result<(), String> {
    asking_dialog(ctx, &[])
}

/// The same with `WS_POPUP`, whose owner `GA_ROOTOWNER` finds.
pub fn activating_popup_dialog_shows_its_owner(ctx: &Ctx) -> Result<(), String> {
    asking_dialog(ctx, &["--popup"])
}

fn asking_dialog(ctx: &Ctx, style: &[&str]) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e asking owner");
    let mut a = TestWindow::open("e2e asking A");
    let (device, home, _) = home_and_full(&h, &a)?;
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let flags = [&["--owned-by", owner.as_str()], style].concat();
    let since = log_lines().len();
    let d = TestWindow::open_helper(
        "e2e asking dialog",
        &Helper {
            flags: &flags,
            takes_foreground: true,
            ..Helper::default()
        },
    );
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&d, &[&a])?;
        ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
        Ok(())
    })?;
    // The shell's uncloak of the owner moves nothing after that.
    thread::sleep(OBSERVE);
    in_front(&d, &[&a])?;
    let lines = log_lines().split_off(since);
    let count = |what: &str| lines.iter().filter(|l| l.starts_with(what)).count();
    ensure!(
        count("space shown ") == 1 && count("follow ") == 1,
        "not one switch: {lines:?}"
    );
    // Whether it was in front before or after it joined its owner's hidden space.
    note(lines.join(" | "));
    a.close();
    finish(&s)
}

/// A window with an owner on its screen is put back where it was: on a space of its own the shell would hide it.
pub fn maximized_owned_window_is_put_back(ctx: &Ctx) -> Result<(), String> {
    owned_put_back(ctx, &[])
}

/// The same with `WS_POPUP`.
pub fn maximized_owned_popup_is_put_back(ctx: &Ctx) -> Result<(), String> {
    owned_put_back(ctx, &["--popup"])
}

fn owned_put_back(ctx: &Ctx, style: &[&str]) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e owner");
    let device = primary_screen().device;
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let flags = [&["--owned-by", owner.as_str()], style].concat();
    let mut w = TestWindow::open_helper(
        "e2e owned",
        &Helper {
            flags: &flags,
            ..Helper::default()
        },
    );
    let old = w.frame();
    // The second time as well.
    for round in 1..=2 {
        w.activate();
        maximize_by_api(&w);
        let back = || {
            let skips = logged("skip", &log_id(&w));
            let ours = skips.iter().filter(|l| l.ends_with("reason=owner")).count();
            ensure!(ours == round, "not {round} `reason=owner`: {skips:?}");
            ensure!(
                !w.is_maximized() && w.frame() == old,
                "not back at {old:?}: {:?}",
                w.frame()
            );
            in_front(&w, &[])?;
            ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
            let strip = strip_of(&device);
            ensure!(
                strip
                    .as_ref()
                    .is_none_or(|strip| strip.spaces.iter().all(|&(_, full)| !full)),
                "a full-screen space: {strip:?}"
            );
            Ok(())
        };
        wait_for(TIMEOUT, back).map_err(|e| format!("round {round}: {e}"))?;
        // The shell hides an owned window with its owner within 5 s.
        thread::sleep(Duration::from_secs(8));
        back().map_err(|e| format!("round {round}, later: {e}"))?;
    }
    w.close();
    finish(&s)
}

/// Its app maximizes it after every put-back: put back [`FIGHT_TRIES`] times, then left maximized and shown.
pub fn owned_window_that_insists_stays_maximized(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e insists owner");
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e insists",
        &Helper {
            flags: &[
                "--owned-by",
                &owner,
                "--maximize-again-after-ms",
                "400",
                "--insist",
            ],
            ..Helper::default()
        },
    );
    w.activate();
    maximize_by_api(&w);
    let left = || {
        let skips = logged("skip", &log_id(&w));
        let (last, before) = skips.split_last().ok_or("no `skip` line")?;
        ensure!(
            last.ends_with("left maximized")
                && before.len() == FIGHT_TRIES as usize
                && before.iter().all(|l| l.ends_with("reason=owner")),
            "want {FIGHT_TRIES} put-backs, then left maximized: {skips:?}"
        );
        ensure!(w.is_maximized(), "it is not maximized");
        for x in [&w, &h] {
            ensure!(!is_cloaked(x.hwnd()), "{} is cloaked", named(x.hwnd()));
        }
        Ok(())
    };
    wait_for(TIMEOUT, left)?;
    holds(OBSERVE, left).map_err(|e| format!("later: {e}"))?;
    w.close();
    finish(&s)
}

/// The owner of a full screen on the left screen is moved there: the full screen ends, both visible, both at their sizes.
pub fn owner_moved_beside_its_full_screen_ends_it(ctx: &Ctx) -> Result<(), String> {
    owner_moved_beside(ctx, &[])
}

/// The same with `WS_POPUP`.
pub fn owner_moved_beside_its_full_screen_popup_ends_it(ctx: &Ctx) -> Result<(), String> {
    owner_moved_beside(ctx, &["--popup"])
}

fn owner_moved_beside(ctx: &Ctx, style: &[&str]) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e moved owner");
    let at = h.rect();
    let size = (at.right - at.left, at.bottom - at.top);
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let flags = [&["--owned-by", owner.as_str()], style].concat();
    let mut w = TestWindow::open_helper(
        "e2e owned left",
        &Helper {
            flags: &flags,
            ..Helper::default()
        },
    );
    let left = on_left_screen(&w)?;
    let old = w.frame();
    // Its full screen hidden behind home, then showing.
    for (round, home_shown) in [true, false].into_iter().enumerate() {
        let case = format!("home shown {home_shown}");
        w.activate();
        maximize_by_api(&w);
        // Again while its last `enter` line is still the first round's.
        wait_for(TIMEOUT, || shows(&left.device, full_screen(&w)?))
            .map_err(|e| format!("{case}: {e}"))?;
        if home_shown {
            move_to(centre(left.rect));
            win_ctrl(VK_LEFT);
            wait_for(TIMEOUT, || {
                ensure!(is_cloaked(w.hwnd()), "the full screen still shows");
                Ok(())
            })
            .map_err(|e| format!("{case}: {e}"))?;
        }
        h.place(left.rect.left + 40, left.rect.top + 40, size.0, size.1);
        let ended = || {
            let leaves = logged("leave", &log_id(&w));
            let ours = leaves.iter().filter(|l| l.contains("reason=owner")).count();
            ensure!(
                ours == round + 1,
                "not {} `reason=owner`: {leaves:?}",
                round + 1
            );
            ensure!(w.frame() == old, "not back at {old:?}: {:?}", w.frame());
            for x in [&w, &h] {
                ensure!(!is_cloaked(x.hwnd()), "{} is cloaked", named(x.hwnd()));
            }
            let strip = strip_of(&left.device);
            ensure!(
                strip.as_ref().is_some_and(|strip| strip.spaces.len() == 1),
                "not one space there: {strip:?}"
            );
            Ok(())
        };
        wait_for(TIMEOUT, ended).map_err(|e| format!("{case}: {e}"))?;
        // The shell hides an owned window with its owner within 5 s.
        thread::sleep(Duration::from_secs(8));
        ended().map_err(|e| format!("{case}, later: {e}"))?;
        h.place(at.left, at.top, size.0, size.1);
        thread::sleep(OBSERVE);
    }
    w.close();
    finish(&s)
}

/// The owner of a minimized full screen is moved to its screen: the full screen ends, still minimized, and restores to its old place.
pub fn owner_moved_beside_its_minimized_full_screen_leaves_it_minimized(
    ctx: &Ctx,
) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e moved owner");
    let at = h.rect();
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e owned minimized",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Helper::default()
        },
    );
    let left = on_left_screen(&w)?;
    let old = w.frame();
    w.activate();
    maximize_by_api(&w);
    full_screen(&w)?;
    w.minimize();
    ensure!(
        wait_until(TIMEOUT, || w.is_minimized()),
        "set-up: the window did not minimize"
    );
    h.place(
        left.rect.left + 40,
        left.rect.top + 40,
        at.right - at.left,
        at.bottom - at.top,
    );
    let ended = || {
        left_by(&log_id(&w), "owner")?;
        ensure!(w.is_minimized(), "the window is no longer minimized");
        Ok(())
    };
    wait_for(TIMEOUT, ended)?;
    holds(OBSERVE, ended).map_err(|e| format!("later: {e}"))?;
    w.restore();
    wait_for(TIMEOUT, || {
        ensure!(w.frame() == old, "not back at {old:?}: {:?}", w.frame());
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        Ok(())
    })
    .map_err(|e| format!("restored: {e}"))?;
    w.close();
    finish(&s)
}

/// An app's second window (owned, no `WS_POPUP`) goes to its main window's full screen and home with it, always visible.
pub fn second_window_goes_with_its_main_window(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e main window");
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut x = TestWindow::open_helper(
        "e2e second window",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Helper::default()
        },
    );
    x.place(500, 300, 360, 260);
    let old = (h.frame(), x.frame());
    let device = primary_screen().device;
    let visible = |at: SpaceNo| -> Result<(), String> {
        shows(&device, at)?;
        for w in [&h, &x] {
            ensure!(!is_cloaked(w.hwnd()), "{} is cloaked", named(w.hwnd()));
        }
        ensure!(
            x.frame() == old.1,
            "the second window moved: {:?}",
            x.frame()
        );
        // Mid-window, over the full screen.
        let at = centre(old.1);
        ensure!(
            window_at(at) == x.hwnd(),
            "the second window is not on top at {at:?}"
        );
        Ok(())
    };
    // The shell hides an owned window with its owner within 5 s.
    let stays = |at: SpaceNo, what: &str| {
        wait_for(TIMEOUT, || visible(at)).map_err(|e| format!("{what}: {e}"))?;
        thread::sleep(Duration::from_secs(8));
        visible(at).map_err(|e| format!("{what}, later: {e}"))
    };
    h.activate();
    maximize_by_api(&h);
    let space = full_screen(&h)?;
    let strip = strip_of(&device).ok_or("no strip")?;
    let home = strip.spaces.iter().find(|x| !x.1).ok_or("no home")?.0;
    stays(space, "full screen")?;
    ensure!(foreground() == h.hwnd(), "focus: {}", foreground_text());
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    // Win+Ctrl+Right is wingspan's only once home is shown.
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        for w in [&h, &x] {
            ensure!(is_cloaked(w.hwnd()), "{} is at home", named(w.hwnd()));
        }
        Ok(())
    })?;
    win_ctrl(VK_RIGHT);
    stays(space, "back")?;
    leave_by_api(&h);
    let line = left_full_screen(&h, old.0)?;
    note(line);
    stays(home, "home")?;
    // Closed while its main window is full screen: that one stays so.
    h.activate();
    maximize_by_api(&h);
    let space = full_screen(&h)?;
    x.close();
    thread::sleep(OBSERVE);
    shows(&device, space)?;
    in_front(&h, &[])?;
    leave_by_api(&h);
    left_full_screen(&h, old.0)?;
    finish(&s)
}

/// What wingspan logged of covers and put-backs the window's app undid.
fn undone_lines(w: &TestWindow) -> Vec<String> {
    let lines = logged("undone", &log_id(w));
    lines.iter().for_each(|l| note(l.clone()));
    lines
}

/// One such line, of an enter or a leave (`at`), ending in `did`.
fn undone_line(w: &TestWindow, at: &str, did: &str) -> Result<(), String> {
    let lines = undone_lines(w);
    ensure!(
        lines.len() == 1 && lines[0].contains(&format!(" at={at} ")) && lines[0].ends_with(did),
        "undone lines: {lines:?}, want one at={at}: {did}"
    );
    Ok(())
}

/// Its app is busy just as wingspan covers the screen with it: the cover lands late, once, and full screen stays.
fn busy_stays(w: &TestWindow) -> Result<SpaceNo, String> {
    maximize_by_api(w);
    wait_for(TIMEOUT, || {
        ensure!(w.was_busy(), "set-up: it was not busy at that point");
        Ok(())
    })?;
    // Past the time in which a full screen may still land.
    thread::sleep(Duration::from_secs(4));
    let space = full_screen(w).map_err(|e| {
        format!(
            "{e}; maximized {}, frame {:?}, leaves {:?}",
            w.is_maximized(),
            w.frame(),
            logged("leave", &log_id(w))
        )
    })?;
    let leaves = logged("leave", &log_id(w));
    ensure!(leaves.is_empty(), "the full screen ended: {leaves:?}");
    let again = undone_lines(w);
    ensure!(again.is_empty(), "placed a second time: {again:?}");
    Ok(space)
}

pub fn busy_in_restore_stays_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e busy",
        &Helper {
            flags: &["--busy-in", "restore"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    let space = busy_stays(&w)?;
    shows(&primary_screen().device, space)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    w.close();
    finish(&s)
}

/// The same for an owned window on the other screen.
pub fn owned_busy_window_stays_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e busy owner");
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e busy owned",
        &Helper {
            flags: &["--owned-by", &owner, "--busy-in", "restore"],
            ..Helper::default()
        },
    );
    let left = on_left_screen(&w)?;
    let space = busy_stays(&w)?;
    shows(&left.device, space)?;
    ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
    w.close();
    finish(&s)
}

/// Its app is busy in the maximize that ends its full screen: at its old place all the same.
pub fn busy_in_leave_goes_to_its_old_place(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e busy leave",
        &Helper {
            flags: &["--busy-in", "leave"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w)?;
    leave_by_api(&w);
    wait_for(TIMEOUT, || {
        ensure!(w.was_busy(), "set-up: it was not busy at that point");
        Ok(())
    })?;
    // Past the second look.
    thread::sleep(Duration::from_secs(4));
    ensure!(!w.is_maximized(), "the window is maximized");
    left_full_screen(&w, old)?;
    // An animated leave restores the window while its picture is up, so nothing is left to undo.
    if anim_lines().iter().all(|l| !l.contains(" what=leave ")) {
        undone_line(&w, "leave", "put back again")?;
    }
    w.close();
    finish(&s)
}

/// Its owner is a visible 0x0 window: as good as none, on no space and never cloaked.
pub fn empty_owner_is_no_owner(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut o = TestWindow::open_helper(
        "e2e empty owner",
        &Helper {
            flags: &["--empty"],
            // Nothing there to click.
            no_activate: true,
            ..Helper::default()
        },
    );
    ensure!(is_empty(o.hwnd()), "set-up: the owner is not empty");
    ensure!(
        is_window_visible(o.hwnd()),
        "set-up: the owner is not visible"
    );
    let owner = format!("{:#x}", o.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e of an empty owner",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Helper::default()
        },
    );
    let old = w.frame();
    let device = primary_screen().device;
    // The shell hides an owned window with its owner within 5 s.
    let stays = |at: SpaceNo, what: &str| {
        let visible = || {
            shows(&device, at)?;
            for x in [&w, &o] {
                ensure!(!is_cloaked(x.hwnd()), "{} is cloaked", named(x.hwnd()));
            }
            Ok(())
        };
        wait_for(TIMEOUT, visible).map_err(|e| format!("{what}: {e}"))?;
        thread::sleep(Duration::from_secs(8));
        visible().map_err(|e| format!("{what}, later: {e}"))
    };
    maximize_by_api(&w);
    let space = full_screen(&w)?;
    let strip = strip_of(&device).ok_or("no strip")?;
    let home = strip.spaces.iter().find(|x| !x.1).ok_or("no home")?.0;
    stays(space, "full screen")?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        ensure!(is_cloaked(w.hwnd()), "the window is at home");
        ensure!(!is_cloaked(o.hwnd()), "the empty owner is cloaked");
        Ok(())
    })?;
    win_ctrl(VK_RIGHT);
    stays(space, "back")?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    stays(home, "home")?;
    w.close();
    o.close();
    finish(&s)
}

/// Its app puts it back at its maximized rect `times` times: covered again each time, still full screen.
fn undone_stays(w: &TestWindow, times: usize) -> Result<SpaceNo, String> {
    maximize_by_api(w);
    // The tick wingspan's log starts at, as near as the lines seen soonest say, and the tick of each undo.
    let (mut start, mut undos) = (None::<u32>, Vec::new());
    wait_for(TIMEOUT, || {
        let log = log_text();
        let last = log.lines().last().and_then(|l| l.split_whitespace().next());
        // SAFETY: plain query.
        let now = unsafe { GetTickCount() };
        if let Some(ms) = last.and_then(|ms| ms.parse().ok()) {
            let from = now.wrapping_sub(ms);
            start = Some(start.map_or(from, |s| s.min(from)));
        }
        if w.undone() > undos.len() {
            undos.push(w.undone_at());
        }
        ensure!(
            w.undone() == times,
            "covers undone: {}, want {times}",
            w.undone()
        );
        Ok(())
    })?;
    thread::sleep(Duration::from_secs(4));
    let leaves = logged("leave", &log_id(w));
    ensure!(leaves.is_empty(), "the full screen ended: {leaves:?}");
    let space = full_screen(w)?;
    // Each undo is placed again by the title bar, or by the full screen before that has the window; one undone as the caption is hidden is covered by that move.
    let (again, placed) = (caption_lines(w, "again"), undone_lines(w));
    ensure!(
        placed.iter().all(|l| l.ends_with("placed again")),
        "undone lines: {placed:?}"
    );
    let count = again.len() + placed.len();
    ensure!(
        count + 1 >= times,
        "`caption again` lines {again:?} and undone lines {placed:?} for {times} undone"
    );
    // Harmless, but not explained yet: the times say which placement no undo asked for.
    if count > times {
        for at in &undos {
            let ms = at.wrapping_sub(start.unwrap_or_default());
            note(format!(
                "placed {count} times; undone by its app at about {ms}"
            ));
        }
        let id = log_id(w);
        let text = log_text();
        text.lines()
            .filter(|l| l.split(' ').any(|t| t == id))
            .for_each(|l| note(format!("log: {l}")));
    }
    Ok(space)
}

pub fn undone_cover_is_placed_again(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e undone",
        &Helper {
            flags: &["--undo-cover", "1"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    let space = undone_stays(&w, 1)?;
    shows(&primary_screen().device, space)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    w.close();
    finish(&s)
}

pub fn undone_cover_of_an_owned_window_is_placed_again(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e undone owner");
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e undone owned",
        &Helper {
            flags: &["--owned-by", &owner, "--undo-cover", "1"],
            ..Helper::default()
        },
    );
    let left = on_left_screen(&w)?;
    let space = undone_stays(&w, 1)?;
    shows(&left.device, space)?;
    ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
    w.close();
    finish(&s)
}

/// An app that undoes the second cover too: covered a third time, still full screen.
pub fn cover_undone_twice_stays_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e undone twice",
        &Helper {
            flags: &["--undo-cover", "2"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    let space = undone_stays(&w, 2)?;
    shows(&primary_screen().device, space)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    w.close();
    finish(&s)
}

/// An app that undoes every cover wins: the title bar gives up, full screen ends once, and the window stays visible.
pub fn cover_undone_every_time_ends_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e undone always",
        &Helper {
            flags: &["--undo-cover", "99"],
            ..Helper::default()
        },
    );
    let device = primary_screen().device;
    maximize_by_api(&w);
    let ended = || {
        let id = log_id(&w);
        let fights = caption_lines(&w, "uncover");
        ensure!(
            fights.len() == 1 && fights[0].contains(" reason=fights "),
            "`caption uncover` lines: {fights:?}, want one reason=fights"
        );
        let again = caption_lines(&w, "again");
        ensure!(
            again.len() == FIGHT_TRIES as usize,
            "want {FIGHT_TRIES} `caption again` lines: {again:?}"
        );
        let (enters, leaves) = (logged("enter", &id), logged("leave", &id));
        ensure!(enters.len() == 1, "enters: {enters:?}");
        ensure!(
            leaves.len() == 1 && leaves[0].contains("reason=moved"),
            "leaves: {leaves:?}"
        );
        ensure!(
            is_window_visible(w.hwnd()) && !is_cloaked(w.hwnd()),
            "the window is not visible"
        );
        ensure!(
            !w.is_maximized() && !covers(w.frame(), w.monitor()),
            "the window still covers its screen: {:?}",
            w.frame()
        );
        let strip = strip_of(&device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|strip| strip.spaces.iter().all(|&(_, full)| !full)),
            "a full-screen space: {strip:?}"
        );
        Ok(())
    };
    wait_for(TIMEOUT + PLACE_SETTLE * (FIGHT_TRIES + 1), ended)?;
    undone_lines(&w);
    // Nothing goes on between the two.
    let (times, frame) = (w.undone(), w.frame());
    holds(OBSERVE, || {
        ended()?;
        ensure!(
            w.undone() == times && w.frame() == frame,
            "it goes on: undone {} times, was {times}; frame {:?}, was {frame:?}",
            w.undone(),
            w.frame()
        );
        Ok(())
    })?;
    w.close();
    finish(&s)
}

/// An app that resizes its window right after the enter means it: full screen ends and its own size stands.
pub fn own_resize_right_after_enter_stands(ctx: &Ctx) -> Result<(), String> {
    own_resize_stands(App::start(&ctx.app))
}

/// The same while Mac-style's grow is still on screen.
pub fn own_resize_during_mac_enter_stands(ctx: &Ctx) -> Result<(), String> {
    own_resize_stands(App::start_with(&ctx.app, Some("animation = mac\n")))
}

fn own_resize_stands(_app: App) -> Result<(), String> {
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e resizes itself",
        &Helper {
            flags: &["--resize-after-ms", "300"],
            ..Helper::default()
        },
    );
    maximize_by_api(&w);
    wait_for(TIMEOUT, || {
        ensure!(w.resized(), "set-up: it never shrank itself");
        Ok(())
    })?;
    // Past every look wingspan still takes at a new full screen.
    thread::sleep(Duration::from_secs(4));
    let (enters, leaves) = (logged("enter", &log_id(&w)), logged("leave", &log_id(&w)));
    ensure!(
        enters.len() == 1 && leaves.len() == 1 && leaves[0].contains("reason=moved"),
        "enters: {enters:?}, leaves: {leaves:?}"
    );
    shrunk_to_800x600(&w)?;
    let undone = undone_lines(&w);
    ensure!(undone.is_empty(), "wingspan fought it: {undone:?}");
    w.close();
    finish(&s)
}

/// A window with a maximum size cannot cover its screen: no full screen for long, and it stays visible.
pub fn window_that_never_covers_is_let_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e small",
        &Helper {
            flags: &["--max-size", "700"],
            ..Helper::default()
        },
    );
    maximize_by_api(&w);
    wait_for(TIMEOUT, || {
        let (enters, leaves) = (logged("enter", &log_id(&w)), logged("leave", &log_id(&w)));
        ensure!(enters.len() == 1, "enters: {enters:?}");
        ensure!(
            leaves.len() == 1 && leaves[0].contains("reason=moved"),
            "leaves: {leaves:?}"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        let strip = strip_of(&primary_screen().device).ok_or("no strip")?;
        ensure!(
            strip.spaces.len() == 1,
            "a full-screen space is left: {strip:?}"
        );
        Ok(())
    })?;
    w.close();
    finish(&s)
}

/// An owned window without `WS_POPUP` on the left screen goes full screen there, not on its owner's screen.
pub fn owned_window_full_screen_on_its_own_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e owner right");
    let device = primary_screen().device;
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let mut w = TestWindow::open_helper(
        "e2e owned left",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Helper::default()
        },
    );
    let left = on_left_screen(&w)?;
    maximize_by_api(&w);
    let space = full_screen(&w)?;
    shows(&left.device, space)?;
    let right = strip_of(&device);
    ensure!(
        right
            .as_ref()
            .is_none_or(|strip| strip.spaces.iter().all(|&(_, full)| !full)),
        "its owner's screen has a full-screen space: {right:?}"
    );
    ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
    w.close();
    finish(&s)
}

/// A log line `line` came after the first `since` lines.
fn logged_since(since: usize, line: &str) -> Result<(), String> {
    let lines = log_lines();
    ensure!(
        lines
            .get(since..)
            .unwrap_or_default()
            .iter()
            .any(|l| l == line),
        "no {line:?} line: {:?}",
        lines.get(since..).unwrap_or_default()
    );
    Ok(())
}

/// Ruling 8: on another Windows desktop wingspan is away: a maximize stays one, the keys reach Windows.
pub fn windows_desktop_away(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let primary = primary_screen();
    let h = TestWindow::open("e2e away home");
    let mut a = TestWindow::open("e2e away A");
    let old = a.frame();
    let (device, _, space) = home_and_full(&h, &a)?;
    let other = new_desktop()?;
    let since = log_lines().len();
    go_to(other);
    let mut w = TestWindow::open("e2e away W");
    ensure!(
        desktop_of(w.hwnd()) == Some(other),
        "set-up: W did not open on the other desktop"
    );
    wait_for(TIMEOUT, || {
        logged_since(since, "away: on another Windows desktop")
    })?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    let id = log_id(&w);
    maximize_by_api(&w);
    holds(OBSERVE, || {
        ensure!(w.is_maximized(), "W is not maximized");
        ensure!(!is_cloaked(w.hwnd()), "W is cloaked");
        ensure!(
            current() == other,
            "the other desktop is no longer on screen"
        );
        let enters = enter_lines(&id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        Ok(())
    })
    .map_err(|e| format!("maximized on the other desktop: {e}"))?;

    let since = log_lines().len();
    move_to(centre(primary.rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(
            current() == s.desktop,
            "Windows did not switch back to the first desktop"
        );
        logged_since(since, "away: back")
    })
    .map_err(|e| format!("Win+Ctrl+Left on the other desktop: {e}"))?;
    let taken: Vec<String> = log_lines()
        .get(since..)
        .unwrap_or_default()
        .iter()
        .filter(|l| l.starts_with("keys: ") && !l.starts_with("keys: hook"))
        .cloned()
        .collect();
    ensure!(taken.is_empty(), "wingspan took the keys: {taken:?}");
    wait_for(TIMEOUT, || {
        shows(&device, space)?;
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(hidden_by_shell(h.hwnd()), "the home window is not cloaked");
        Ok(())
    })
    .map_err(|e| format!("back on the first desktop: {e}"))?;
    w.close();
    // Gone first: the leave's checks want one Windows desktop.
    winvd::remove_desktop(other, s.desktop)
        .map_err(|e| format!("remove the other desktop: {e:?}"))?;
    leave_by_api(&a);
    left_full_screen(&a, old).map_err(|e| format!("A left: {e}"))?;
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("A maximized again: {e}"))?;
    a.close();
    finish(&s)
}

/// Minimized, and wingspan has seen to it: `space` is shown with `home` on it, and stays.
fn minimized_shows(
    w: &TestWindow,
    device: &str,
    space: SpaceNo,
    home: &TestWindow,
) -> Result<(), String> {
    let there = || {
        ensure!(w.is_minimized(), "{} is not minimized", w.title());
        shows(device, space)?;
        ensure!(!is_cloaked(home.hwnd()), "{} is hidden", home.title());
        Ok(())
    };
    wait_for(TIMEOUT, there)
        .and_then(|()| holds(OBSERVE, there))
        .map_err(|e| format!("{} minimized: {e}", w.title()))
}

/// Full screen again on `space` after a minimize, then left for `old`.
fn back_then_left(
    w: &TestWindow,
    device: &str,
    space: SpaceNo,
    old: RECT,
    still_hidden: &[&TestWindow],
) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(!w.is_minimized(), "{} is still minimized", w.title());
        shows(device, space)?;
        ensure!(
            covers(w.frame(), w.monitor()),
            "{} is at {:?}, not full screen",
            w.title(),
            w.frame()
        );
        Ok(())
    })?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    leave_by_api(w);
    left_full_screen_except(w, old, still_hidden)
        .map(|_| ())
        .map_err(|e| format!("{} left: {e}", w.title()))
}

/// B went full screen out of A's space: with A minimized, B's minimize and B's leave go home, past A's empty space.
pub fn way_home_passes_a_minimized_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e passed home");
    let a = TestWindow::open("e2e passed A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    // A dialog's frame: it opens on A's space and stays there.
    let b = TestWindow::open_dialog("e2e passed B");
    let b_old = b.frame();
    maximize_by_api(&b);
    let of_b = full_screen(&b)?;
    b.minimize();
    minimized_shows(&b, &device, of_a, &a).map_err(|e| format!("A not minimized: {e}"))?;
    a.minimize();
    minimized_shows(&a, &device, home, &h)?;
    b.restore();
    wait_for(TIMEOUT, || {
        ensure!(!b.is_minimized(), "B is still minimized");
        shows(&device, of_b)
    })?;
    b.minimize();
    minimized_shows(&b, &device, home, &h)?;
    b.restore();
    back_then_left(&b, &device, of_b, b_old, &[&a])?;
    shows(&device, home).map_err(|e| format!("B left: {e}"))?;
    a.restore();
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// A window on a minimized full screen's space, picked: that space comes back with its full screen, behind the one picked.
pub fn window_picked_beside_a_minimized_full_screen_brings_it_back(
    ctx: &Ctx,
) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e woken home");
    let a = TestWindow::open("e2e woken A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    let g = TestWindow::open_dialog("e2e woken guest");
    ensure!(
        !is_cloaked(g.hwnd()),
        "set-up: the guest is not on A's space"
    );
    a.minimize();
    minimized_shows(&a, &device, home, &h)?;
    ensure!(hidden_by_shell(g.hwnd()), "the guest is still shown");
    g.activate_hidden();
    let back = || {
        shows(&device, of_a)?;
        ensure!(!a.is_minimized(), "A is still minimized");
        in_front(&g, &[&h])?;
        ensure!(
            window_at(g.client_middle()) == g.hwnd(),
            "something covers the guest"
        );
        Ok(())
    };
    wait_for(TIMEOUT, back)
        .and_then(|()| holds(OBSERVE, back))
        .map_err(|e| format!("the guest picked: {e}"))?;
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// As [`window_picked_beside_a_minimized_full_screen_brings_it_back`], the full screen's app busy for a while: it covers its screen again, still behind the window picked.
pub fn slow_full_screen_comes_back_behind_the_window_picked(ctx: &Ctx) -> Result<(), String> {
    /// It must answer well after wingspan asked it back, but before its space is left again after a second.
    const LATE: Duration = Duration::from_millis(400);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut busy = Duration::from_millis(700);
    let late = set_up_tries_n(&s, 8, || {
        let h = TestWindow::open("e2e slow home");
        let a = TestWindow::open("e2e slow A");
        let old = a.frame();
        let (device, home, of_a) = home_and_full(&h, &a)?;
        let g = TestWindow::open_dialog("e2e slow guest");
        ensure!(
            !is_cloaked(g.hwnd()),
            "set-up: the guest is not on A's space"
        );
        a.minimize();
        minimized_shows(&a, &device, home, &h)?;
        let left = format!("minimized {}", log_id(&a));
        let lefts = || log_lines().iter().filter(|l| l.starts_with(&left)).count();
        let before = lefts();
        a.freeze(busy);
        g.activate_hidden();
        wait_for(TIMEOUT, || shows(&device, of_a))?;
        let asked = Instant::now();
        wait_until(TIMEOUT, || !a.frozen());
        let late = asked.elapsed();
        if late < LATE {
            busy += LATE - late;
            return Ok(Err(format!("A answered {} ms after", late.as_millis())));
        }
        let back = || {
            shows(&device, of_a)?;
            ensure!(!a.is_minimized(), "A is still minimized");
            ensure!(
                covers(a.frame(), a.monitor()),
                "A is at {:?}, not over its whole screen",
                a.frame()
            );
            in_front(&g, &[&h])?;
            ensure!(
                window_at(g.client_middle()) == g.hwnd(),
                "something covers the guest"
            );
            Ok(())
        };
        let there = wait_for(TIMEOUT, back).and_then(|()| holds(OBSERVE, back));
        if lefts() > before {
            return Ok(Err(format!(
                "A took {} ms: its space was left again",
                late.as_millis()
            )));
        }
        there.map_err(|e| format!("A answered {} ms after: {e}", late.as_millis()))?;
        back_then_left(&a, &device, of_a, old, &[])?;
        Ok(Ok(late))
    })?;
    note(format!("A answered {} ms after", late.as_millis()));
    finish(&s)
}

/// An always-on-top window beside a full screen: away and back by the keys, the one used last has the focus, whichever it was.
pub fn pinned_window_takes_no_focus_at_a_switch(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e pinned home");
    let a = TestWindow::open("e2e pinned A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    // A dialog's frame: it opens on A's space and stays there.
    let p = TestWindow::open_dialog("e2e pinned P");
    ensure!(!is_cloaked(p.hwnd()), "set-up: P is not on A's space");
    p.pin();
    // First P as it opened, in front with no click.
    for typed in [&p, &a, &p] {
        if foreground() != typed.hwnd() {
            typed.activate();
        }
        wait_for(TIMEOUT, || in_front(typed, &[&h])).map_err(|e| format!("set-up: {e}"))?;
        move_to(centre(a.work_area()));
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || {
            shows(&device, home)?;
            in_front(&h, &[&a, &p])
        })
        .map_err(|e| format!("away from {}: {e}", typed.title()))?;
        win_ctrl(VK_RIGHT);
        let back = || {
            shows(&device, of_a)?;
            in_front(typed, &[&h])?;
            ensure!(
                window_at(p.client_middle()) == p.hwnd(),
                "something covers P, which is always on top"
            );
            Ok(())
        };
        wait_for(TIMEOUT, back)
            .and_then(|()| holds(OBSERVE, back))
            .map_err(|e| format!("back to {}: {e}", typed.title()))?;
    }
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// Minimized while the user is on another Windows desktop: on the way back its space gives way to home.
pub fn minimized_while_away_shows_home_on_return(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e slept home");
    let a = TestWindow::open("e2e slept A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    let other = new_desktop()?;
    let since = log_lines().len();
    go_to(other);
    // In front there, so A's minimize activates nothing on the first desktop.
    let mut w = TestWindow::open("e2e slept W");
    wait_for(TIMEOUT, || {
        logged_since(since, "away: on another Windows desktop")
    })?;
    a.minimize();
    ensure!(
        wait_until(TIMEOUT, || a.is_minimized()),
        "set-up: A did not minimize"
    );
    let since = log_lines().len();
    go_to(s.desktop);
    wait_for(TIMEOUT, || logged_since(since, "away: back"))?;
    minimized_shows(&a, &device, home, &h)?;
    w.close();
    // Gone first: the leave's checks want one Windows desktop.
    winvd::remove_desktop(other, s.desktop)
        .map_err(|e| format!("remove the other desktop: {e:?}"))?;
    a.restore();
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// Notes, not judged, what Windows says in which order when a full screen is minimized beside the user's window on the left screen: first by its program, once it lost the focus, then by its button.
pub fn minimize_and_foreground_order(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (b, _) = open_on_left_screen("e2e order B")?;
    let h = TestWindow::open("e2e order H");
    let a = TestWindow::open("e2e order A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    for by in ["its program", "its button"] {
        let events = WinEvents::start()?;
        let since = Instant::now();
        b.activate();
        ensure!(
            wait_until(TIMEOUT, || foreground() == b.hwnd()),
            "set-up: B is not in front (foreground: {})",
            foreground_text()
        );
        if by == "its button" {
            click_at(a.minimize_button());
        } else {
            a.show(SW_MINIMIZE);
        }
        let shown = minimized_shows(&a, &device, home, &h);
        let seen: Vec<_> = events
            .since(since)
            .into_iter()
            .filter(|e| [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZESTART].contains(&e.kind))
            .collect();
        drop(events);
        let who = |hwnd: isize| match [("A", &a), ("B", &b), ("H", &h)]
            .iter()
            .find(|(_, w)| w.hwnd().0 as isize == hwnd)
        {
            Some((name, _)) => (*name).to_owned(),
            None => describe(HWND(hwnd as *mut _)),
        };
        let order: Vec<String> = seen
            .iter()
            .map(|e| {
                let what = if e.kind == EVENT_SYSTEM_FOREGROUND {
                    "foreground"
                } else {
                    "minimize"
                };
                let at = e.at.duration_since(since).as_millis();
                format!("+{at} ms {what} {}", who(e.hwnd))
            })
            .collect();
        note(format!(
            "minimized by {by}: {order:?}; in front at the end: {}",
            who(foreground().0 as isize)
        ));
        shown?;
        ensure!(
            seen.iter()
                .any(|e| e.kind == EVENT_SYSTEM_MINIMIZESTART && e.hwnd == a.hwnd().0 as isize),
            "set-up: no EVENT_SYSTEM_MINIMIZESTART for A"
        );
        a.restore();
        wait_for(TIMEOUT, || {
            ensure!(!a.is_minimized(), "A is still minimized");
            shows(&device, of_a)
        })?;
    }
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// The keys go to a minimized full screen whose app hangs: its empty space is left again, and shown once the app answers.
pub fn hung_minimized_full_screen_is_left_again(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e hung home");
    let a = TestWindow::open("e2e hung A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    a.minimize();
    minimized_shows(&a, &device, home, &h)?;
    a.freeze(patient(TIMEOUT) * 2);
    move_to(centre(a.work_area()));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || shows(&device, of_a)).map_err(|e| format!("by the keys: {e}"))?;
    wait_for(TIMEOUT, || shows(&device, home)).map_err(|e| format!("A still hangs: {e}"))?;
    ensure!(a.frozen(), "set-up: A answered before home was shown again");
    ensure!(
        wait_until(TIMEOUT * 3, || !a.frozen() && !a.is_minimized()),
        "A did not come back from minimized once it answered"
    );
    if is_cloaked(a.hwnd()) {
        // Restored behind: picked, as from the taskbar.
        a.activate_hidden();
    }
    back_then_left(&a, &device, of_a, old, &[])?;
    finish(&s)
}

/// A window wingspan hid, moved to another Windows desktop, is let go there: shown on it, no longer wingspan's.
pub fn window_moved_to_other_desktop_is_shown(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut b = TestWindow::open("e2e moved B");
    let mut a = TestWindow::open("e2e moved A");
    let (device, _, space) = home_and_full(&b, &a)?;
    let other = new_desktop()?;
    winvd::move_window_to_desktop(other, &b.hwnd())
        .map_err(|e| format!("set-up: move B: {e:?}"))?;
    ensure!(
        wait_until(TIMEOUT, || desktop_of(b.hwnd()) == Some(other)),
        "set-up: B did not move to the other desktop"
    );
    let id = log_id(&b);
    let forgot = |line: &String| line.starts_with("away: forgot ") && field_is(line, &id);
    go_to(other);
    let line = wait_for(TIMEOUT, || {
        ensure!(
            !is_cloaked(b.hwnd()) && b.is_visible(),
            "B does not show on the desktop it was moved to"
        );
        log_lines()
            .into_iter()
            .find(forgot)
            .ok_or_else(|| format!("no `away: forgot {id} …` line"))
    })
    .map_err(|e| format!("on the other desktop: {e}"))?;
    let since = log_lines().len();
    go_to(s.desktop);
    wait_for(TIMEOUT, || {
        logged_since(since, "away: back")?;
        shows(&device, space)?;
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        ensure!(
            hidden_by_shell(b.hwnd()),
            "B shows on the first desktop, not on its own"
        );
        let listed = journal();
        ensure!(
            !listed.iter().any(|e| e.hwnd == b.hwnd().0 as isize),
            "the journal still lists B: {listed:?}"
        );
        Ok(())
    })
    .map_err(|e| format!("back on the first desktop: {e}"))?;
    note(line);
    b.close();
    a.close();
    winvd::remove_desktop(other, s.desktop)
        .map_err(|e| format!("remove the other desktop: {e:?}"))?;
    finish(&s)
}

/// The line names the window logged as `id` (a word of its own).
fn field_is(line: &str, id: &str) -> bool {
    line.split(' ').any(|t| t == id)
}
