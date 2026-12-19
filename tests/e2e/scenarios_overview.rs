//! Mission Control's keys (M10): wingspan takes Win+Tab and Win+Ctrl+Up/Down; the rest stays stock.

use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F24, VK_LWIN, VK_MENU, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, PostMessageW, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
    WTS_SESSION_UNLOCK,
};
use wingspan::settings::Settings;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::windows::*;

/// What `overview::toggle` logs first for a chord the keyboard hook took.
fn asked(word: &str) -> String {
    format!("overview: asked chord={word} by=keys")
}

fn asked_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("overview: asked"))
        .collect()
}

/// `press` gives exactly the `asked` lines for `words`, and nothing else: no Task View, no Start.
fn taken(press: impl FnOnce(), words: &[&str]) -> Result<(), String> {
    let want: Vec<String> = words.iter().map(|w| asked(w)).collect();
    let seen = ForegroundLog::start();
    press();
    let outcome = wait_for(TIMEOUT, || {
        let lines = asked_lines();
        ensure!(lines == want, "asked lines {lines:?}, want {want:?}");
        Ok(())
    })
    .and_then(|()| {
        holds(OBSERVE, || {
            ensure!(!task_view_open(), "Task View opened");
            ensure!(!start_menu_open(), "the Start menu opened");
            let lines = asked_lines();
            ensure!(lines == want, "asked lines {lines:?}, want {want:?}");
            Ok(())
        })
    });
    let foregrounds = seen.stop();
    let stock = close_stock();
    outcome?;
    let shown: Vec<String> = foregrounds
        .iter()
        .filter(|&&h| is_start_menu(h) || is_task_view(h))
        .map(|&h| describe(h))
        .collect();
    ensure!(shown.is_empty(), "stock Windows answered: {shown:?}");
    stock?;
    nothing_held()
}

/// Closes Task View or the Start menu, if open; an error says which was.
fn close_stock() -> Result<(), String> {
    let open = if task_view_open() {
        "Task View"
    } else if start_menu_open() {
        "the Start menu"
    } else {
        return Ok(());
    };
    chord(&[VK_ESCAPE]);
    wait_until(TIMEOUT, || !task_view_open() && !start_menu_open());
    Err(format!("{open} was open"))
}

fn nothing_held() -> Result<(), String> {
    let held = release_held_input();
    ensure!(held.is_empty(), "left held down: {}", held.join(", "));
    Ok(())
}

/// Win+Tab opens stock Task View, and Esc closes it.
fn stock_task_view() -> Result<(), String> {
    chord(&[VK_LWIN, VK_TAB]);
    let opened = wait_until(TIMEOUT, task_view_open);
    let was = foreground_text();
    if !opened {
        let _ = close_stock();
    }
    ensure!(opened, "Win+Tab did not open Task View (foreground: {was})");
    note(format!("Task View: {was}"));
    chord(&[VK_ESCAPE]);
    ensure!(
        wait_until(TIMEOUT, || !task_view_open()),
        "Esc did not close Task View"
    );
    nothing_held()
}

pub fn win_tab_is_taken(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab");
    taken(|| chord(&[VK_LWIN, VK_TAB]), &["mission"])?;
    finish(&s)
}

pub fn win_ctrl_up_down_are_taken(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e win ctrl up down");
    taken(
        || {
            chord(&[VK_LWIN, VK_CONTROL, VK_UP]);
            chord(&[VK_LWIN, VK_CONTROL, VK_DOWN]);
        },
        &["mission", "app-windows"],
    )?;
    ensure!(
        !w.is_maximized() && !w.is_minimized(),
        "the keys reached the window"
    );
    finish(&s)
}

/// Auto-repeat: three Tab presses with no Tab up between, Win held throughout.
pub fn win_tab_repeat_toggles_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab repeat");
    taken(
        || {
            send(
                &[
                    key(VK_LWIN, false),
                    key(VK_TAB, false),
                    key(VK_TAB, false),
                    key(VK_TAB, false),
                    key(VK_TAB, true),
                    key(VK_LWIN, true),
                ],
                "keys",
            );
        },
        &["mission"],
    )?;
    finish(&s)
}

pub fn win_tab_paused_is_stock(ctx: &Ctx) -> Result<(), String> {
    let paused = wingspan::settings::render(&Settings {
        enabled: false,
        ..defaults()
    });
    let _app = App::start_with(&ctx.app, Some(&paused));
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab paused");
    stock_task_view()?;
    let lines = asked_lines();
    ensure!(lines.is_empty(), "wingspan took it: {lines:?}");
    finish(&s)
}

pub fn alt_tab_untouched(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e alt tab a");
    let b = TestWindow::open("e2e alt tab b");
    b.activate();
    ensure!(
        wait_until(TIMEOUT, || foreground() == b.hwnd()),
        "set-up: B is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_MENU, VK_TAB]);
    ensure!(
        wait_until(TIMEOUT, || foreground() == a.hwnd()),
        "Alt+Tab did not bring A to the front (foreground: {})",
        foreground_text()
    );
    let lines = asked_lines();
    ensure!(lines.is_empty(), "wingspan took it: {lines:?}");
    nothing_held()?;
    finish(&s)
}

/// Without its keyboard hook wingspan takes no chord: Win+Tab is Task View.
pub fn keys_hook_failure_falls_back(ctx: &Ctx) -> Result<(), String> {
    set_no_keys_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e no keys hook");
    stock_task_view()?;
    let lines = log_lines();
    ensure!(
        lines
            .iter()
            .any(|l| l.starts_with("keys: hook unavailable")),
        "no `keys: hook unavailable` line: {lines:?}"
    );
    let asked = asked_lines();
    ensure!(asked.is_empty(), "wingspan took it: {asked:?}");
    finish(&s)
}

/// How long wingspan's keys thread may take to see a lost hook (it checks every 3 s).
const HOOK_CHECK: Duration = Duration::from_secs(10);

/// Windows can remove the hook without a word: raw input unseen by it sets it again; so do unlock and resume.
pub fn keys_hook_lost_is_set_again(ctx: &Ctx) -> Result<(), String> {
    set_keys_hook_lost(true);
    // Unlock and resume, posted to wingspan's window, reach the keyboard hook with no Fill hook.
    set_no_fill_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e keys hook lost");
    let said = |line: &str| log_lines().iter().any(|l| l == line);
    ensure!(
        wait_until(HOOK_CHECK, || {
            // F24: a key no app answers.
            chord(&[VK_F24]);
            thread::sleep(Duration::from_millis(100));
            said("keys: hook lost; set again")
        }),
        "no `keys: hook lost; set again` line while keys were typed: {:?}",
        log_lines()
    );
    taken(|| chord(&[VK_LWIN, VK_TAB]), &["mission"])
        .map_err(|e| format!("after the hook was set again: {e}"))?;
    let window = app_window().ok_or("wingspan's window is gone")?;
    for (message, wparam, line) in [
        (
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK,
            "keys: hook set again after unlock",
        ),
        (
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC,
            "keys: hook set again after resume",
        ),
    ] {
        // SAFETY: posting to wingspan's window; no pointers.
        unsafe { PostMessageW(window, message, WPARAM(wparam as usize), LPARAM(0)) }
            .map_err(|e| format!("post to wingspan: {e}"))?;
        ensure!(
            wait_until(TIMEOUT, || said(line)),
            "no {line:?} line: {:?}",
            log_lines()
        );
    }
    finish(&s)
}
