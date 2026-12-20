//! M11: a full-screen window's system title bar hidden above its screen, through the test hand-over.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT, RECT};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_DOWN, VK_ESCAPE, VK_F, VK_LEFT, VK_LSHIFT, VK_LWIN, VK_M, VK_MENU, VK_RIGHT, VK_SPACE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetMenuBarInfo, GetSystemMetrics, GetWindowRect, IsWindowVisible, MENUBARINFO,
    OBJID_MENU, SM_CYCAPTION, SM_CYMENU, SW_RESTORE, SW_SHOWNOACTIVATE,
};
use windows::core::{PCWSTR, w};
use wingspan::decide::{FIGHT_TRIES, HIDE_DELAY, REVEAL_DWELL, SLIDE};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::{maximize_by_api, restore_by_api};
use crate::scenarios_life::QUIT_WITHIN;
use crate::windows::*;

/// The screen left of the primary one, found by its position (its device name changes).
const LEFT_SCREEN: RECT = RECT {
    left: -1024,
    top: 0,
    right: 0,
    bottom: 768,
};

/// Asks wingspan to hide the caption; once the window is seen hidden, the caption's height.
fn hide_caption(w: &TestWindow) -> Result<i32, String> {
    let height = w.client_on_screen().top - w.frame().top;
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || hidden(w, height))?;
    Ok(height)
}

/// The client is the screen exactly, the caption's `height` rows above it, the window normal.
fn hidden(w: &TestWindow, height: i32) -> Result<(), String> {
    let (client, monitor, frame) = (w.client_on_screen(), w.monitor(), w.frame());
    ensure!(
        client == monitor,
        "the client is at {client:?}, want its screen {monitor:?}"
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
fn caption_lines(w: &TestWindow, what: &str) -> Vec<String> {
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
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar conceal");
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
    ensure!(
        foreground() == w.hwnd(),
        "the window lost the foreground (foreground: {})",
        foreground_text()
    );
    holds(OBSERVE, || hidden(&w, height))?;
    finish(&s)
}

/// A classic menu bar lies inside the caption's height and goes above the screen with it.
pub fn titlebar_conceals_menu_bar_too(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = helper("e2e titlebar menu", "--menu");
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
    finish(&s)
}

/// An app that draws its own title bar keeps it on screen; only its borders go past the edges.
pub fn titlebar_own_title_bar_stays(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = helper("e2e titlebar own", "--own-caption");
    post_titlebar_test(w.hwnd(), true);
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
    finish(&s)
}

pub fn titlebar_conceals_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar left screen");
    w.place(-900, 100, 700, 500);
    let monitor = w.monitor();
    ensure!(
        monitor == LEFT_SCREEN,
        "set-up: the window's screen is {monitor:?}, want the left screen at {LEFT_SCREEN:?}"
    );
    hide_caption(&w)?;
    let client = w.client_on_screen();
    ensure!(
        client == LEFT_SCREEN,
        "the client is at {client:?}, want {LEFT_SCREEN:?}"
    );
    finish(&s)
}

pub fn titlebar_release_is_back_exactly(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar release");
    let before = w.rect();
    hide_caption(&w)?;
    post_titlebar_test(w.hwnd(), false);
    wait_for(TIMEOUT, || {
        let at = w.rect();
        ensure!(at == before, "the window is at {at:?}, want {before:?}");
        caption_line(&w, "uncover", "reason=release")
    })?;
    finish(&s)
}

/// R7: an app that puts itself back 3 times keeps its caption for the rest of that full screen.
pub fn titlebar_fight_leaves_caption_visible(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = helper("e2e titlebar fight", "--keep-on-screen");
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || caption_line(&w, "uncover", "reason=fights"))?;
    let again = caption_lines(&w, "again");
    ensure!(
        again.len() <= FIGHT_TRIES as usize,
        "want at most {FIGHT_TRIES} `caption again` lines: {again:?}"
    );
    holds(OBSERVE, || caption_on_screen(&w))?;
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || caption_line(&w, "skip", "reason=fought"))
        .map_err(|e| format!("after the second hide: {e}"))?;
    finish(&s)
}

/// Review Focus 1: Windows' own re-arrange is the user's, never an app fighting back.
pub fn titlebar_snap_lets_go(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar snap");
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
        Ok(())
    })?;
    let again = caption_lines(&w, "again");
    ensure!(again.is_empty(), "wingspan placed it again: {again:?}");
    finish(&s)
}

/// Ruling B: a window hidden (to the tray) gets its caption back first, for when it shows again.
pub fn titlebar_hidden_window_comes_back_with_caption(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar hidden");
    let before = w.rect();
    hide_caption(&w)?;
    w.hide();
    wait_for(TIMEOUT, || {
        let at = w.rect();
        ensure!(at == before, "the window is at {at:?}, want {before:?}");
        caption_line(&w, "uncover", "reason=letgo")?;
        caption_line(&w, "letgo", "reason=gone")
    })?;
    w.show(SW_SHOWNOACTIVATE);
    holds(OBSERVE, || {
        let at = w.rect();
        ensure!(w.is_visible(), "the window did not show again");
        ensure!(at == before, "shown again at {at:?}, want {before:?}");
        Ok(())
    })?;
    finish(&s)
}

/// R10: without the mouse hook no caption is hidden.
pub fn titlebar_no_hook_refuses(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    set_no_fill_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar no hook");
    let before = w.rect();
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || caption_line(&w, "skip", "reason=no-hook"))?;
    holds(OBSERVE, || {
        let at = w.rect();
        ensure!(at == before, "the window moved to {at:?} from {before:?}");
        Ok(())
    })?;
    finish(&s)
}

/// Finding 1: a minimized window an app then hides (to the tray) stays hidden.
pub fn titlebar_minimized_then_hidden_stays_hidden(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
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
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar other screen");
    hide_caption(&w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_LWIN, VK_LSHIFT, VK_LEFT]);
    wait_for(TIMEOUT, || caption_line(&w, "letgo", "reason=moved"))?;
    settles(|| {
        let monitor = w.monitor();
        ensure!(
            monitor == LEFT_SCREEN,
            "the window is on {monitor:?}, want the left screen at {LEFT_SCREEN:?}"
        );
        caption_on_screen(&w)
    })?;
    let again = caption_lines(&w, "again");
    ensure!(again.is_empty(), "wingspan placed it again: {again:?}");
    finish(&s)
}

/// Finding 3: Win+Right gives back the rect from before the snap, the caption on screen.
pub fn titlebar_snap_then_unsnap_shows_caption(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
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

/// Finding 3: keyboard Move (Alt+Space, M, an arrow) cancelled with Esc puts the window back where it was.
pub fn titlebar_key_move_cancel_shows_caption(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar key move");
    hide_caption(&w)?;
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    // Each key waits for the menu or the move loop it opens.
    let pause = Duration::from_millis(300);
    let _menus = CloseMenus(window_pid(w.hwnd()));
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
    settles(|| caption_on_screen(&w))?;
    finish(&s)
}

/// The primary screen in the VM.
const PRIMARY_SCREEN: RECT = RECT {
    left: 0,
    top: 0,
    right: 1024,
    bottom: 768,
};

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

/// Quit puts every caption back on screen and removes the journal; a closed window was let go already.
pub fn titlebar_quit_uncovers_captions(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let app = App::start(&ctx.app);
    let s = Start::now();
    let journal = journal_of(&app);
    let w = TestWindow::open("e2e titlebar quit open");
    let before = w.rect();
    hide_caption(&w)?;
    let mut closed = TestWindow::open("e2e titlebar quit closed");
    hide_caption(&closed)?;
    ensure!(
        journal.is_file(),
        "set-up: no journal at {} with two captions hidden",
        journal.display()
    );
    closed.close();
    wait_for(TIMEOUT, || caption_line(&closed, "letgo", "reason=gone"))?;
    app.quit();
    settles(|| {
        at(&w, before)?;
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

/// After a crash the next start puts the window back to its rect from before and removes the journal.
pub fn titlebar_kill_then_restart_uncovers(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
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
        at(&w, before)?;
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

/// Review Focus 5: minimized while hidden, then killed; a restore after the next start shows the caption.
pub fn titlebar_minimized_kill_then_restart_uncovers(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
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
    // Through its placement: it stays minimized until the user restores it.
    ensure!(
        wait_until(TIMEOUT, || !caption_lines(&w, "recover").is_empty()),
        "no `caption recover` line after the restart: {:?}",
        logged("caption", &log_id(&w))
    );
    ensure!(
        w.is_minimized(),
        "the minimized window was restored at the start"
    );
    w.restore();
    settles(|| {
        ensure!(!w.is_minimized(), "the window did not restore");
        at(&w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    no_journal(&journal)?;
    finish(&s)
}

/// Review Focus 3: a hung app holds up no quit; its caption comes back once it wakes.
pub fn titlebar_busy_app_quit_does_not_wait(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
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
        at(&w, before)?;
        caption_on_screen(&w)
    })
    .map_err(|e| format!("once the app woke: {e}"))?;
    caption_line(&w, "uncover", "reason=quit")?;
    finish(&s)
}

/// Maximized while hidden: its restore rect is the caption-visible one, so the restore shows the caption.
pub fn titlebar_maximized_then_restored_shows_caption(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar maximized");
    hide_caption(&w)?;
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("after the maximize: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    settles(|| caption_on_screen(&w)).map_err(|e| format!("after the restore: {e}"))?;
    caption_line(&w, "uncover", "reason=maximized")?;
    finish(&s)
}

/// A screen now above: the caption would show there, so it comes back, and a new hide is refused.
pub fn titlebar_screen_above_uncovers(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar screen above");
    let monitor = w.monitor();
    ensure!(
        monitor == PRIMARY_SCREEN,
        "set-up: the window's screen is {monitor:?}, want the primary one at {PRIMARY_SCREEN:?}"
    );
    hide_caption(&w)?;
    let above = ScreenAbove::arrange()?;
    wait_for(TIMEOUT, || {
        caption_line(&w, "uncover", "reason=display")?;
        let top = w.frame().top;
        ensure!(top >= 0, "the frame's top is at {top}, above the screen");
        Ok(())
    })
    .map_err(|e| format!("with a screen above: {e}"))?;
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || caption_line(&w, "skip", "reason=screen-near"))
        .map_err(|e| format!("a second hide with a screen above: {e}"))?;
    drop(above);
    let left = screens();
    ensure!(
        left.iter().any(|s| !s.primary && s.rect == LEFT_SCREEN),
        "the other screen is not back at {LEFT_SCREEN:?}: {left:?}"
    );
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
const NEUTRAL: POINT = POINT {
    x: (PRIMARY_SCREEN.left + PRIMARY_SCREEN.right) / 2,
    y: (PRIMARY_SCREEN.top + PRIMARY_SCREEN.bottom) / 2,
};

/// Parks the pointer at [`NEUTRAL`] when the scenario ends, however it ends.
struct Park;

impl Drop for Park {
    fn drop(&mut self) {
        try_move_to(NEUTRAL);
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
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar reveal");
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
    finish(&s)
}

/// A touch of the top edge shorter than the dwell shows nothing; resting there does.
pub fn titlebar_quick_touch_does_not_reveal(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar quick touch");
    let height = hide_caption(&w)?;
    for tried in 1..=2 {
        let before = caption_lines(&w, "reveal").len();
        let touched = Instant::now();
        move_to(top_of(&w));
        thread::sleep(Duration::from_millis(100));
        move_to(middle_of(&w));
        let gap = touched.elapsed();
        if gap < QUICK {
            holds(Duration::from_secs(1), || {
                hidden(&w, height)?;
                let reveals = caption_lines(&w, "reveal");
                ensure!(
                    reveals.len() == before,
                    "a touch of {} ms showed the bar: {reveals:?}",
                    gap.as_millis()
                );
                Ok(())
            })?;
            break;
        }
        // Too slow to be a quick touch: the bar may show and hide again; tried once more.
        thread::sleep(REVEAL_DWELL + SLIDE + HIDE_DELAY + SLIDE);
        wait_for(HIDE_WITHIN, || hidden(&w, height))?;
        if tried == 2 {
            note(format!(
                "inconclusive: the driver took {} ms (twice) for a touch of 100 ms",
                gap.as_millis()
            ));
        }
    }
    // The edge works in this run: the quick touch showing nothing means something.
    reveal(&w, height)?;
    finish(&s)
}

pub fn titlebar_hides_when_pointer_leaves(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar leave");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    move_to(middle_of(&w));
    wait_for(HIDE_WITHIN, || {
        hidden(&w, height)?;
        any_line(&w, "hide")
    })?;
    finish(&s)
}

pub fn titlebar_stays_while_pointer_on_caption(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar stay");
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
    finish(&s)
}

/// An open menu keeps the bar, though the pointer left it; closed, the bar goes.
pub fn titlebar_open_menu_keeps_it(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = helper("e2e titlebar open menu", "--menu");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    // SAFETY: plain query.
    let menu_bar = unsafe { GetSystemMetrics(SM_CYMENU) };
    let _menus = CloseMenus(window_pid(w.hwnd()));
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
    finish(&s)
}

/// Review Focus 2: Alt+F shows the bar, and the menu opens on the screen, not above it.
pub fn titlebar_menu_key_reveals(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = helper("e2e titlebar menu key", "--menu");
    let height = hide_caption(&w)?;
    move_to(middle_of(&w));
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    let pid = window_pid(w.hwnd());
    let _menus = CloseMenus(pid);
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
    finish(&s)
}

/// Each screen's top edge shows only the window on that screen.
pub fn titlebar_each_screen_reveals_its_own(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let primary = TestWindow::open("e2e titlebar screen primary");
    let left = TestWindow::open("e2e titlebar screen left");
    left.place(-900, 100, 700, 500);
    ensure!(
        left.monitor() == LEFT_SCREEN && primary.monitor() == PRIMARY_SCREEN,
        "set-up: the windows are on {:?} and {:?}, want {LEFT_SCREEN:?} and {PRIMARY_SCREEN:?}",
        left.monitor(),
        primary.monitor()
    );
    // The left one first: a single zone for the last hidden window would miss it.
    let left_height = hide_caption(&left)?;
    let primary_height = hide_caption(&primary)?;
    reveal(&left, left_height)?;
    holds(Duration::from_secs(1), || {
        hidden(&primary, primary_height)?;
        none_of(&primary, &["reveal"])
    })
    .map_err(|e| format!("the primary screen's window: {e}"))?;
    finish(&s)
}

/// R9: with animation off the bar shows at once, in one move.
pub fn titlebar_reveal_instant_when_animation_off(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&instant_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar instant");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let lines = caption_lines(&w, "reveal");
    ensure!(
        lines.len() == 1 && has(&lines[0], "slide_ms=0") && has(&lines[0], "steps=1"),
        "want one `caption reveal … slide_ms=0 steps=1` line: {lines:?}"
    );
    finish(&s)
}

/// R3: an own title bar stays, and the top edge does nothing to it.
pub fn titlebar_own_title_bar_ignores_top_edge(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    // A system caption on the left screen shows the top edge works in this run.
    let system = TestWindow::open("e2e titlebar own control");
    system.place(-900, 100, 700, 500);
    let w = helper("e2e titlebar own edge", "--own-caption");
    ensure!(
        system.monitor() == LEFT_SCREEN && w.monitor() == PRIMARY_SCREEN,
        "set-up: the windows are on {:?} and {:?}, want {LEFT_SCREEN:?} and {PRIMARY_SCREEN:?}",
        system.monitor(),
        w.monitor()
    );
    let system_height = hide_caption(&system)?;
    post_titlebar_test(w.hwnd(), true);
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
    finish(&s)
}

/// Review Focus 4: the pointer parked at the top edge before the hide, and no move after it.
pub fn titlebar_pointer_already_at_top_reveals(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar parked");
    let height = w.client_on_screen().top - w.frame().top;
    move_to(top_of(&w));
    post_titlebar_test(w.hwnd(), true);
    wait_for(TIMEOUT, || {
        caption_line(&w, "conceal", &format!("height={height}"))
    })?;
    wait_for(REVEAL_WITHIN, || {
        shown(&w, height)?;
        any_line(&w, "reveal")
    })?;
    finish(&s)
}

/// R8: dragging the revealed caption lets go; the window stays where it was dropped.
pub fn titlebar_drag_lets_go(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar drag");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let before = w.frame();
    let from = w.caption_point();
    drag(
        from,
        POINT {
            x: from.x,
            y: from.y + 200,
        },
    );
    let dropped = |w: &TestWindow| {
        let frame = w.frame();
        ensure!(
            frame.top.abs_diff(before.top + 200) <= 1 && frame.left.abs_diff(before.left) <= 1,
            "the frame is at {frame:?}, want {before:?} 200 px lower"
        );
        Ok(())
    };
    wait_for(TIMEOUT, || {
        dropped(&w)?;
        caption_line(&w, "letgo", "reason=drag")
    })?;
    holds(OBSERVE, || {
        dropped(&w)?;
        none_of(&w, &["again", "hide"])
    })?;
    finish(&s)
}

/// Ruling M: the client a pixel short at the bottom while the caption stays hidden; then whole again.
pub fn titlebar_uncover_bottom_one_pixel(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar bottom");
    let height = hide_caption(&w)?;
    post_titlebar(w.hwnd(), 2);
    let short = || {
        let (client, monitor, frame) = (w.client_on_screen(), w.monitor(), w.frame());
        let want = RECT {
            bottom: monitor.bottom - 1,
            ..monitor
        };
        ensure!(client == want, "the client is at {client:?}, want {want:?}");
        ensure!(
            frame.top == monitor.top - height,
            "the frame's top is at {}, want {}",
            frame.top,
            monitor.top - height
        );
        none_of(&w, &["letgo", "again"])
    };
    wait_for(TIMEOUT, short).map_err(|e| format!("uncovered: {e}"))?;
    holds(OBSERVE, short).map_err(|e| format!("uncovered: {e}"))?;
    caption_line(&w, "bottom", "on=1")?;
    post_titlebar(w.hwnd(), 3);
    let whole = || {
        hidden(&w, height)?;
        none_of(&w, &["letgo", "again"])
    };
    wait_for(TIMEOUT, whole).map_err(|e| format!("covered again: {e}"))?;
    holds(OBSERVE, whole).map_err(|e| format!("covered again: {e}"))?;
    caption_line(&w, "bottom", "on=0")?;
    finish(&s)
}

/// I2: minimized from the revealed bar: no zone while minimized, and the restore comes back hidden.
pub fn titlebar_minimize_from_revealed_bar(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = TestWindow::open("e2e titlebar minimize");
    let height = hide_caption(&w)?;
    reveal(&w, height)?;
    let screen = w.monitor();
    click_at(w.minimize_button());
    wait_for(TIMEOUT, || {
        ensure!(w.is_minimized(), "the window did not minimize");
        Ok(())
    })?;
    let reveals = caption_lines(&w, "reveal").len();
    let minimized = w.rect();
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
    move_to(NEUTRAL);
    w.restore();
    settles(|| {
        ensure!(!w.is_minimized(), "the window did not restore");
        hidden(&w, height)?;
        none_of(&w, &["letgo", "again", "hide"])
    })
    .map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// Ruling R: a context menu leaves a hidden bar hidden, as on the Mac; the menu bar's own menu shows it.
pub fn titlebar_context_menu_stays_hidden(ctx: &Ctx) -> Result<(), String> {
    set_titlebar_test(true);
    let _app = App::start_with(&ctx.app, Some(&mac_settings()));
    let _park = Park;
    let s = Start::now();
    let w = helper("e2e titlebar context menu", "--menu");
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
    let _menus = CloseMenus(pid);
    chord(&[VK_MENU, VK_F]);
    wait_for(REVEAL_WITHIN, || shown(&w, height)).map_err(|e| format!("after Alt+F: {e}"))?;
    finish(&s)
}
