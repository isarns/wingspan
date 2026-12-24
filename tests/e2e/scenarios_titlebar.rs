//! M11: a full-screen window's system title bar hidden above its screen, by M8's full screen.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_F, VK_LEFT, VK_LSHIFT, VK_LWIN, VK_M, VK_MENU, VK_RETURN,
    VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetMenuBarInfo, GetMenuState, GetSystemMetrics, GetWindowRect, IsWindowVisible,
    MENUBARINFO, MF_BYPOSITION, MF_HILITE, OBJID_MENU, SM_CYCAPTION, SM_CYMENU, SW_RESTORE,
    SW_SHOWNOACTIVATE, SetCursorPos,
};
use windows::core::{PCWSTR, w};
use wingspan::decide::{FIGHT_TRIES, FILL_SETTLE, HIDE_DELAY, PLACE_SETTLE, REVEAL_DWELL, SLIDE};
use wingspan::watch::RESTORE_SETTLE;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::WindowsAnimation;
use crate::scenarios_apps::{CHROME, CONSOLE, WPF, click_maximize_spot, open};
use crate::scenarios_core::{maximize_by_api, restore_by_api};
use crate::scenarios_life::{
    QUIT_WITHIN, journal_shown, keeper_started, lines_starting, maximized_back, shown_maximized,
};
use crate::scenarios_tray::{open_menu, shown_menu};
use crate::windows::*;

/// The screen left of the primary one, and the primary one.
fn both_screens() -> Result<(RECT, RECT), String> {
    let left = left_screen().ok_or("set-up: no screen left of the primary")?;
    Ok((left.rect, primary_screen().rect))
}

/// Full screen by its maximize button (M8), then hidden; the caption's height, measured before.
fn hide_caption(w: &TestWindow) -> Result<i32, String> {
    let height = w.client_on_screen().top - w.frame().top;
    w.click_maximize_button();
    full_screen(w).map_err(|e| format!("full screen: {e}"))?;
    wait_for(TIMEOUT, || hidden(w, height))?;
    Ok(height)
}

/// Full screen by a program: Windows finds no maximize button on an own title bar.
fn full_screen_by_api(w: &TestWindow) -> Result<(), String> {
    maximize_by_api(w);
    full_screen(w)
        .map(|_| ())
        .map_err(|e| format!("full screen: {e}"))
}

/// The client, with any scroll bars of its frame, is the screen exactly, the caption's `height` rows above it, the window normal.
pub(crate) fn hidden(w: &TestWindow, height: i32) -> Result<(), String> {
    let (client, monitor, frame) = (w.client_on_screen(), w.monitor(), w.frame());
    let bars = w.scroll_bars();
    let inside = bars.iter().fold(client, |all, bar| RECT {
        left: all.left.min(bar.left),
        top: all.top.min(bar.top),
        right: all.right.max(bar.right),
        bottom: all.bottom.max(bar.bottom),
    });
    ensure!(
        inside == monitor,
        "the client is at {client:?}, its scroll bars at {bars:?}, want its screen {monitor:?}"
    );
    ensure!(
        frame.top == monitor.top - height,
        "the frame's top is at {}, want {} ({height} px above the screen)",
        frame.top,
        monitor.top - height
    );
    ensure!(!w.is_maximized(), "the window is maximized");
    ensure!(w.is_visible(), "the window is not visible");
    Ok(())
}

/// The window's `caption <what> …` lines.
pub fn caption_lines(w: &TestWindow, what: &str) -> Vec<String> {
    logged("caption", &log_id(w))
        .into_iter()
        .filter(|l| l.split(' ').nth(1) == Some(what))
        .collect()
}

/// The line has the word `word`.
fn has(line: &str, word: &str) -> bool {
    line.split(' ').any(|t| t == word)
}

/// A `caption <what> … <word>` line about the window.
fn caption_line(w: &TestWindow, what: &str, word: &str) -> Result<(), String> {
    let lines = caption_lines(w, what);
    ensure!(
        lines.iter().any(|l| has(l, word)),
        "no `caption {what} … {word}` line: {:?}",
        logged("caption", &log_id(w))
    );
    Ok(())
}

/// Let go at M8's leave: by its hook, or seen maximized by the title bar first (the same event, either order).
fn let_go_at_leave(w: &TestWindow) -> Result<(), String> {
    let forget = caption_lines(w, "letgo")
        .iter()
        .any(|l| has(l, "reason=forget"));
    let maximized = caption_lines(w, "uncover")
        .iter()
        .any(|l| has(l, "reason=maximized"));
    ensure!(
        forget || maximized,
        "neither `caption letgo … reason=forget` nor `caption uncover … reason=maximized`: {:?}",
        logged("caption", &log_id(w))
    );
    Ok(())
}

/// The frame's top is at or below its screen's top: the caption is on screen.
fn caption_on_screen(w: &TestWindow) -> Result<(), String> {
    let (frame, monitor) = (w.frame(), w.monitor());
    ensure!(
        frame.top >= monitor.top,
        "the frame's top is at {}, above the screen's top {} (frame {frame:?}, window {:?})",
        frame.top,
        monitor.top,
        w.rect()
    );
    Ok(())
}

fn helper(title: &str, flag: &str) -> TestWindow {
    TestWindow::open_helper(
        title,
        &Helper {
            flags: &[flag],
            ..Helper::default()
        },
    )
}

/// The client becomes the screen exactly, though that makes the window taller than the screen.
pub fn titlebar_conceals_system_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar conceal");
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    let height = hide_caption(&w)?;
    // SAFETY: plain query.
    let min = unsafe { GetSystemMetrics(SM_CYCAPTION) };
    ensure!(
        height >= min,
        "the caption was {height} px, want at least SM_CYCAPTION ({min})"
    );
    let want = format!("height={height}");
    wait_for(TIMEOUT, || caption_line(&w, "conceal", &want))?;
    let lines = caption_lines(&w, "conceal");
    ensure!(
        lines.len() == 1,
        "want one `caption conceal … {want}` line: {lines:?}"
    );
    // While the enter's picture is still over it: gone after that, the whole window jumps up in sight.
    let id = log_id(&w);
    let at = |start: &str| {
        let start = format!("{start} {id} ");
        log_lines().iter().position(|l| l.starts_with(&start))
    };
    if at("anim: asked").is_some() {
        let over = wait_for(TIMEOUT, || {
            at("anim: enter done").ok_or_else(|| "the enter's animation is not over".to_owned())
        })?;
        ensure!(
            at("caption conceal").is_some_and(|hid| hid < over),
            "the title bar went after the enter's animation: {:?}",
            &log_lines()[over.saturating_sub(5)..]
        );
    }
    ensure!(
        foreground() == w.hwnd(),
        "the window lost the foreground (foreground: {})",
        foreground_text()
    );
    holds(OBSERVE, || hidden(&w, height))?;
    w.close();
    finish(&s)
}

/// M8's full screen hides the caption once it has placed the window, which stays on a space of its own.
pub fn titlebar_fullscreen_hides_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let home = TestWindow::open("e2e titlebar home");
    let mut w = TestWindow::open("e2e titlebar full screen");
    let id = log_id(&w);
    let height = hide_caption(&w)?;
    let space = entered_space(&id)?;
    holds(OBSERVE, || {
        hidden(&w, height)?;
        ensure!(
            hidden_by_shell(home.hwnd()),
            "the home window is shown beside it"
        );
        let strip = strip_of(&dev);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.shown == space && x.spaces.contains(&(space, true))),
            "the last `spaces: {dev}` line says {strip:?}, want its full-screen space {space} shown"
        );
        let leaves = leave_lines(&id);
        ensure!(leaves.is_empty(), "wingspan left full screen: {leaves:?}");
        Ok(())
    })?;
    // R4: measured once M8's placement had landed: after the enter, and once.
    let conceals = caption_lines(&w, "conceal");
    ensure!(
        conceals.len() == 1,
        "want one `caption conceal` line: {conceals:?}"
    );
    let (entered, concealed) = (logged_at("enter", &id), logged_at("caption", &id));
    ensure!(
        entered.zip(concealed).is_some_and(|(e, c)| e <= c),
        "the caption was hidden before the enter (enter at {entered:?} ms, first caption line at {concealed:?} ms)"
    );
    w.close();
    finish(&s)
}

/// A classic menu bar lies inside the caption's height and goes above the screen with it.
pub fn titlebar_conceals_menu_bar_too(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = helper("e2e titlebar menu", "--menu");
    let height = hide_caption(&w)?;
    // SAFETY: plain queries.
    let (caption, menu) = unsafe { (GetSystemMetrics(SM_CYCAPTION), GetSystemMetrics(SM_CYMENU)) };
    ensure!(
        height >= caption + menu - 1,
        "the caption was {height} px, want at least SM_CYCAPTION + SM_CYMENU - 1 ({})",
        caption + menu - 1
    );
    let mut bar = MENUBARINFO {
        cbSize: size_of::<MENUBARINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `bar` outlives it.
    unsafe { GetMenuBarInfo(w.hwnd(), OBJID_MENU, 0, &mut bar) }
        .map_err(|e| format!("GetMenuBarInfo: {e}"))?;
    let top = w.monitor().top;
    ensure!(
        bar.rcBar.bottom <= top,
        "the menu bar is at {:?}, want it above the screen's top {top}",
        bar.rcBar
    );
    w.close();
    finish(&s)
}

/// An app that draws its own title bar keeps it on screen; only its borders go past the edges.
pub fn titlebar_own_title_bar_stays(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = helper("e2e titlebar own", "--own-caption");
    full_screen_by_api(&w)?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "conceal", "own")?;
        let (client, monitor) = (w.client_on_screen(), w.monitor());
        ensure!(
            client == monitor,
            "the client is at {client:?}, want its screen {monitor:?}"
        );
        Ok(())
    })?;
    let (frame, monitor) = (w.frame(), w.monitor());
    ensure!(
        frame.top >= monitor.top - 1,
        "the frame's top is at {}, want at most a pixel above the screen's top {}",
        frame.top,
        monitor.top
    );
    w.close();
    finish(&s)
}

/// Chrome keeps its tabs and toolbar on screen in full screen, and the top edge leaves it alone (R3).
pub fn titlebar_fullscreen_chrome_keeps_strip(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let _park = Park;
    let s = Start::now();
    let (w, closes) = open(&CHROME)?;
    // Past the double-click time of `open`'s click.
    thread::sleep(Duration::from_millis(600));
    click_maximize_spot(&w);
    full_screen(&w).map_err(|e| format!("after the maximize button: {e}"))?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "conceal", "own")?;
        let (client, monitor) = (w.client_on_screen(), w.monitor());
        ensure!(
            client == monitor,
            "the client is at {client:?}, want its screen {monitor:?}"
        );
        Ok(())
    })?;
    let (frame, monitor) = (w.frame(), w.monitor());
    ensure!(
        frame.top >= monitor.top - 1,
        "the frame's top is at {}, want at most a pixel above the screen's top {}",
        frame.top,
        monitor.top
    );
    let before = w.rect();
    move_to(top_of(&w));
    holds(Duration::from_secs(1), || {
        let at = w.rect();
        ensure!(at == before, "the window moved to {at:?} from {before:?}");
        none_of(&w, &["reveal"])
    })?;
    drop(closes);
    finish(&s)
}

/// WPF lays its content out no taller than Windows' largest window, which a hidden caption goes past: it still reaches the screen's bottom.
pub fn titlebar_wpf_window_fills_its_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, closes) = open(&WPF)?;
    // Past the double-click time of `open`'s click.
    thread::sleep(Duration::from_millis(600));
    hide_caption(&w)?;
    let monitor = w.monitor();
    let bottom = POINT {
        x: (monitor.left + monitor.right) / 2,
        y: monitor.bottom - 1,
    };
    let filled = || {
        let colour = colour_at(bottom);
        ensure!(
            colour == 0x00_FF00,
            "the screen's last row is {colour:06x}, want the window's 00ff00"
        );
        Ok(())
    };
    wait_for(TIMEOUT, filled)?;
    holds(OBSERVE, filled)?;
    drop(closes);
    finish(&s)
}

/// On the left screen, through its full screen there: the client is that screen; the primary screen's window stays.
pub fn titlebar_fullscreen_left_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (left_screen, primary_screen) = both_screens()?;
    let primary = TestWindow::open("e2e titlebar left screen primary");
    let mut w = TestWindow::open("e2e titlebar left screen");
    w.place(-900, 100, 700, 500);
    let monitor = w.monitor();
    ensure!(
        monitor == left_screen && primary.monitor() == primary_screen,
        "set-up: the windows are on {monitor:?} and {:?}, want {left_screen:?} and {primary_screen:?}",
        primary.monitor()
    );
    hide_caption(&w)?;
    let client = w.client_on_screen();
    ensure!(
        client == left_screen,
        "the client is at {client:?}, want {left_screen:?}"
    );
    ensure!(
        !is_cloaked(primary.hwnd()),
        "the primary screen's window is cloaked"
    );
    w.close();
    finish(&s)
}

/// A scroll bar of the window's own frame stays on its screen, whichever screen is beside it, and may come and go.
pub fn titlebar_scroll_bars_stay_on_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (left_screen, primary) = both_screens()?;
    // Each on the screen whose neighbour is on the bar's side.
    for (side, screen) in [("right", left_screen), ("left", primary)] {
        let mut w = TestWindow::open_helper(
            "e2e titlebar scroll bars",
            &Helper {
                flags: &["--scroll-bars", side],
                ..Helper::default()
            },
        );
        w.place(screen.left + 100, 100, 700, 500);
        // More often than a window may put itself back (R7).
        bars_stay(&w, 2, FIGHT_TRIES + 1, |on| w.show_scroll_bars(on))
            .and_then(|()| none_of(&w, &["again", "uncover"]))
            .map_err(|e| format!("the vertical bar on the {side}: {e}"))?;
        w.close();
    }
    let (w, closes) = open(&CONSOLE)?;
    w.place(left_screen.left + 100, 100, 780, 520);
    // No bar while there are no lines above the shown ones; as it comes back, the console widens itself by it.
    bars_stay(&w, 1, 1, |on| {
        let lines = if on {
            "3000"
        } else {
            "[Console]::WindowHeight"
        };
        type_text(&format!(
            "powershell -NoProfile -Command [Console]::BufferHeight={lines}\r"
        ));
    })
    .map_err(|e| format!("the console: {e}"))?;
    drop(closes);
    finish(&s)
}

/// Its `count` scroll bars stay on its screen in full screen, gone and back `times` times.
fn bars_stay(w: &TestWindow, count: usize, times: u32, show: impl Fn(bool)) -> Result<(), String> {
    let bars = |want: usize| {
        let bars = w.scroll_bars();
        ensure!(
            bars.len() == want,
            "set-up: its scroll bars are {bars:?}, want {want}"
        );
        Ok(())
    };
    bars(count)?;
    let height = hide_caption(w)?;
    for on in [false, true].repeat(times as usize) {
        show(on);
        wait_for(TIMEOUT * 4, || {
            bars(if on { count } else { 0 })?;
            hidden(w, height)
        })
        .and_then(|()| holds(PLACE_SETTLE * 2, || hidden(w, height)))
        .map_err(|e| format!("scroll bars shown {on}: {e}"))?;
    }
    Ok(())
}

/// M8's leave while the caption is hidden: back exactly where it was, the caption's journal gone.
pub fn titlebar_leave_while_hidden_is_back_exactly(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar leave hidden");
    let (before, old) = (w.rect(), w.frame());
    hide_caption(&w)?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    settles(|| {
        at(&w, before)?;
        caption_on_screen(&w)
    })?;
    let_go_at_leave(&w)?;
    no_journal(&journal)?;
    finish(&s)
}

/// M8's leave by the maximize button of the revealed caption: back exactly where it was (M7), no journal.
pub fn titlebar_fullscreen_leave_is_back_exactly(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let _park = Park;
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar leave revealed");
    let (before, old) = (w.rect(), w.frame());
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    click_at(w.maximize_button());
    left_full_screen(&w, old).map_err(|e| format!("after the maximize button: {e}"))?;
    settles(|| at(&w, before))?;
    let_go_at_leave(&w)?;
    no_journal(&journal)?;
    finish(&s)
}

/// R7: an app that puts itself back 3 times keeps its caption for the rest of that full screen.
pub fn titlebar_fight_leaves_caption_visible(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = helper("e2e titlebar fight", "--keep-on-screen");
    let id = log_id(&w);
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("full screen: {e}"))?;
    let fights = TIMEOUT + PLACE_SETTLE * (FIGHT_TRIES + 1);
    wait_for(fights, || caption_line(&w, "uncover", "reason=fights"))?;
    let again = caption_lines(&w, "again");
    ensure!(
        again.len() <= FIGHT_TRIES as usize,
        "want at most {FIGHT_TRIES} `caption again` lines: {again:?}"
    );
    // M8 settles a full screen once: nothing hides it again, and it stays full screen.
    holds(OBSERVE, || {
        caption_on_screen(&w)?;
        let conceals = caption_lines(&w, "conceal");
        ensure!(
            conceals.len() == 1,
            "want one `caption conceal` line: {conceals:?}"
        );
        let leaves = leave_lines(&id);
        ensure!(leaves.is_empty(), "wingspan left full screen: {leaves:?}");
        Ok(())
    })?;
    w.close();
    finish(&s)
}

/// Review Focus 1: Windows' own re-arrange is the user's, never an app fighting back; M8 then ends full screen.
pub fn titlebar_snap_lets_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar snap");
    let id = log_id(&w);
    hide_caption(&w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_LWIN, VK_LEFT]);
    let let_go = wait_for(TIMEOUT, || caption_line(&w, "letgo", "reason=moved"));
    // Snap Assist offers the other half; closed, as a user would.
    chord(&[VK_ESCAPE]);
    let_go?;
    settles(|| {
        let (frame, monitor) = (w.frame(), w.monitor());
        let middle = (monitor.left + monitor.right) / 2;
        ensure!(
            frame.left >= monitor.left - 1
                && frame.top >= monitor.top
                && frame.right <= middle + 1
                && frame.right - frame.left >= (monitor.right - monitor.left) / 4,
            "the frame is at {frame:?}, want the left half of {monitor:?}"
        );
        left_by(&id, "moved").map(|_| ())
    })?;
    let again = caption_lines(&w, "again");
    ensure!(again.is_empty(), "wingspan placed it again: {again:?}");
    finish(&s)
}

/// Ruling B: a full-screen window hidden (to the tray) gets its caption back first, for when it shows again.
pub fn titlebar_hidden_window_comes_back_with_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar hidden");
    let id = log_id(&w);
    hide_caption(&w)?;
    w.hide();
    // Shown much later, as from a tray: M8 ended its full screen as closed (Ruling Z12).
    wait_for(TIMEOUT, || {
        caption_line(&w, "uncover", "reason=letgo")?;
        any_line(&w, "letgo")?;
        left_by(&id, "closed").map(|_| ())
    })?;
    w.show(SW_SHOWNOACTIVATE);
    // Where M8's full screen had it: the frame on its screen, the caption on it.
    settles(|| {
        ensure!(w.is_visible(), "the window did not show again");
        let (frame, monitor) = (w.frame(), w.monitor());
        ensure!(
            near(frame, monitor),
            "shown again with its frame at {frame:?}, want its screen {monitor:?}"
        );
        caption_on_screen(&w)
    })?;
    finish(&s)
}

/// R10: without the mouse hook no caption is hidden; the window stays at M8's rect.
pub fn titlebar_no_hook_refuses(ctx: &Ctx) -> Result<(), String> {
    set_no_fill_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar no hook");
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("full screen: {e}"))?;
    wait_for(TIMEOUT, || caption_line(&w, "skip", "reason=no-hook"))?;
    let before = w.rect();
    holds(OBSERVE, || {
        let at = w.rect();
        ensure!(at == before, "the window moved to {at:?} from {before:?}");
        caption_on_screen(&w)
    })?;
    w.close();
    finish(&s)
}

/// Minimized and back, its app busy halfway: minimized no longer, but still at its icon's place. The user did not move it there.
pub fn titlebar_minimized_and_back_at_once_stays_hidden(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = TestWindow::open_helper(
        "e2e titlebar minimized and back",
        &Helper {
            flags: &["--busy-in", "unminimize"],
            ..Helper::default()
        },
    );
    let old = w.frame();
    let height = hide_caption(&w)?;
    w.minimize();
    // wingspan is through with it, so that it looks while the app is busy.
    let id = log_id(&w);
    wait_for(TIMEOUT, || {
        let seen = !logged("minimized", &id).is_empty();
        ensure!(w.is_minimized() && seen, "the window did not minimize");
        Ok(())
    })?;
    thread::sleep(OPEN_WAIT);
    w.restore();
    wait_for(TIMEOUT, || {
        ensure!(w.was_busy(), "set-up: it was not busy at that point");
        Ok(())
    })?;
    // Its own process may not take the front; the taskbar button gives it.
    w.activate_hidden();
    wait_for(TIMEOUT, || hidden(&w, height))
        .and_then(|()| holds(OBSERVE, || hidden(&w, height)))
        .map_err(|e| format!("{e}; {:?}", caption_lines(&w, "letgo")))?;
    let let_go = caption_lines(&w, "letgo");
    ensure!(let_go.is_empty(), "taken for moved: {let_go:?}");
    full_screen(&w)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    w.close();
    finish(&s)
}

/// Finding 1: a minimized window an app then hides (to the tray) stays hidden.
pub fn titlebar_minimized_then_hidden_stays_hidden(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar minimized hidden");
    hide_caption(&w)?;
    w.minimize();
    wait_for(TIMEOUT, || {
        ensure!(w.is_minimized(), "the window did not minimize");
        Ok(())
    })?;
    w.hide();
    wait_for(TIMEOUT, || caption_line(&w, "uncover", "reason=letgo"))?;
    holds(OBSERVE, || {
        ensure!(!w.is_visible(), "the hidden window showed again");
        Ok(())
    })?;
    w.show(SW_RESTORE);
    settles(|| {
        ensure!(w.is_visible(), "the window did not show again");
        caption_on_screen(&w)
    })?;
    finish(&s)
}

/// Finding 2, Ruling K: Win+Shift+Left is the user's; the window stays on the other screen, its caption on it.
pub fn titlebar_move_to_other_screen_lets_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (left_screen, _) = both_screens()?;
    let w = TestWindow::open("e2e titlebar other screen");
    shifted_to(&w, VK_LEFT, left_screen)?;
    finish(&s)
}

/// The same the other way: from the left screen to the primary one.
pub fn titlebar_move_from_other_screen_lets_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (left_screen, primary_screen) = both_screens()?;
    let w = TestWindow::open("e2e titlebar from other screen");
    w.place(-900, 100, 700, 500);
    ensure!(
        w.monitor() == left_screen,
        "set-up: the window is on {:?}, want {left_screen:?}",
        w.monitor()
    );
    shifted_to(&w, VK_RIGHT, primary_screen)?;
    finish(&s)
}

/// Its caption hidden, then Win+Shift+`arrow`: let go once, on `screen` with its caption, never placed again.
fn shifted_to(w: &TestWindow, arrow: VIRTUAL_KEY, screen: RECT) -> Result<(), String> {
    hide_caption(w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_LWIN, VK_LSHIFT, arrow]);
    wait_for(TIMEOUT, || caption_line(w, "letgo", "reason=moved"))?;
    settles(|| {
        let monitor = w.monitor();
        ensure!(
            monitor == screen,
            "the window is on {monitor:?}, want {screen:?}"
        );
        caption_on_screen(w)
    })?;
    let again = caption_lines(w, "again");
    ensure!(again.is_empty(), "wingspan placed it again: {again:?}");
    Ok(())
}

/// Finding 3: Win+Right gives back the rect from before the snap, the caption on screen.
pub fn titlebar_snap_then_unsnap_shows_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar unsnap");
    hide_caption(&w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_LWIN, VK_LEFT]);
    let let_go = wait_for(TIMEOUT, || caption_line(&w, "letgo", "reason=moved"));
    chord(&[VK_ESCAPE]);
    let_go?;
    chord(&[VK_LWIN, VK_RIGHT]);
    // Ruling N: the snapped window passes too, so first the un-snap itself.
    wait_for(TIMEOUT, || {
        let (frame, monitor) = (w.frame(), w.monitor());
        let wide = frame.right - frame.left > (monitor.right - monitor.left) / 2;
        let put_back = caption_lines(&w, "uncover")
            .iter()
            .any(|l| has(l, "reason=letgo"));
        ensure!(
            wide || put_back,
            "not un-snapped: the frame is at {frame:?}, no `caption uncover … reason=letgo` line"
        );
        Ok(())
    })?;
    settles(|| caption_on_screen(&w))?;
    finish(&s)
}

/// Win+Left and Win+Right at once: back within [`RESTORE_SETTLE`], so still full screen, the caption hidden again.
pub fn titlebar_quick_snap_and_unsnap_keeps_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut w, height, away) = set_up_tries_n(&s, 6, || {
        let w = TestWindow::open("e2e titlebar quick unsnap");
        let height = hide_caption(&w)?;
        let top = w.rect().top;
        let snapped = || w.rect().top != top;
        chord(&[VK_LWIN, VK_LEFT]);
        ensure!(
            wait_until(TIMEOUT, snapped),
            "set-up: Win+Left did not snap"
        );
        let since = Instant::now();
        chord(&[VK_LWIN, VK_RIGHT]);
        let back = wait_until(TIMEOUT, || !snapped());
        let away = since.elapsed();
        if back && away < RESTORE_SETTLE / 2 {
            return Ok(Ok((w, height, away)));
        }
        chord(&[VK_ESCAPE]);
        let why = format!("back {back}, {} ms after the snap", away.as_millis());
        drop(w);
        Ok(Err(why))
    })?;
    let id = log_id(&w);
    let as_before = || {
        hidden(&w, height)?;
        let leaves = leave_lines(&id);
        ensure!(leaves.is_empty(), "wingspan left full screen: {leaves:?}");
        Ok(())
    };
    wait_for(TIMEOUT, as_before)
        .and_then(|()| holds(OBSERVE, as_before))
        .map_err(|e| format!("back {} ms after the snap: {e}", away.as_millis()))?;
    note(format!("back {} ms after the snap", away.as_millis()));
    w.close();
    finish(&s)
}

/// Minor 5: keyboard Move (Alt+Space, M, an arrow) cancelled with Esc is no move: still full screen, hidden again.
pub fn titlebar_key_move_cancel_keeps_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar key move");
    let id = log_id(&w);
    let height = hide_caption(&w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    // Each key waits for the menu or the move loop it opens.
    let pause = Duration::from_millis(300);
    let menus = CloseMenus(window_pid(w.hwnd()));
    chord(&[VK_MENU, VK_SPACE]);
    thread::sleep(pause);
    // The system menu shows the bar (R11); the move starts once its slide has ended.
    wait_for(REVEAL_WITHIN, || any_line(&w, "reveal"))?;
    chord(&[VK_M]);
    thread::sleep(pause);
    chord(&[VK_DOWN]);
    let let_go = wait_for(TIMEOUT, || caption_line(&w, "letgo", "reason=drag"));
    chord(&[VK_ESCAPE]);
    let_go?;
    wait_for(TIMEOUT, || caption_line(&w, "keep", "reason=unmoved"))
        .map_err(|e| format!("after Esc: {e}"))?;
    drop(menus);
    // Held again: with the pointer away, the bar goes back up.
    move_to(neutral());
    wait_for(HIDE_WITHIN, || hidden(&w, height)).map_err(|e| format!("after Esc: {e}"))?;
    let leaves = leave_lines(&id);
    ensure!(leaves.is_empty(), "wingspan left full screen: {leaves:?}");
    w.close();
    finish(&s)
}

/// How long [`titlebar_busy_app_quit_does_not_wait`]'s app stays busy.
const BUSY_FOR: Duration = Duration::from_secs(4);

/// `titlebar.journal`, beside the app's `settings.ini`.
fn journal_of(app: &App) -> PathBuf {
    app.settings_file().with_file_name("titlebar.journal")
}

/// Exactly at `want`.
fn at(w: &TestWindow, want: RECT) -> Result<(), String> {
    let now = w.rect();
    ensure!(now == want, "the window is at {now:?}, want {want:?}");
    Ok(())
}

fn no_journal(journal: &Path) -> Result<(), String> {
    ensure!(
        !journal.exists(),
        "the journal {} is still there",
        journal.display()
    );
    Ok(())
}

/// Quit puts every caption back on screen first, then M8 maximizes it back; a closed window was let go already.
pub fn titlebar_quit_uncovers_captions(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar quit open");
    let before = w.rect();
    let height = hide_caption(&w)?;
    // The same app's, over w's full screen: it opens full screen on its own space (M9).
    let mut closed = TestWindow::open("e2e titlebar quit closed");
    full_screen(&closed).map_err(|e| format!("the second window: {e}"))?;
    wait_for(TIMEOUT, || hidden(&closed, height)).map_err(|e| format!("the second window: {e}"))?;
    ensure!(
        journal.is_file(),
        "set-up: no journal at {} with two captions hidden",
        journal.display()
    );
    closed.close();
    wait_for(TIMEOUT, || any_line(&closed, "letgo"))?;
    app.quit();
    settles(|| {
        maximized_back("the window", &w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("after the quit: {e}"))?;
    no_journal(&journal)?;
    caption_line(&w, "uncover", "reason=quit")?;
    let quit = caption_lines(&closed, "uncover")
        .into_iter()
        .filter(|l| has(l, "reason=quit"))
        .collect::<Vec<_>>();
    ensure!(
        quit.is_empty(),
        "the closed window was put back at the quit: {quit:?}"
    );
    finish(&s)
}

/// After a crash the next start puts the window back to its rect from before, removes the journal; M8 maximizes it back.
pub fn titlebar_kill_then_restart_uncovers(ctx: &Ctx) -> Result<(), String> {
    // No keeper: it would put the caption back before the next start (Z2 has it).
    set_no_keeper(true);
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar kill");
    let before = w.rect();
    let height = hide_caption(&w)?;
    app.kill();
    // Nothing puts it back without wingspan: there is something to recover.
    holds(OBSERVE, || hidden(&w, height)).map_err(|e| format!("set-up, after the kill: {e}"))?;
    ensure!(
        journal.is_file(),
        "set-up: no journal at {} after the kill",
        journal.display()
    );
    let _app = App::start_again(&ctx.app);
    settles(|| {
        maximized_back("the window", &w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("after the restart: {e}"))?;
    let recovered = caption_lines(&w, "recover");
    ensure!(
        recovered.len() == 1,
        "want one `caption recover` line: {recovered:?}"
    );
    no_journal(&journal)?;
    finish(&s)
}

/// Ruling Z2: killed with A's caption hidden, M8's keeper puts A's caption back, then maximizes A.
pub fn titlebar_fullscreen_kill_watchdog_uncovers(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    wait_for(TIMEOUT, || {
        ensure!(
            !lines_starting("keeper: started (pid ").is_empty(),
            "no `keeper: started` line: {:?}",
            log_lines()
        );
        Ok(())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    let a = TestWindow::open("e2e titlebar keeper A");
    let before = a.rect();
    hide_caption(&a)?;
    ensure!(
        journal.is_file(),
        "set-up: no journal at {} with a caption hidden",
        journal.display()
    );
    app.kill();
    settles(|| {
        maximized_back("A", &a, before)?;
        caption_on_screen(&a)?;
        ensure!(
            !lines_starting("keeper: shown").is_empty(),
            "no `keeper: shown` line: {:?}",
            lines_starting("keeper: ")
        );
        Ok(())
    })
    .map_err(|e| format!("after the kill: {e}"))?;
    no_journal(&journal)?;
    note(format!(
        "{}; recover lines {:?}",
        lines_starting("keeper: ").join("; "),
        caption_lines(&a, "recover")
    ));
    finish(&s)
}

/// Killed while A does not answer: A gets the keeper's put-back, then its maximize, and ends maximized at full size.
pub fn titlebar_kill_with_busy_app_ends_maximized(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    keeper_started(None).map_err(|e| format!("set-up: {e}"))?;
    let a = TestWindow::open("e2e titlebar keeper busy A");
    let before = a.rect();
    hide_caption(&a)?;
    a.freeze(BUSY_FOR);
    app.kill();
    wait_for(TIMEOUT, || {
        ensure!(
            !lines_starting("keeper: shown ").is_empty(),
            "the keeper has not shown the windows"
        );
        Ok(())
    })?;
    ensure!(
        a.frozen(),
        "set-up: the app woke before the keeper was done: {:?}",
        lines_starting("keeper: ")
    );
    let whole = || {
        maximized_back("A", &a, before)?;
        caption_on_screen(&a)?;
        let (frame, work) = (a.frame(), a.work_area());
        ensure!(
            near(frame, work),
            "A is maximized at {frame:?}, want {work:?}"
        );
        Ok(())
    };
    wait_for(BUSY_FOR + TIMEOUT, whole).map_err(|e| format!("once the app woke: {e}"))?;
    holds(OBSERVE, whole)?;
    no_journal(&journal)?;
    finish(&s)
}

/// Killed with no window in `cloaked.txt`: the keeper still puts the caption back.
pub fn titlebar_kill_without_hidden_windows_uncovers(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    keeper_started(None).map_err(|e| format!("set-up: {e}"))?;
    let a = TestWindow::open("e2e titlebar keeper alone A");
    let before = a.rect();
    hide_caption(&a)?;
    let cloaked = journal_path().ok_or("set-up: no LOCALAPPDATA")?;
    std::fs::write(&cloaked, "")
        .map_err(|e| format!("set-up: empty {}: {e}", cloaked.display()))?;
    app.kill();
    settles(|| {
        let now = a.rect();
        ensure!(near(now, before), "A is at {now:?}, want {before:?}");
        caption_on_screen(&a)
    })
    .map_err(|e| format!("after the kill: {e}"))?;
    no_journal(&journal)?;
    finish(&s)
}

/// Ruling Z3: the tray's Show all windows with A's caption hidden: `release_all` puts it back during Show all, and M8 maximizes A back.
pub fn titlebar_fullscreen_show_all_uncovers(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e titlebar show all A");
    let id = log_id(&a);
    let before = a.rect();
    hide_caption(&a)?;
    let menu = open_menu(&app)?;
    let (handle, shown) = shown_menu(menu)?;
    let at = shown
        .iter()
        .position(|i| i.text == "Show all windows")
        .ok_or_else(|| format!("no Show all windows in the menu: {shown:?}"))?;
    // Up from nothing picks the last item, and each Up the one above (as menu_show_all_windows).
    for _ in at..shown.len() {
        chord(&[VK_UP]);
    }
    wait_for(TIMEOUT, || {
        // SAFETY: plain query; a gone menu answers u32::MAX, never "selected".
        let state = unsafe { GetMenuState(handle, at as u32, MF_BYPOSITION) };
        ensure!(
            state != u32::MAX && state & MF_HILITE.0 != 0,
            "Up does not select Show all windows"
        );
        Ok(())
    })?;
    chord(&[VK_RETURN]);
    settles(|| {
        shown_maximized(&s, &[("A", &a, before)])?;
        caption_on_screen(&a)
    })
    .map_err(|e| format!("after Show all windows: {e}"))?;
    let lines = log_lines();
    let uncover = format!("caption uncover {id} reason=quit");
    let first = lines.iter().position(|l| l.starts_with(&uncover));
    let show = lines.iter().position(|l| l.starts_with("show all: "));
    ensure!(
        matches!((first, show), (Some(u), Some(m)) if u < m),
        "want `{uncover}` before `show all: …`: {:?}",
        lines
            .iter()
            .filter(|l| l.starts_with("caption ") || l.starts_with("show all: "))
            .collect::<Vec<_>>()
    );
    ensure!(app.is_running(), "wingspan ended");
    finish(&s)
}

/// Review Focus 5: minimized while hidden, then killed; a restore after the next start shows the caption.
pub fn titlebar_minimized_kill_then_restart_uncovers(ctx: &Ctx) -> Result<(), String> {
    set_no_keeper(true);
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar minimized kill");
    let before = w.rect();
    hide_caption(&w)?;
    w.minimize();
    wait_for(TIMEOUT, || {
        ensure!(w.is_minimized(), "the window did not minimize");
        Ok(())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    app.kill();
    let _app = App::start_again(&ctx.app);
    // Through its placement, before M8's replay gives the full screen its old place (P14).
    ensure!(
        wait_until(TIMEOUT, || !caption_lines(&w, "recover").is_empty()),
        "no `caption recover` line after the restart: {:?}",
        logged("caption", &log_id(&w))
    );
    // The replay comes after the recover, and leaves it minimized.
    wait_for(TIMEOUT, || journal_shown().map(|_| ()))?;
    holds(OBSERVE, || {
        ensure!(w.is_minimized(), "the window is no longer minimized");
        Ok(())
    })
    .map_err(|e| format!("after the restart: {e}"))?;
    w.restore();
    settles(|| {
        ensure!(!w.is_minimized(), "the window did not restore");
        ensure!(!w.is_maximized(), "the window is still maximized");
        at(&w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    no_journal(&journal)?;
    finish(&s)
}

/// Review Focus 3: a hung app holds up no quit; its caption comes back once it wakes.
pub fn titlebar_busy_app_quit_does_not_wait(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar busy quit");
    let before = w.rect();
    hide_caption(&w)?;
    w.freeze(BUSY_FOR);
    let took = app.quit();
    ensure!(
        took < QUIT_WITHIN,
        "quit took {} ms with the app busy, want under {} ms",
        took.as_millis(),
        QUIT_WITHIN.as_millis()
    );
    ensure!(
        w.frozen(),
        "set-up: the app woke before the quit was over ({} ms)",
        took.as_millis()
    );
    let lines = log_lines();
    ensure!(
        lines.last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        lines.last()
    );
    wait_for(BUSY_FOR + TIMEOUT, || {
        maximized_back("the window", &w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("once the app woke: {e}"))?;
    caption_line(&w, "uncover", "reason=quit")?;
    finish(&s)
}

/// An app maximizing right after the enter stays full screen, maximized (M8); restored, its caption is on screen.
pub fn titlebar_maximized_then_restored_shows_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut w = set_up_tries(&s, || {
        let mut w = TestWindow::open("e2e titlebar maximized");
        let id = log_id(&w);
        let clicked = Instant::now();
        w.click_maximize_button();
        // At once and with no press: within FILL_SETTLE of the enter, M8 takes it for the app and stays.
        wait_for(TIMEOUT, || any_line(&w, "conceal"))?;
        let late = clicked.elapsed();
        maximize_by_api(&w);
        wait_for(TIMEOUT, || {
            if !leave_lines(&id).is_empty() {
                return Ok(());
            }
            ensure!(w.is_maximized(), "the window is not maximized");
            caption_line(&w, "uncover", "reason=maximized")
        })?;
        let leaves = leave_lines(&id);
        if leaves.is_empty() {
            return Ok(Ok(w));
        }
        // A busy VM: the conceal came so late that the maximize fell past FILL_SETTLE, a leave by M8's rule.
        ensure!(
            late + Duration::from_millis(300) >= FILL_SETTLE,
            "M8 took the maximize {} ms after the click for a leave: {leaves:?}",
            late.as_millis()
        );
        w.close();
        Ok(Err(format!(
            "the caption was hidden {} ms after the click, too late for FILL_SETTLE",
            late.as_millis()
        )))
    })?;
    restore_by_api(&w);
    settles(|| {
        ensure!(!w.is_maximized(), "the window did not restore");
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        caption_on_screen(&w)
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    w.close();
    finish(&s)
}

/// A screen now above: the caption would show there, so it comes back, and a new full screen keeps it.
pub fn titlebar_screen_above_uncovers(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (left_screen, primary_screen) = both_screens()?;
    let mut w = TestWindow::open("e2e titlebar screen above");
    let monitor = w.monitor();
    ensure!(
        monitor == primary_screen,
        "set-up: the window's screen is {monitor:?}, want the primary one at {primary_screen:?}"
    );
    let old = w.frame();
    hide_caption(&w)?;
    let above = ScreenAbove::arrange()?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "uncover", "reason=display")?;
        let top = w.frame().top;
        ensure!(top >= 0, "the frame's top is at {top}, above the screen");
        Ok(())
    })
    .map_err(|e| format!("with a screen above: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("leaving, with a screen above: {e}"))?;
    w.click_maximize_button();
    full_screen(&w).map_err(|e| format!("full screen again, with a screen above: {e}"))?;
    wait_for(TIMEOUT, || caption_line(&w, "skip", "reason=screen-near"))
        .map_err(|e| format!("full screen again, with a screen above: {e}"))?;
    drop(above);
    let left = screens();
    ensure!(
        left.iter().any(|s| s.rect == left_screen),
        "the other screen is not back at {left_screen:?}: {left:?}"
    );
    w.close();
    finish(&s)
}

/// Another resolution for a moment, over before wingspan reads the screens: the title bar it brought back is hidden again.
pub fn titlebar_mode_flicker_hides_it_again(ctx: &Ctx) -> Result<(), String> {
    let _one = one_screen()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = primary_screen();
    set_up_tries(&s, || {
        let w = TestWindow::open("e2e titlebar mode flicker");
        let old = w.frame();
        let height = hide_caption(&w)?;
        let read = || lines_starting("spaces: screens changed").len();
        let (before, asked) = (read(), Instant::now());
        drop(Resized::set(&main.device)?);
        let took = asked.elapsed().as_millis();
        ensure!(
            primary_screen().rect == main.rect,
            "set-up: the resolution is not back: {:?}",
            screens()
        );
        let back = wait_for(TIMEOUT, || caption_line(&w, "uncover", "reason=display"));
        // Wrong only if it lasts: hidden again 500 ms after the last change, and again if Windows then places the window itself.
        let stays = || {
            wait_for(TIMEOUT, || hidden(&w, height))?;
            holds(OBSERVE, || hidden(&w, height))
        };
        let again = stays().or_else(|e| {
            note(format!("in view once more: {e}"));
            stays()
        });
        let read = read() - before;
        leave_by_api(&w);
        left_full_screen(&w, old)?;
        if let Err(e) = back {
            return Ok(Err(format!("the title bar never came back: {e}")));
        }
        if read > 0 {
            return Ok(Err(format!(
                "wingspan read the resized screen, {took} ms for both changes"
            )));
        }
        note(format!("both changes took {took} ms"));
        again.map(Ok)
    })?;
    finish(&s)
}

/// The top row of the window's screen, in its middle: where the pointer rests to show the bar.
fn top_of(w: &TestWindow) -> POINT {
    let monitor = w.monitor();
    POINT {
        x: (monitor.left + monitor.right) / 2,
        y: monitor.top,
    }
}

fn middle_of(w: &TestWindow) -> POINT {
    w.client_middle()
}

/// The bar shows: the frame at its screen's top, the client `height` rows lower.
fn shown(w: &TestWindow, height: i32) -> Result<(), String> {
    let (frame, client, monitor) = (w.frame(), w.client_on_screen(), w.monitor());
    ensure!(
        frame.top.abs_diff(monitor.top) <= 1,
        "the frame's top is at {}, want the screen's top {} (frame {frame:?})",
        frame.top,
        monitor.top
    );
    ensure!(
        client.top == monitor.top + height,
        "the client's top is at {}, want {} ({height} px below the screen's top)",
        client.top,
        monitor.top + height
    );
    Ok(())
}

/// Long enough for the dwell, the slide and a busy VM.
const REVEAL_WITHIN: Duration = Duration::from_millis(
    (REVEAL_DWELL.as_millis() + SLIDE.as_millis() + TIMEOUT.as_millis()) as u64,
);

/// Long enough for the hide delay, the slide and a busy VM.
const HIDE_WITHIN: Duration = Duration::from_millis(
    (HIDE_DELAY.as_millis() + SLIDE.as_millis() + TIMEOUT.as_millis()) as u64,
);

/// The pointer rests at the top edge until the bar has shown and its slide has ended.
fn reveal(w: &TestWindow, height: i32) -> Result<(), String> {
    move_to(top_of(w));
    wait_for(REVEAL_WITHIN, || {
        shown(w, height)?;
        any_line(w, "reveal")
    })
    .map_err(|e| format!("reveal: {e}"))
}

/// Some `caption <what>` line about the window.
fn any_line(w: &TestWindow, what: &str) -> Result<(), String> {
    ensure!(
        !caption_lines(w, what).is_empty(),
        "no `caption {what}` line: {:?}",
        logged("caption", &log_id(w))
    );
    Ok(())
}

/// The number after `name=` in the line.
fn number(line: &str, name: &str) -> Option<u64> {
    line.split(' ')
        .find_map(|t| t.strip_prefix(name)?.strip_prefix('=')?.parse().ok())
}

/// No `caption <what>` line about the window.
fn none_of(w: &TestWindow, what: &[&str]) -> Result<(), String> {
    for what in what {
        let lines = caption_lines(w, what);
        ensure!(
            lines.is_empty(),
            "unwanted `caption {what}` lines: {lines:?}"
        );
    }
    Ok(())
}

/// Process `pid`'s visible popup menus (class `#32768`), with their rects.
fn menus_of(pid: u32) -> Vec<RECT> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, w!("#32768"), PCWSTR::null()) }
    {
        let mut rect = RECT::default();
        // SAFETY: plain queries; `rect` outlives them.
        let open =
            unsafe { IsWindowVisible(next).as_bool() && GetWindowRect(next, &mut rect).is_ok() };
        if window_pid(next) == pid && open {
            found.push(rect);
        }
        after = next;
    }
    found
}

/// The primary screen's middle, clear of every top edge.
fn neutral() -> POINT {
    let screen = primary_screen().rect;
    POINT {
        x: (screen.left + screen.right) / 2,
        y: (screen.top + screen.bottom) / 2,
    }
}

/// Parks the pointer at [`neutral`] when the scenario ends, however it ends.
struct Park;

impl Drop for Park {
    fn drop(&mut self) {
        try_move_to(neutral());
    }
}

/// Escapes any menu process `pid` still shows when the scenario ends, a few times at most.
struct CloseMenus(u32);

impl Drop for CloseMenus {
    fn drop(&mut self) {
        for _ in 0..4 {
            if menus_of(self.0).is_empty() {
                return;
            }
            try_chord(&[VK_ESCAPE]);
            thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A touch of the top edge counts as quick below this; a slower driver says nothing either way.
const QUICK: Duration = Duration::from_millis(250);

/// Rest at the top edge for the dwell and the bar slides down, in steps.
pub fn titlebar_reveals_at_top_edge(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar reveal");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let lines = caption_lines(&w, "reveal");
    ensure!(
        lines.len() == 1,
        "want one `caption reveal` line: {lines:?}"
    );
    let (ms, steps) = (number(&lines[0], "slide_ms"), number(&lines[0], "steps"));
    ensure!(
        ms == Some(SLIDE.as_millis() as u64),
        "want slide_ms={}: {lines:?}",
        SLIDE.as_millis()
    );
    ensure!(
        steps.is_some_and(|n| n >= 3),
        "want at least 3 steps: {lines:?}"
    );
    w.close();
    finish(&s)
}

/// A touch of the top edge shorter than the dwell shows nothing; resting there does.
pub fn titlebar_quick_touch_does_not_reveal(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let (mut w, height) = set_up_tries(&s, || {
        let mut w = TestWindow::open("e2e titlebar quick touch");
        let height = hide_caption(&w)?;
        let touched = Instant::now();
        move_to(top_of(&w));
        thread::sleep(Duration::from_millis(100));
        move_to(middle_of(&w));
        let gap = touched.elapsed();
        if gap >= QUICK {
            w.close();
            return Ok(Err(format!(
                "the driver took {} ms for a touch of 100 ms",
                gap.as_millis()
            )));
        }
        holds(Duration::from_secs(1), || {
            hidden(&w, height)?;
            none_of(&w, &["reveal"])
        })
        .map_err(|e| format!("a touch of {} ms showed the bar: {e}", gap.as_millis()))?;
        Ok(Ok((w, height)))
    })?;
    // The edge works in this run: the quick touch showing nothing means something.
    reveal(&w, height)?;
    w.close();
    finish(&s)
}

pub fn titlebar_hides_when_pointer_leaves(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar leave");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    move_to(middle_of(&w));
    wait_for(HIDE_WITHIN, || {
        hidden(&w, height)?;
        any_line(&w, "hide")
    })?;
    w.close();
    finish(&s)
}

pub fn titlebar_stays_while_pointer_on_caption(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar stay");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    move_to(POINT {
        x: top_of(&w).x,
        y: w.monitor().top + height / 2,
    });
    holds(Duration::from_millis(1500), || {
        shown(&w, height)?;
        none_of(&w, &["hide"])
    })?;
    w.close();
    finish(&s)
}

/// An open menu keeps the bar, though the pointer left it; closed, the bar goes.
pub fn titlebar_open_menu_keeps_it(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = helper("e2e titlebar open menu", "--menu");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    // SAFETY: plain query.
    let menu_bar = unsafe { GetSystemMetrics(SM_CYMENU) };
    let menus = CloseMenus(window_pid(w.hwnd()));
    click_at(POINT {
        x: w.frame().left + 20,
        y: w.client_on_screen().top - menu_bar / 2,
    });
    let pid = window_pid(w.hwnd());
    wait_for(TIMEOUT, || {
        ensure!(!menus_of(pid).is_empty(), "the File menu did not open");
        Ok(())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    move_to(middle_of(&w));
    holds(Duration::from_secs(1), || shown(&w, height))?;
    chord(&[VK_ESCAPE]);
    thread::sleep(Duration::from_millis(100));
    chord(&[VK_ESCAPE]);
    wait_for(HIDE_WITHIN, || hidden(&w, height)).map_err(|e| format!("after two Escapes: {e}"))?;
    drop(menus);
    w.close();
    finish(&s)
}

/// Review Focus 2: Alt+F shows the bar, and the menu opens on the screen, not above it.
pub fn titlebar_menu_key_reveals(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = helper("e2e titlebar menu key", "--menu");
    let height = hide_caption(&w)?;
    move_to(middle_of(&w));
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    let pid = window_pid(w.hwnd());
    let menus = CloseMenus(pid);
    chord(&[VK_MENU, VK_F]);
    let top = w.monitor().top;
    wait_for(REVEAL_WITHIN, || {
        shown(&w, height)?;
        let menus = menus_of(pid);
        ensure!(!menus.is_empty(), "the File menu is not open");
        ensure!(
            menus.iter().all(|m| m.top >= top),
            "a menu is above the screen's top {top}: {menus:?}"
        );
        Ok(())
    })?;
    chord(&[VK_ESCAPE]);
    thread::sleep(Duration::from_millis(100));
    chord(&[VK_ESCAPE]);
    wait_for(HIDE_WITHIN, || hidden(&w, height)).map_err(|e| format!("after two Escapes: {e}"))?;
    drop(menus);
    w.close();
    finish(&s)
}

/// Each screen's top edge shows only the full-screen window on that screen.
pub fn titlebar_each_screen_reveals_its_own(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let (left_screen, primary_screen) = both_screens()?;
    let mut primary = TestWindow::open("e2e titlebar screen primary");
    let mut left = TestWindow::open("e2e titlebar screen left");
    left.place(-900, 100, 700, 500);
    ensure!(
        left.monitor() == left_screen && primary.monitor() == primary_screen,
        "set-up: the windows are on {:?} and {:?}, want {left_screen:?} and {primary_screen:?}",
        left.monitor(),
        primary.monitor()
    );
    // The left one first: a single zone for the last hidden window would miss it.
    let left_height = hide_caption(&left)?;
    let primary_height = hide_caption(&primary)?;
    // A reveal leaves the foreground where it was: the primary's window, clicked last.
    let focused = foreground();
    ensure!(
        focused == primary.hwnd(),
        "set-up: the foreground is {}, want the primary's window",
        named(focused)
    );
    reveal(&left, left_height)?;
    holds(Duration::from_secs(1), || {
        ensure!(
            foreground() == focused,
            "the reveal moved the foreground to {} from {}",
            foreground_text(),
            named(focused)
        );
        hidden(&primary, primary_height)?;
        none_of(&primary, &["reveal"])
    })
    .map_err(|e| format!("the primary screen's window: {e}"))?;
    left.close();
    primary.close();
    finish(&s)
}

/// R9: with animation off the bar shows at once, in one move.
pub fn titlebar_reveal_instant_when_animation_off(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&instant_settings()));
    reveals_at_once("e2e titlebar instant")
}

/// With Windows' animation effects off too, whatever wingspan's own setting.
pub fn titlebar_reveal_instant_when_windows_effects_off(ctx: &Ctx) -> Result<(), String> {
    let windows = WindowsAnimation::hold()?;
    windows.set((false, true))?;
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    reveals_at_once("e2e titlebar effects off")
}

fn reveals_at_once(title: &str) -> Result<(), String> {
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open(title);
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let lines = caption_lines(&w, "reveal");
    ensure!(
        lines.len() == 1 && has(&lines[0], "slide_ms=0") && has(&lines[0], "steps=1"),
        "want one `caption reveal … slide_ms=0 steps=1` line: {lines:?}"
    );
    w.close();
    finish(&s)
}

/// R3: an own title bar stays, and the top edge does nothing to it.
pub fn titlebar_own_title_bar_ignores_top_edge(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    // A system caption on the left screen shows the top edge works in this run.
    let (left_screen, primary_screen) = both_screens()?;
    let mut system = TestWindow::open("e2e titlebar own control");
    system.place(-900, 100, 700, 500);
    let mut w = helper("e2e titlebar own edge", "--own-caption");
    ensure!(
        system.monitor() == left_screen && w.monitor() == primary_screen,
        "set-up: the windows are on {:?} and {:?}, want {left_screen:?} and {primary_screen:?}",
        system.monitor(),
        w.monitor()
    );
    let system_height = hide_caption(&system)?;
    // M8 enters only a window in front.
    w.activate();
    full_screen_by_api(&w)?;
    wait_for(TIMEOUT, || caption_line(&w, "conceal", "own"))?;
    let before = wait_for(TIMEOUT, || {
        let (client, monitor) = (w.client_on_screen(), w.monitor());
        ensure!(
            client == monitor,
            "set-up: the client is at {client:?}, want its screen {monitor:?}"
        );
        Ok(w.rect())
    })?;
    move_to(top_of(&w));
    holds(Duration::from_secs(1), || {
        let at = w.rect();
        ensure!(at == before, "the window moved to {at:?} from {before:?}");
        none_of(&w, &["reveal"])
    })?;
    reveal(&system, system_height).map_err(|e| format!("the left screen's system caption: {e}"))?;
    w.close();
    system.close();
    finish(&s)
}

/// Review Focus 4: the pointer parked at the top edge before the full screen, and no move after it.
pub fn titlebar_pointer_already_at_top_reveals(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar parked");
    let height = w.client_on_screen().top - w.frame().top;
    move_to(top_of(&w));
    // A program's maximize: the pointer stays where it is.
    full_screen_by_api(&w)?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "conceal", &format!("height={height}"))
    })?;
    wait_for(REVEAL_WITHIN, || {
        shown(&w, height)?;
        any_line(&w, "reveal")
    })?;
    w.close();
    finish(&s)
}

/// Ruling U: the pointer put at the top edge by a move the hook never saw (`SetCursorPos`) still shows the bar.
pub fn titlebar_unseen_park_reveals(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar unseen park");
    let height = w.client_on_screen().top - w.frame().top;
    // The hook's last point: clear of every top edge.
    move_to(neutral());
    // Older than the hook's point is trusted (100 ms).
    thread::sleep(Duration::from_millis(200));
    let top = top_of(&w);
    // SAFETY: plain input call; no low-level mouse hook sees it.
    unsafe { SetCursorPos(top.x, top.y) }.map_err(|e| format!("set-up: SetCursorPos: {e}"))?;
    full_screen_by_api(&w)?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "conceal", &format!("height={height}"))
    })?;
    wait_for(REVEAL_WITHIN, || {
        shown(&w, height)?;
        any_line(&w, "reveal")
    })?;
    w.close();
    finish(&s)
}

/// Ruling Z1: A's bar down, M8's `Win+Ctrl+←` away and `Win+Ctrl+→` back: hidden, no reveal without the pointer at the top.
pub fn titlebar_fullscreen_space_switch_conceals(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let h = TestWindow::open("e2e titlebar switch home");
    let mut a = TestWindow::open("e2e titlebar switch A");
    let height = hide_caption(&a)?;
    reveal(&a, height)?;
    // Away with A's bar down: the pointer still at the top edge, so the keys switch A's screen.
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A is not cloaked");
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        hidden(&a, height)
    })
    .map_err(|e| format!("A, after Win+Ctrl+Left: {e}"))?;
    let reveals = caption_lines(&a, "reveal").len();
    // Back with the pointer away from the top edge, on the same screen.
    move_to(neutral());
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a.hwnd()), "A is still cloaked");
        ensure!(hidden_by_shell(h.hwnd()), "the home window is shown");
        Ok(())
    })
    .map_err(|e| format!("Win+Ctrl+Right: {e}"))?;
    holds(Duration::from_secs(1), || {
        hidden(&a, height)?;
        let lines = caption_lines(&a, "reveal");
        ensure!(
            lines.len() == reveals,
            "A's bar showed again with the pointer away from the top: {lines:?}"
        );
        Ok(())
    })
    .map_err(|e| format!("A, its space shown again: {e}"))?;
    a.close();
    finish(&s)
}

/// R8: dragging the revealed caption lets go, and M8's move at full size gives the old size where it was dropped.
pub fn titlebar_drag_lets_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar drag");
    drag_lets_go(&w, true)?;
    w.close();
    finish(&s)
}

/// The same for a console, whose window Windows says belongs to the program that runs in it; it does not follow the pointer, so it goes back to its old place.
pub fn titlebar_console_drag_lets_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let (w, closes) = open(&CONSOLE)?;
    drag_lets_go(&w, false)?;
    drop(closes);
    finish(&s)
}

fn drag_lets_go(w: &TestWindow, follows: bool) -> Result<(), String> {
    let id = log_id(w);
    let old = w.frame();
    let height = hide_caption(w)?;
    reveal(w, height)?;
    let before = w.frame();
    let work = w.work_area();
    let from = w.caption_point();
    drag(
        from,
        POINT {
            x: from.x,
            y: from.y + 200,
        },
    );
    // The old size at the drop's top-left, kept in the work area (M8's `at_old_size`).
    let (width, tall) = (old.right - old.left, old.bottom - old.top);
    let left = before.left.min(work.right - width).max(work.left);
    let top = (before.top + 200).min(work.bottom - tall).max(work.top);
    let want = if follows {
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + tall,
        }
    } else {
        old
    };
    let dropped = |w: &TestWindow| {
        let frame = w.frame();
        ensure!(
            near(frame, want),
            "the frame is at {frame:?}, want {want:?}: its old size {old:?} where it was dropped"
        );
        Ok(())
    };
    wait_for(TIMEOUT, || {
        dropped(w)?;
        caption_line(w, "letgo", "reason=drag")?;
        left_by(&id, "moved").map(|_| ())
    })?;
    holds(OBSERVE, || {
        dropped(w)?;
        none_of(w, &["again", "hide"])
    })
}

/// I2: minimized from the revealed bar: no zone while minimized, and the restore comes back hidden.
pub fn titlebar_minimize_from_revealed_bar(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = TestWindow::open("e2e titlebar minimize");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let screen = w.monitor();
    click_at(w.minimize_button());
    // Iconic at once, at Windows' minimized spot only once its animation ends.
    let minimized = wait_for(TIMEOUT, || {
        ensure!(w.is_minimized(), "the window did not minimize");
        let at = w.rect();
        ensure!(at.left <= -32000, "not at the minimized spot yet: {at:?}");
        Ok(at)
    })?;
    let reveals = caption_lines(&w, "reveal").len();
    move_to(POINT {
        x: (screen.left + screen.right) / 2,
        y: screen.top,
    });
    holds(Duration::from_secs(1), || {
        ensure!(w.is_minimized(), "the window is no longer minimized");
        let at = w.rect();
        ensure!(at == minimized, "it moved to {at:?} from {minimized:?}");
        let lines = caption_lines(&w, "reveal");
        ensure!(
            lines.len() == reveals,
            "the top edge showed a minimized window's bar: {lines:?}"
        );
        Ok(())
    })
    .map_err(|e| format!("minimized: {e}"))?;
    move_to(neutral());
    w.restore();
    settles(|| {
        ensure!(!w.is_minimized(), "the window did not restore");
        hidden(&w, height)?;
        none_of(&w, &["letgo", "again", "hide"])
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    w.close();
    finish(&s)
}

/// Ruling R: a context menu leaves a hidden bar hidden, as on the Mac; the menu bar's own menu shows it.
pub fn titlebar_context_menu_stays_hidden(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start_with(&ctx.app, Some(&slide_settings()));
    let _park = Park;
    let s = Start::now();
    let mut w = helper("e2e titlebar context menu", "--menu");
    let height = hide_caption(&w)?;
    let pid = window_pid(w.hwnd());
    let menus = CloseMenus(pid);
    right_click_at(middle_of(&w));
    wait_for(TIMEOUT, || {
        ensure!(!menus_of(pid).is_empty(), "the context menu did not open");
        Ok(())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    holds(Duration::from_secs(1), || {
        hidden(&w, height)?;
        none_of(&w, &["reveal"])
    })
    .map_err(|e| format!("with the context menu open: {e}"))?;
    drop(menus);
    ensure!(
        menus_of(pid).is_empty(),
        "set-up: the context menu did not close"
    );
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    // Menus reveal in this run: the context menu showing nothing means something.
    let menus = CloseMenus(pid);
    chord(&[VK_MENU, VK_F]);
    wait_for(REVEAL_WITHIN, || shown(&w, height)).map_err(|e| format!("after Alt+F: {e}"))?;
    drop(menus);
    w.close();
    finish(&s)
}
