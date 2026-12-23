//! M9: a screen that shows a full-screen space lowers its own taskbar, its bottom edge pops it back, nothing stays hidden.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use wingspan::dock::{DWELL, HIDE_AFTER, Marked, parse_journal};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_life::{
    keeper_started, lines_starting, maximized_back, restart_shell, show_all_line,
};
use crate::scenarios_overview::{close_with_esc, open_overview};
use crate::taskbar::{shown, taskbar_on, topmost};
use crate::windows::*;

/// The full-screen app: a renamed copy of the driver, so its window is another app's, in its own process.
pub(crate) const FS_EXE: &str = "e2e-fs.exe";

/// Before the dwell is up the taskbar must not show (the reveal's timings are wingspan's: no patience).
const EARLY: Duration = Duration::from_millis(300);

/// M8 shows every window after an Explorer restart; a new shell's cloak answers within this (G6).
const SHELL_SHOWS: Duration = Duration::from_secs(30);

fn bar_shown(device: &str) -> bool {
    taskbar_on(device).is_some_and(|t| shown(&t))
}

/// Shown and topmost: what a taskbar nobody lowered looks like.
fn bar_back(device: &str) -> bool {
    taskbar_on(device).is_some_and(|t| shown(&t) && topmost(&t))
}

/// What the user sees on top in the middle of that screen's taskbar is something else.
fn bar_lowered(device: &str) -> bool {
    taskbar_on(device).is_some_and(|t| !shown(&t))
}

/// Every screen's taskbar, for a message.
fn bars_text() -> String {
    screens()
        .iter()
        .map(|s| match taskbar_on(&s.device) {
            Some(t) => format!("{} shown={} top={}", s.device, shown(&t), topmost(&t)),
            None => format!("{} no taskbar", s.device),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `%LOCALAPPDATA%\wingspan\taskbar.journal` of the scenario's wingspan.
fn bar_journal_path() -> Result<PathBuf, String> {
    app_local()
        .map(|local| local.join("wingspan").join("taskbar.journal"))
        .ok_or_else(|| "no wingspan was started".to_owned())
}

fn bar_journal() -> Vec<Marked> {
    bar_journal_path()
        .and_then(|path| fs::read_to_string(path).map_err(|e| e.to_string()))
        .map(|text| parse_journal(&text))
        .unwrap_or_default()
}

fn marked_of(w: &TestWindow) -> Marked {
    Marked {
        hwnd: w.hwnd().0 as isize,
        pid: window_pid(w.hwnd()),
        non_rude: 0,
    }
}

/// The primary and the screen left of it (by place), both taskbars shown; a set-up failure otherwise.
fn two_screens() -> Result<(Screen, Screen), String> {
    // wingspan leaves an auto-hiding taskbar to Windows: nothing here could be lowered.
    ensure!(
        !taskbar_auto_hides(),
        "set-up: the guest's taskbar auto-hides"
    );
    let main = primary_screen();
    let side = left_screen().ok_or("set-up: no screen left of the primary")?;
    wait_for(TIMEOUT, || {
        for s in [&main, &side] {
            ensure!(
                bar_shown(&s.device),
                "set-up: {}'s taskbar is not shown ({})",
                s.device,
                bars_text()
            );
        }
        Ok(())
    })?;
    Ok((main, side))
}

/// Another app's window, placed on `on` if given, made full screen by its maximize button.
fn full_screen_app(title: &str, on: Option<&Screen>) -> Result<TestWindow, String> {
    let w = open_app(title, on)?;
    make_full(&w)?;
    Ok(w)
}

/// Opened and placed while no full-screen space is shown where it opens (else it would arrive on one).
fn open_app(title: &str, on: Option<&Screen>) -> Result<TestWindow, String> {
    let exe = renamed_driver(FS_EXE);
    let w = TestWindow::open_helper(
        title,
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    if let Some(screen) = on {
        w.place(screen.rect.left + 124, screen.rect.top + 100, 640, 420);
        ensure!(
            screen_of(w.hwnd()).is_some_and(|now| now.rect == screen.rect),
            "set-up: {title} did not go to {}",
            screen.device
        );
    }
    Ok(w)
}

/// Full screen by its maximize button, as a user does.
pub(crate) fn make_full(w: &TestWindow) -> Result<(), String> {
    w.click_maximize_button();
    full_screen(w)
        .map(|_| ())
        .map_err(|e| format!("set-up: {}: {e}", w.title()))
}

fn wait_lowered(device: &str, what: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(
            bar_lowered(device),
            "{device}'s taskbar is not lowered {what} ({})",
            bars_text()
        );
        Ok(())
    })
}

fn wait_shown(device: &str, what: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(
            bar_shown(device),
            "{device}'s taskbar is not shown {what} ({})",
            bars_text()
        );
        Ok(())
    })
}

/// Each scenario's first check: the base exe never hides, so it fails here.
fn hidden_first(device: &str) -> Result<(), String> {
    wait_lowered(device, "with a full-screen window on it").map_err(|e| format!("set-up: {e}"))
}

fn both_hold_shown(main: &Screen, side: &Screen) -> Result<(), String> {
    holds(OBSERVE, || {
        for s in [main, side] {
            ensure!(
                bar_shown(&s.device),
                "{}'s taskbar is not shown ({})",
                s.device,
                bars_text()
            );
        }
        Ok(())
    })
}

/// Every taskbar shown and the taskbar journal gone, once every full-screen window closed or left.
fn nothing_left() -> Result<(), String> {
    let path = bar_journal_path()?;
    wait_for(TIMEOUT, || {
        for s in screens() {
            ensure!(
                bar_shown(&s.device),
                "at the end: {}'s taskbar is not shown ({})",
                s.device,
                bars_text()
            );
        }
        ensure!(
            !path.exists(),
            "at the end: the taskbar journal still lists {:?}",
            bar_journal()
        );
        Ok(())
    })
}

pub(crate) fn middle_of(r: RECT) -> POINT {
    POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    }
}

/// The middle of the screen's last pixel row.
fn edge_of(s: &Screen) -> POINT {
    POINT {
        x: (s.rect.left + s.rect.right) / 2,
        y: s.rect.bottom - 1,
    }
}

/// Before a click on the taskbar of a screen that shows a full screen: the pointer rests on its bottom row till it is up, as a user's does.
pub(crate) fn reveal_taskbar(s: &Screen) -> Result<(), String> {
    move_to(edge_of(s));
    ensure!(
        wait_until(TIMEOUT, || bar_shown(&s.device)),
        "set-up: {}'s taskbar did not come up with the pointer on its bottom row ({})",
        s.device,
        bars_text()
    );
    Ok(())
}

/// Absolute input can land a pixel off: the pointer must really be on the screen's last row.
fn on_bottom_row(s: &Screen) -> Result<(), String> {
    let mut p = POINT::default();
    // SAFETY: plain query into a POINT that outlives it.
    let _ = unsafe { GetCursorPos(&mut p) };
    let r = s.rect;
    ensure!(
        p.y == r.bottom - 1 && p.x >= r.left && p.x < r.right,
        "set-up: the pointer is at ({}, {}), not on {}'s bottom row",
        p.x,
        p.y,
        s.device
    );
    Ok(())
}

/// When, after `since`, a look that began then first saw `cond`, if not past `limit` (a timing: no patience).
fn first_within(
    since: Instant,
    limit: Duration,
    mut cond: impl FnMut() -> bool,
) -> Option<Duration> {
    loop {
        let at = since.elapsed();
        if cond() {
            return (at <= limit).then_some(at);
        }
        if at >= limit {
            return None;
        }
        thread::sleep(poll_interval());
    }
}

/// The pointer rests on the bottom row: not shown by [`EARLY`], shown by `DWELL` + 500 ms, A's frame held.
fn reveal(s: &Screen, a: &TestWindow) -> Result<Duration, String> {
    let frame = a.frame();
    let at = Instant::now();
    move_to(edge_of(s));
    let early = first_within(at, EARLY, || bar_shown(&s.device));
    on_bottom_row(s)?;
    if let Some(t) = early.filter(|&t| t < EARLY) {
        return Err(format!(
            "{}'s taskbar shown {} ms after the pointer reached its bottom row, before the dwell",
            s.device,
            t.as_millis()
        ));
    }
    let limit = DWELL + Duration::from_millis(500);
    let up = first_within(at, limit, || bar_shown(&s.device)).ok_or_else(|| {
        format!(
            "{}'s taskbar not shown {} ms after the pointer reached its bottom row ({})",
            s.device,
            limit.as_millis(),
            bars_text()
        )
    })?;
    let now = a.frame();
    ensure!(
        near(now, frame),
        "the reveal resized A: its frame was {frame:?}, now {now:?}"
    );
    Ok(up)
}

/// The pointer leaves for the middle: lowered within `HIDE_AFTER` + 500 ms, A's frame held.
fn conceal(s: &Screen, a: &TestWindow) -> Result<Duration, String> {
    let frame = a.frame();
    move_to(middle_of(s.rect));
    // From when the pointer is off the row, as wingspan counts: a loaded guest lands the move late.
    let r = s.rect;
    let mut p = POINT::default();
    ensure!(
        wait_until(TIMEOUT, || {
            // SAFETY: plain query into a POINT that outlives it.
            let _ = unsafe { GetCursorPos(&mut p) };
            p.y != r.bottom - 1
        }),
        "set-up: the pointer is still on {}'s bottom row at ({}, {})",
        s.device,
        p.x,
        p.y
    );
    let at = Instant::now();
    let limit = HIDE_AFTER + Duration::from_millis(500);
    let Some(down) = first_within(at, limit, || bar_lowered(&s.device)) else {
        let then = bars_text();
        // When it did lower, if at all: the failure never disagrees with the note of a run that passed.
        let late = first_within(at, limit + TIMEOUT, || bar_lowered(&s.device));
        return Err(format!(
            "{}'s taskbar not lowered {} ms after the pointer left its bottom row ({then}); {}",
            s.device,
            limit.as_millis(),
            late.map_or_else(
                || format!("still not at {} ms", (limit + TIMEOUT).as_millis()),
                |t| format!("lowered at {} ms", t.as_millis())
            )
        ));
    };
    let now = a.frame();
    ensure!(
        near(now, frame),
        "A's frame changed: it was {frame:?}, now {now:?}"
    );
    Ok(down)
}

/// Samples one screen's taskbar every poll on a thread of its own, from `start` until `stop`.
struct ShownWatch {
    stop: Arc<AtomicBool>,
    seen: Option<JoinHandle<Vec<u128>>>,
}

impl ShownWatch {
    fn start(device: &str) -> ShownWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let device = device.to_owned();
        let seen = thread::spawn(move || {
            let started = Instant::now();
            let mut seen = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                if !bar_shown(&device) {
                    seen.push(started.elapsed().as_millis());
                }
                thread::sleep(poll_interval());
            }
            seen
        });
        ShownWatch {
            stop,
            seen: Some(seen),
        }
    }

    /// An error naming the first times the taskbar was not shown.
    fn stop(mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        let seen = self
            .seen
            .take()
            .map(|t| t.join().unwrap_or_default())
            .unwrap_or_default();
        ensure!(
            seen.is_empty(),
            "its taskbar was not shown {} times, at {:?} ms",
            seen.len(),
            &seen[..seen.len().min(5)]
        );
        Ok(())
    }
}

impl Drop for ShownWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.seen.take() {
            let _ = t.join();
        }
    }
}

pub fn taskbar_hides_on_fullscreen_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let watch = ShownWatch::start(&side.device);
    let mut a = full_screen_app("e2e taskbar A", None)?;
    let lowered = wait_lowered(&main.device, "with A full screen on it").and_then(|()| {
        holds(OBSERVE, || {
            ensure!(
                bar_lowered(&main.device),
                "{}'s taskbar came back ({})",
                main.device,
                bars_text()
            );
            Ok(())
        })
    });
    let watched = watch.stop();
    lowered?;
    watched.map_err(|e| format!("{}, the other screen: {e}", side.device))?;
    let hide = format!("taskbar: hide screen={} ", main.device);
    ensure!(
        log_lines().iter().any(|l| l.starts_with(&hide)),
        "no `{hide}…` line: {:?}",
        lines_starting("taskbar:")
    );
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_hides_on_left_screen_only(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let watch = ShownWatch::start(&main.device);
    let mut a = full_screen_app("e2e taskbar left A", Some(&side))?;
    let lowered = wait_lowered(&side.device, "with A full screen on it");
    let watched = watch.stop();
    lowered?;
    watched.map_err(|e| format!("{}, the primary: {e}", main.device))?;
    let class = taskbar_on(&side.device).map(|t| t.class);
    ensure!(
        class.as_deref() == Some("Shell_SecondaryTrayWnd"),
        "the lowered taskbar on {} is {class:?}, want Shell_SecondaryTrayWnd",
        side.device
    );
    let hide = format!("taskbar: hide screen={} ", side.device);
    ensure!(
        log_lines().iter().any(|l| l.starts_with(&hide)),
        "no `{hide}…` line: {:?}",
        lines_starting("taskbar:")
    );
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_both_screens_fullscreen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let mut a = open_app("e2e taskbar both A", None)?;
    let mut b = open_app("e2e taskbar both B", Some(&side))?;
    make_full(&a)?;
    hidden_first(&main.device)?;
    make_full(&b)?;
    wait_lowered(&side.device, "with B full screen on it")?;
    ensure!(
        bar_lowered(&main.device),
        "{}'s taskbar came back when B went full screen on {} ({})",
        main.device,
        side.device,
        bars_text()
    );
    leave_by_api(&b);
    wait_shown(&side.device, "after B left full screen")?;
    holds(OBSERVE, || {
        ensure!(
            bar_shown(&side.device) && bar_lowered(&main.device),
            "after B left: want {} shown and {} lowered ({})",
            side.device,
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    b.close();
    a.close();
    nothing_left()?;
    finish(&s)
}

/// M8's per-screen keys show the normal space and A's again.
pub fn taskbar_returns_on_normal_space(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar keys A", None)?;
    hidden_first(&main.device)?;
    move_to(middle_of(main.rect));
    let before = shown_lines(&main.device).len();
    chord(&[VK_LWIN, VK_CONTROL, VK_LEFT]);
    wait_for(TIMEOUT, || {
        let lines = shown_lines(&main.device);
        ensure!(
            lines
                .get(before..)
                .is_some_and(|new| new.iter().any(|l| field(l, "kind") == Some("normal"))),
            "keys: no `space shown screen={} … kind=normal` line after Win+Ctrl+Left",
            main.device
        );
        Ok(())
    })?;
    wait_shown(&main.device, "on its normal space")?;
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    wait_lowered(&main.device, "back on A's full-screen space")?;
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_returns_when_fullscreen_ends(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar ends A", None)?;
    hidden_first(&main.device)?;
    leave_by_api(&a);
    wait_shown(&main.device, "after A left full screen")?;
    holds(OBSERVE, || {
        ensure!(
            bar_shown(&main.device),
            "{}'s taskbar went again ({})",
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_returns_when_fullscreen_window_closes(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar closes A", None)?;
    hidden_first(&main.device)?;
    let line = marked_of(&a);
    let listed = bar_journal();
    ensure!(
        listed.contains(&line),
        "the taskbar journal has no line for A before the close: {listed:?}"
    );
    a.close();
    wait_shown(&main.device, "after A closed")?;
    wait_for(TIMEOUT, || {
        let listed = bar_journal();
        ensure!(
            !listed.contains(&line),
            "the taskbar journal still has A's line: {listed:?}"
        );
        Ok(())
    })?;
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_stays_hidden_with_focus_elsewhere(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let p = TestWindow::open("e2e taskbar plain");
    ensure!(
        screen_of(p.hwnd()).is_some_and(|on| on.rect == main.rect),
        "set-up: the plain window is not on {}",
        main.device
    );
    let mut a = full_screen_app("e2e taskbar focus A", Some(&side))?;
    hidden_first(&side.device)?;
    p.activate();
    holds(OBSERVE, || {
        ensure!(
            bar_lowered(&side.device),
            "{}'s taskbar came back with the focus on {} ({}; foreground {})",
            side.device,
            main.device,
            bars_text(),
            foreground_text()
        );
        Ok(())
    })?;
    a.close();
    nothing_left()?;
    finish(&s)
}

/// The bottom edge of the screen shown full screen, as the Dock comes in full screen.
fn reveal_on(ctx: &Ctx, left: bool) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let on = if left { side } else { main };
    let mut a = full_screen_app("e2e taskbar reveal A", left.then_some(&on))?;
    hidden_first(&on.device)?;
    let up = reveal(&on, &a)?;
    let down = conceal(&on, &a)?;
    note(format!(
        "shown {} ms after the pointer reached the bottom row, lowered {} ms after it left",
        up.as_millis(),
        down.as_millis()
    ));
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_reveal_at_bottom_edge(ctx: &Ctx) -> Result<(), String> {
    reveal_on(ctx, false)
}

pub fn taskbar_reveal_on_left_screen(ctx: &Ctx) -> Result<(), String> {
    reveal_on(ctx, true)
}

pub fn taskbar_reveal_needs_dwell(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar dwell A", None)?;
    hidden_first(&main.device)?;
    let never_shown = || {
        ensure!(
            bar_lowered(&main.device),
            "{}'s taskbar shown after a 100 ms touch of its bottom row ({})",
            main.device,
            bars_text()
        );
        Ok(())
    };
    move_to(edge_of(&main));
    holds(Duration::from_millis(100), never_shown)?;
    on_bottom_row(&main)?;
    move_to(middle_of(main.rect));
    holds(OBSERVE, never_shown)?;
    a.close();
    nothing_left()?;
    finish(&s)
}

/// Under Mission Control the bottom edge brings no taskbar; once it closes, the same resting pointer does.
pub fn taskbar_edge_quiet_under_mission_control(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar mission A", None)?;
    hidden_first(&main.device)?;
    move_to(middle_of(main.rect));
    let reveals = || lines_starting(&format!("taskbar: reveal screen={}", main.device)).len();
    let before = reveals();
    open_overview()?;
    move_to(edge_of(&main));
    on_bottom_row(&main)?;
    holds(DWELL + OBSERVE, || {
        ensure!(
            reveals() == before,
            "the taskbar was revealed under Mission Control ({})",
            bars_text()
        );
        Ok(())
    })?;
    on_bottom_row(&main)?;
    close_with_esc()?;
    wait_shown(&main.device, "after Mission Control closed")?;
    ensure!(reveals() > before, "no `taskbar: reveal` line after it");
    move_to(middle_of(main.rect));
    wait_lowered(&main.device, "with the pointer away")?;
    a.close();
    nothing_left()?;
    finish(&s)
}

/// The middle of the screen's Start button, through UI Automation.
fn start_button(s: &Screen) -> Option<POINT> {
    let r = s.rect;
    taskbar_buttons()
        .into_iter()
        .filter(|b| b.name == "Start")
        .map(|b| middle_of(b.rect))
        .find(|p| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
}

pub fn taskbar_reveal_keeps_for_start(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar start A", None)?;
    hidden_first(&main.device)?;
    reveal(&main, &a)?;
    let button = start_button(&main)
        .ok_or_else(|| format!("set-up: no Start button on {}'s taskbar", main.device))?;
    click_at(button);
    ensure!(
        wait_until(TIMEOUT, start_menu_open),
        "set-up: the Start menu did not open (foreground {})",
        foreground_text()
    );
    move_to(middle_of(main.rect));
    holds(OBSERVE, || {
        ensure!(
            start_menu_open(),
            "set-up: the Start menu closed by itself (foreground {})",
            foreground_text()
        );
        ensure!(
            bar_shown(&main.device),
            "{}'s taskbar went while the Start menu was open ({})",
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    chord(&[VK_ESCAPE]);
    ensure!(
        wait_until(TIMEOUT, || !start_menu_open()),
        "set-up: Esc did not close the Start menu (foreground {})",
        foreground_text()
    );
    // Esc leaves the focus on the taskbar, which Explorer keeps up: the user clicks back into A.
    a.activate();
    // The clock starts once A is in front: activate's click can take a retry after Start.
    let front = Instant::now();
    let limit = HIDE_AFTER + Duration::from_secs(1);
    let down = first_within(front, limit, || bar_lowered(&main.device)).ok_or_else(|| {
        format!(
            "{}'s taskbar not lowered {} ms after A came in front (foreground {}, {})",
            main.device,
            limit.as_millis(),
            foreground_text(),
            bars_text()
        )
    })?;
    holds(OBSERVE, || {
        ensure!(
            bar_lowered(&main.device),
            "{}'s taskbar came back with A focused ({})",
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    note(format!(
        "lowered {} ms after A came in front",
        down.as_millis()
    ));
    a.close();
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_back_after_quit(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    quit_brings_back(ctx, "e2e taskbar quit A", true)
        .map_err(|e| format!("quit mid-reveal: {e}"))?;
    quit_brings_back(ctx, "e2e taskbar quit lowered A", false)
        .map_err(|e| format!("quit lowered: {e}"))?;
    finish(&s)
}

/// A quit with A full screen, mid-reveal or lowered: both taskbars back and topmost, and they stay; the journal gone.
fn quit_brings_back(ctx: &Ctx, title: &str, mid_reveal: bool) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let (main, side) = two_screens()?;
    let a = full_screen_app(title, None)?;
    hidden_first(&main.device)?;
    if mid_reveal {
        // The window is unmarked then, its journal line still there.
        reveal_taskbar(&main)?;
    } else {
        move_to(middle_of(main.rect));
        let listed = bar_journal();
        ensure!(
            bar_lowered(&main.device) && listed.contains(&marked_of(&a)),
            "set-up: before the quit, {}'s taskbar is not lowered or the journal lacks A ({}; {listed:?})",
            main.device,
            bars_text()
        );
    }
    app.quit();
    wait_for(TIMEOUT, || {
        for one in [&main, &side] {
            let bar = taskbar_on(&one.device);
            ensure!(
                bar.as_ref().is_some_and(|t| shown(t) && topmost(t)),
                "after the quit: {}'s taskbar is not shown and topmost ({})",
                one.device,
                bars_text()
            );
        }
        Ok(())
    })?;
    move_to(middle_of(main.rect));
    a.activate();
    both_hold_shown(&main, &side).map_err(|e| format!("after the quit, A focused: {e}"))?;
    nothing_left()
}

/// Killed with A full screen: M8's keeper shows A, and M9's `after_replay` there unmarks it.
pub fn taskbar_back_after_crash(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let keeper = keeper_started(None)?;
    let a = full_screen_app("e2e taskbar crash A", None)?;
    hidden_first(&main.device)?;
    let killed = Instant::now();
    app.kill();
    let limit = patient(TIMEOUT) + Duration::from_secs(2);
    ensure!(
        first_within(killed, limit, || bar_back(&main.device)
            && bar_back(&side.device))
        .is_some(),
        "keeper: the taskbars are not both shown and topmost {} ms after the kill ({}); keeper lines {:?}",
        limit.as_millis(),
        bars_text(),
        lines_starting("keeper: ")
    );
    // The keeper's unmark, not a taskbar that came back by itself; read before the next start clears the log.
    wait_for(TIMEOUT, || {
        let recovered = lines_starting("taskbar: recovered");
        ensure!(
            recovered == ["taskbar: recovered n=1"],
            "`taskbar: recovered` lines {recovered:?}, want the keeper's [\"taskbar: recovered n=1\"] (keeper lines {:?})",
            lines_starting("keeper: ")
        );
        ensure!(
            !process_alive(keeper),
            "the keeper (pid {keeper}) still runs"
        );
        Ok(())
    })
    .map_err(|e| format!("after the kill: {e}"))?;
    ensure!(
        a.is_visible() && !is_cloaked(a.hwnd()),
        "A is not visible after the kill"
    );
    a.activate();
    both_hold_shown(&main, &side).map_err(|e| format!("after the kill, A focused: {e}"))?;
    let path = bar_journal_path()?;
    ensure!(
        wait_until(TIMEOUT, || !path.exists()),
        "after the kill: the taskbar journal still lists {:?}",
        bar_journal()
    );
    let again = App::start_again(&ctx.app);
    log_goes_quiet()?;
    let recovered = lines_starting("taskbar: recovered");
    ensure!(
        recovered.is_empty(),
        "the next start found marks the keeper left: {recovered:?}"
    );
    again.quit();
    nothing_left()?;
    finish(&s)
}

/// The keeper killed first, then wingspan: nothing unmarks A till the next start recovers it.
pub fn taskbar_back_after_crash_and_restart(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let keeper = keeper_started(None)?;
    let a = full_screen_app("e2e taskbar restart A", None)?;
    hidden_first(&main.device)?;
    // Else `taskkill /im` may end wingspan first and the keeper unmark A before its own end.
    let gone = Command::new("taskkill")
        .args(["/f", "/pid", &keeper.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("taskkill the keeper: {e}"))?;
    ensure!(
        gone.success() && wait_until(TIMEOUT, || !process_alive(keeper)),
        "set-up: the keeper (pid {keeper}) still runs after taskkill /f /pid ({gone})"
    );
    let killed = Command::new("taskkill")
        .args(["/f", "/im", "wingspan.exe"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("taskkill: {e}"))?;
    ensure!(killed.success(), "taskkill /f /im wingspan.exe: {killed}");
    ensure!(
        app.ends_within(patient(TIMEOUT)).is_some(),
        "wingspan still runs {:?} after taskkill /f /im wingspan.exe",
        patient(TIMEOUT)
    );
    drop(app);
    let line = marked_of(&a);
    let listed = bar_journal();
    ensure!(
        listed.contains(&line),
        "after the kill: the taskbar journal lists {listed:?}, want A's line {line:?}"
    );
    ensure!(
        bar_lowered(&main.device),
        "after the kill: {}'s taskbar is shown already ({}): nothing left for the next start",
        main.device,
        bars_text()
    );
    let again = App::start_again(&ctx.app);
    wait_for(TIMEOUT, || {
        let recovered = lines_starting("taskbar: recovered");
        ensure!(
            recovered == ["taskbar: recovered n=1"],
            "`taskbar: recovered` lines {recovered:?}, want [\"taskbar: recovered n=1\"]"
        );
        Ok(())
    })?;
    a.activate();
    both_hold_shown(&main, &side).map_err(|e| format!("after the next start, A focused: {e}"))?;
    let path = bar_journal_path()?;
    ensure!(
        wait_until(TIMEOUT, || !path.exists()),
        "after the next start: the taskbar journal still lists {:?}",
        bar_journal()
    );
    again.quit();
    nothing_left()?;
    finish(&s)
}

/// M8 Task 5 shows every window after an Explorer restart: A maximized, both taskbars shown, no mark left.
pub fn taskbar_shown_after_explorer_restart(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let a = open_app("e2e taskbar shell A", None)?;
    let old = a.rect();
    make_full(&a)?;
    hidden_first(&main.device)?;
    let back_line = format!("taskbar: back screen={}", main.device);
    let backs = lines_starting(&back_line).len();
    let restarted = restart_shell()?;
    note(restarted.to_string());
    // Never vacuous: M8 showed all for this restart, A left its space, and M9 unmarked it (not a new shell forgetting the mark).
    wait_for(SHELL_SHOWS, || {
        let said = lines_starting("shell: restarted");
        ensure!(
            said == ["shell: restarted; showing every window"],
            "want one `shell: restarted; showing every window` line: {said:?}"
        );
        maximized_back("A", &a, old)?;
        let strip = strip_of(&main.device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.spaces.len() == 1 && !x.spaces[0].1),
            "the last `spaces: {}` line says {strip:?}, want one normal space",
            main.device
        );
        ensure!(
            lines_starting(&back_line).len() > backs,
            "no new `{back_line}` line ({})",
            bars_text()
        );
        for one in [&main, &side] {
            ensure!(
                bar_back(&one.device),
                "{}'s taskbar is not shown and topmost ({})",
                one.device,
                bars_text()
            );
        }
        Ok(())
    })
    .map_err(|e| format!("after Explorer restarted: {e}"))?;
    note(show_all_line("shell restart")?);
    // The minute of re-marks after `TaskbarCreated` must not lower it again.
    a.activate();
    both_hold_shown(&main, &side).map_err(|e| format!("after the restart, A focused: {e}"))?;
    nothing_left()?;
    finish(&s)
}
