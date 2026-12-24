//! M9: a screen that shows a full-screen space lowers its own taskbar, its bottom edge pops it back, nothing stays hidden.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetPropW, RemovePropW, SetPropW};
use windows::core::{PCWSTR, w};
use wingspan::dock::{DWELL, HIDE_AFTER, Marked, parse_journal};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_anim::settled_anim_lines;
use crate::scenarios_apps::{
    CALCULATOR, CHROME, EXPLORER, NOTEPAD, RealApp, click_maximize_spot, open,
};
use crate::scenarios_core::{maximize_by_api, restore_by_api};
use crate::scenarios_life::{
    keeper_started, lines_starting, maximized_back, restart_shell, show_all_line, sign_out_asked,
    sign_out_called_off,
};
use crate::scenarios_overview::{
    close_lines, close_with_esc, closed, open_expanded, open_overview,
};
use crate::scenarios_titlebar::hidden;
use crate::taskbar::{on_top, shown, taskbar_on, topmost};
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
            Some(t) => format!(
                "{} shown={} top={} over it={}",
                s.device,
                shown(&t),
                topmost(&t),
                on_top(&t).map(class_name).unwrap_or_default()
            ),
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

/// An app's "never full screen" on its window: Notepad and File Explorer set it to 1.
const NON_RUDE: PCWSTR = w!("NonRudeHWND");

/// Its value; 0 without one.
fn non_rude(w: &TestWindow) -> isize {
    // SAFETY: plain query.
    unsafe { GetPropW(w.hwnd(), NON_RUDE) }.0 as isize
}

/// As its app would.
fn set_non_rude(w: &TestWindow, value: isize) -> Result<(), String> {
    // SAFETY: a plain number under a name; no pointer is read through it.
    unsafe { SetPropW(w.hwnd(), NON_RUDE, HANDLE(value as *mut _)) }
        .map_err(|e| format!("set-up: set NonRudeHWND: {e}"))
}

fn wait_non_rude(w: &TestWindow, want: isize, when: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let now = non_rude(w);
        ensure!(
            now == want,
            "{when}: {}'s NonRudeHWND is {now}, want {want}",
            w.title()
        );
        Ok(())
    })
}

/// Off its window, and the journal knows its value.
fn taken_off(w: &TestWindow, value: isize, when: &str) -> Result<(), String> {
    wait_non_rude(w, 0, when)?;
    let want = Marked {
        non_rude: value,
        ..marked_of(w)
    };
    wait_for(TIMEOUT, || {
        let listed = bar_journal();
        ensure!(
            listed == [want],
            "{when}: the taskbar journal lists {listed:?}, want [{want:?}]"
        );
        Ok(())
    })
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
    // Windows brings a taskbar back a moment after a leave.
    for s in [main, side] {
        wait_shown(&s.device, "again")?;
    }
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

/// A's frame once its animation is over and its title bar is where it stays: the same for 300 ms.
fn settled_frame(a: &TestWindow) -> Result<RECT, String> {
    settled_anim_lines()?;
    wait_for(TIMEOUT, || {
        let frame = a.frame();
        thread::sleep(Duration::from_millis(300));
        let now = a.frame();
        ensure!(now == frame, "A still moves: {frame:?}, then {now:?}");
        Ok(frame)
    })
}

/// The pointer rests on the bottom row: not shown by [`EARLY`], shown by `DWELL` + 500 ms, A's frame held.
fn reveal(s: &Screen, a: &TestWindow) -> Result<Duration, String> {
    let frame = settled_frame(a)?;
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

/// The user's auto-hide switched on: a full screen marks nothing. Switched off: the next one lowers the taskbar again.
pub fn taskbar_that_hides_itself_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    {
        let _hiding = AutoHide::primary()?;
        let mut a = full_screen_app("e2e taskbar auto-hide", None)?;
        let left = || {
            let ours = lines_starting("taskbar: left to Windows (auto-hide) ");
            ensure!(
                ours.len() == 1,
                "want one `left to Windows` line: {:?}",
                lines_starting("taskbar:")
            );
            let marks = bar_journal();
            ensure!(marks.is_empty(), "the taskbar journal lists {marks:?}");
            Ok(())
        };
        wait_for(TIMEOUT, left)?;
        holds(OBSERVE, left).map_err(|e| format!("later: {e}"))?;
        a.close();
    }
    wait_shown(&main.device, "with auto-hide off again")?;
    let mut b = full_screen_app("e2e taskbar auto-hide off", None)?;
    wait_lowered(&main.device, "with auto-hide off again")?;
    b.close();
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

/// A sign-out called off: the taskbar is back meanwhile, then a full screen hides it and the bottom edge brings it up as before.
pub fn taskbar_hides_after_a_called_off_sign_out(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar sign-out A", None)?;
    hidden_first(&main.device)?;
    let window = app.window()?;
    ensure!(sign_out_asked(window), "wingspan refused the sign-out");
    wait_shown(&main.device, "once the sign-out is asked for")?;
    sign_out_called_off(window);
    restore_by_api(&a);
    ensure!(
        wait_until(TIMEOUT, || !a.is_maximized()),
        "set-up: A stays maximized"
    );
    // wingspan logs nothing when it sees an untracked window restored.
    thread::sleep(OPEN_WAIT);
    make_full(&a)?;
    wait_lowered(
        &main.device,
        "with a full screen after the called-off sign-out",
    )?;
    // Its title bar goes a moment later: a reveal then would seem to resize it.
    wait_for(TIMEOUT, || {
        ensure!(a.frame().top < main.rect.top, "set-up: A's title bar shows");
        Ok(())
    })?;
    let up = reveal(&main, &a)?;
    let down = conceal(&main, &a)?;
    note(format!(
        "up in {} ms, down in {} ms",
        up.as_millis(),
        down.as_millis()
    ));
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

/// The title bar still hidden, the client's bottom a pixel short of the screen's.
fn hidden_and_uncovered(w: &TestWindow, height: i32) -> Result<(), String> {
    let (client, monitor) = (w.client_on_screen(), w.monitor());
    let want = RECT {
        bottom: monitor.bottom - 1,
        ..monitor
    };
    ensure!(client == want, "the client is at {client:?}, want {want:?}");
    ensure!(
        w.frame().top == monitor.top - height,
        "the frame's top is at {}, want {} ({height} px above the screen)",
        w.frame().top,
        monitor.top - height
    );
    Ok(())
}

/// A window with its system title bar hidden (M11) and its taskbar lowered; the title bar's height and the old frame.
fn hidden_title_bar_app(title: &str, main: &Screen) -> Result<(TestWindow, i32, RECT), String> {
    let a = open_app(title, None)?;
    let old = a.frame();
    let height = a.client_on_screen().top - a.frame().top;
    make_full(&a)?;
    hidden_first(&main.device)?;
    wait_for(TIMEOUT, || hidden(&a, height)).map_err(|e| format!("set-up: {e}"))?;
    Ok((a, height, old))
}

pub fn taskbar_reveal_over_hidden_title_bar(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let (mut a, height, _) = hidden_title_bar_app("e2e taskbar over A", &main)?;
    reveal(&main, &a)?;
    holds(OBSERVE, || {
        ensure!(
            bar_shown(&main.device),
            "{}'s taskbar went with the pointer on its bottom row ({})",
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    wait_for(TIMEOUT, || hidden_and_uncovered(&a, height))?;
    conceal(&main, &a)?;
    wait_for(TIMEOUT, || hidden(&a, height)).map_err(|e| format!("the pointer away: {e}"))?;
    a.close();
    nothing_left()?;
    finish(&s)
}

/// The same over an app that draws its own title bar, with and without `WS_CAPTION`.
pub fn taskbar_reveal_over_own_title_bar(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let exe = renamed_driver(FS_EXE);
    // Without a caption wingspan places the window only if it settled off its screen (M11).
    let kinds: [(&[&str], bool); 3] = [
        (&["--own-caption"], true),
        (&["--custom-frame"], true),
        (&["--custom-frame", "--captionless"], false),
    ];
    for (flags, placed) in kinds {
        over_own_title_bar(&main, &exe, flags, placed)
            .map_err(|e| format!("{}: {e}", flags.join(" ")))?;
    }
    nothing_left()?;
    finish(&s)
}

fn over_own_title_bar(
    main: &Screen,
    exe: &Path,
    flags: &[&str],
    placed: bool,
) -> Result<(), String> {
    let mut a = TestWindow::open_helper(
        "e2e taskbar own A",
        &Helper {
            exe: Some(exe),
            flags,
            ..Helper::default()
        },
    );
    move_to(middle_of(main.rect));
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("set-up: {e}"))?;
    hidden_first(&main.device)?;
    let client = |bottom: i32| {
        let (now, monitor) = (a.client_on_screen(), a.monitor());
        let want = RECT { bottom, ..monitor };
        ensure!(now == want, "the client is at {now:?}, want {want:?}");
        Ok(())
    };
    wait_for(TIMEOUT, || client(main.rect.bottom)).map_err(|e| format!("set-up: {e}"))?;
    reveal(main, &a)?;
    holds(OBSERVE, || {
        ensure!(
            bar_shown(&main.device),
            "the taskbar went ({})",
            bars_text()
        );
        Ok(())
    })?;
    wait_for(TIMEOUT, || {
        client(main.rect.bottom - 1).or_else(|e| match placed {
            true => Err(e),
            false => client(main.rect.bottom),
        })
    })?;
    conceal(main, &a)?;
    wait_for(TIMEOUT, || client(main.rect.bottom))?;
    a.close();
    wait_shown(&main.device, "after the window closed")
}

/// Another space, then a leave, each during a reveal: the bottom pixel comes back with neither.
pub fn taskbar_reveal_undone_when_fullscreen_goes(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let (mut a, height, old) = hidden_title_bar_app("e2e taskbar undone A", &main)?;
    reveal(&main, &a)?;
    wait_for(TIMEOUT, || hidden_and_uncovered(&a, height))?;
    chord(&[VK_LWIN, VK_CONTROL, VK_LEFT]);
    wait_for(TIMEOUT, || {
        ensure!(is_cloaked(a.hwnd()), "A is still shown");
        hidden(&a, height)
    })
    .map_err(|e| format!("another space during the reveal: {e}"))?;
    wait_shown(&main.device, "on its normal space")?;
    move_to(middle_of(main.rect));
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    wait_lowered(&main.device, "back on A's full-screen space")?;
    reveal(&main, &a)?;
    wait_for(TIMEOUT, || hidden_and_uncovered(&a, height))?;
    leave_by_api(&a);
    left_full_screen(&a, old).map_err(|e| format!("a leave during the reveal: {e}"))?;
    move_to(middle_of(main.rect));
    wait_shown(&main.device, "after the leave")?;
    // On top again a moment after it shows.
    wait_until(TIMEOUT, || bar_back(&main.device));
    holds(OBSERVE, || {
        ensure!(
            bar_back(&main.device),
            "{}'s taskbar is not back after the leave ({})",
            main.device,
            bars_text()
        );
        ensure!(near(a.frame(), old), "A moved to {:?}", a.frame());
        Ok(())
    })?;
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

/// From A's full-screen space a click on Mission Control's Desktop preview closes it while it covers the whole screen: the taskbar is back on top, and A keeps its space.
pub fn taskbar_back_after_desktop_click_in_mission_control(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = full_screen_app("e2e taskbar desktop click A", None)?;
    hidden_first(&main.device)?;
    let bar = open_expanded(&main.device, main.work)?;
    ensure!(
        bar.previews.len() == 2 && bar.shown == 1 && bar.holds(1, a.hwnd()),
        "set-up: {}'s bar {bar:?}",
        main.device
    );
    let closes = close_lines().len();
    click_at(middle_of(bar.previews[0]));
    closed("preview", closes)?;
    settles(|| {
        ensure!(
            bar_back(&main.device),
            "{}'s taskbar is not back on top after the click on Desktop ({})",
            main.device,
            bars_text()
        );
        ensure!(hidden_by_shell(a.hwnd()), "A is still on screen");
        Ok(())
    })?;
    let bar = open_expanded(&main.device, main.work)?;
    ensure!(
        bar.previews.len() == 2 && bar.shown == 0 && bar.holds(1, a.hwnd()),
        "A's space is not kept: {bar:?}"
    );
    close_with_esc()?;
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
    wait_for(LET_GO, || {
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
    let app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let keeper = keeper_started(None)?;
    let a = full_screen_app("e2e taskbar restart A", None)?;
    hidden_first(&main.device)?;
    // Before wingspan: else the keeper would unmark A, and nothing is left for the next start.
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
    app.kill();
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

/// A real app's taskbar stays down this long: Explorer brought it back within a second over Notepad.
const HELD: Duration = Duration::from_secs(10);

/// Full screen by its maximize button, the taskbar down from the first look on.
fn real_app_full(w: &TestWindow, device: &str) -> Result<(), String> {
    // Past the double-click time of `open`'s click.
    thread::sleep(Duration::from_millis(600));
    click_maximize_spot(w);
    wait_lowered(device, &format!("with {} full screen on it", w.title()))
}

/// A real app full screen: its taskbar stays down but for the bottom edge, the other screen's stays up, and its `own` property is back at the end.
fn real_app_hides(ctx: &Ctx, app: &RealApp, own: isize) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    let (w, _closes) = open(app)?;
    wait_non_rude(&w, own, "set-up")?;
    let old = w.frame();
    let watch = ShownWatch::start(&side.device);
    real_app_full(&w, &main.device)?;
    holds(HELD, || {
        ensure!(
            bar_lowered(&main.device),
            "{}'s taskbar came back over {} ({})",
            main.device,
            w.title(),
            bars_text()
        );
        Ok(())
    })?;
    full_screen(&w)?;
    taken_off(&w, own, "full screen")?;
    let up = reveal(&main, &w)?;
    ensure!(
        non_rude(&w) == 0,
        "the reveal put {}'s NonRudeHWND back",
        w.title()
    );
    let down = conceal(&main, &w)?;
    taken_off(&w, own, "after the reveal")?;
    note(format!(
        "{}: up {} ms, down {} ms",
        w.title(),
        up.as_millis(),
        down.as_millis()
    ));
    watch
        .stop()
        .map_err(|e| format!("{}, the other screen: {e}", side.device))?;
    click_maximize_spot(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the maximize button again: {e}"))?;
    wait_non_rude(&w, own, "after leaving")?;
    both_hold_shown(&main, &side).map_err(|e| format!("after leaving: {e}"))?;
    nothing_left()?;
    finish(&s)
}

pub fn taskbar_hides_under_notepad(ctx: &Ctx) -> Result<(), String> {
    real_app_hides(ctx, &NOTEPAD, 1)
}

pub fn taskbar_hides_under_file_explorer(ctx: &Ctx) -> Result<(), String> {
    real_app_hides(ctx, &EXPLORER, 1)
}

pub fn taskbar_hides_under_calculator(ctx: &Ctx) -> Result<(), String> {
    real_app_hides(ctx, &CALCULATOR, 0)
}

pub fn taskbar_hides_under_chrome(ctx: &Ctx) -> Result<(), String> {
    real_app_hides(ctx, &CHROME, 0)
}

/// Notepad has its property back after a quit, a crash (the keeper) and a crash without the keeper (the next start).
pub fn taskbar_gives_notepad_its_property_back(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    for how in ["quit", "kill", "kill, then start again"] {
        let app = App::start(&ctx.app);
        let (main, side) = two_screens()?;
        let keeper = keeper_started(None)?;
        let (w, _closes) = open(&NOTEPAD)?;
        wait_non_rude(&w, 1, "set-up")?;
        real_app_full(&w, &main.device)?;
        full_screen(&w)?;
        taken_off(&w, 1, how)?;
        let mut again = None;
        match how {
            "quit" => {
                app.quit();
            }
            "kill" => app.kill(),
            _ => {
                let gone = Command::new("taskkill")
                    .args(["/f", "/pid", &keeper.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map_err(|e| format!("taskkill the keeper: {e}"))?;
                ensure!(
                    gone.success() && wait_until(TIMEOUT, || !process_alive(keeper)),
                    "set-up: the keeper (pid {keeper}) still runs ({gone})"
                );
                app.kill();
                taken_off(&w, 1, "killed without a keeper")?;
                again = Some(App::start_again(&ctx.app));
            }
        }
        wait_non_rude(&w, 1, how)?;
        both_hold_shown(&main, &side).map_err(|e| format!("{how}: {e}"))?;
        nothing_left().map_err(|e| format!("{how}: {e}"))?;
        drop(again);
    }
    finish(&s)
}

/// The value put back is the app's own; one the app sets while full screen comes off at the next mark and is the one that stays.
pub fn taskbar_leaves_the_apps_last_property(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, _) = two_screens()?;
    let mut a = open_app("e2e taskbar property A", None)?;
    set_non_rude(&a, 0x2a)?;
    let old = a.frame();
    make_full(&a)?;
    hidden_first(&main.device)?;
    taken_off(&a, 0x2a, "full screen")?;
    leave_by_api(&a);
    // Home before the next click on its maximize button.
    left_full_screen(&a, old)?;
    wait_non_rude(&a, 0x2a, "after leaving")?;
    nothing_left()?;

    make_full(&a)?;
    hidden_first(&main.device)?;
    taken_off(&a, 0x2a, "full screen again")?;
    set_non_rude(&a, 7)?;
    reveal_taskbar(&main)?;
    move_to(middle_of(main.rect));
    taken_off(&a, 7, "set again, then concealed")?;
    wait_lowered(&main.device, "after the property came off again")?;
    // With the window's next move, no reveal needed; it still covers its screen.
    set_non_rude(&a, 8)?;
    let r = a.rect();
    a.place(r.left, r.top, r.right - r.left + 1, r.bottom - r.top + 1);
    taken_off(&a, 8, "set again, then moved")?;
    // Explorer may see the property before wingspan has it off again.
    wait_lowered(&main.device, "set again, then moved")?;
    holds(OBSERVE, || {
        ensure!(
            bar_lowered(&main.device),
            "set again, then moved: {}'s taskbar came back ({})",
            main.device,
            bars_text()
        );
        Ok(())
    })?;
    set_non_rude(&a, 9)?;
    leave_by_api(&a);
    wait_shown(&main.device, "after leaving")?;
    nothing_left()?;
    holds(OBSERVE, || {
        ensure!(
            non_rude(&a) == 9,
            "after leaving: NonRudeHWND is {}, want the app's 9",
            non_rude(&a)
        );
        Ok(())
    })?;
    // SAFETY: the property this scenario set, off its own window.
    let _ = unsafe { RemovePropW(a.hwnd(), NON_RUDE) };
    a.close();
    finish(&s)
}

/// File Explorer's own F11 inside wingspan's full screen, ended by F11 or by leaving: its property is as F11 alone leaves it.
pub fn taskbar_file_explorer_f11_leaves_nothing(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (main, side) = two_screens()?;
    for by_f11 in [true, false] {
        let how = if by_f11 {
            "F11 twice"
        } else {
            "F11, then left"
        };
        let (w, _closes) = open(&EXPLORER)?;
        wait_non_rude(&w, 1, "set-up")?;
        real_app_full(&w, &main.device)?;
        full_screen(&w)?;
        taken_off(&w, 1, how)?;
        w.press_f11();
        holds(OBSERVE, || {
            ensure!(
                bar_lowered(&main.device),
                "{how}: {}'s taskbar came back in F11 ({})",
                main.device,
                bars_text()
            );
            Ok(())
        })?;
        if !by_f11 {
            win(VK_DOWN);
            wait_shown(&main.device, "after Win+Down")?;
            nothing_left()?;
            ensure!(
                non_rude(&w) == 0,
                "{how}: NonRudeHWND is back while File Explorer is in its own full screen"
            );
        }
        w.press_f11();
        // Its F11 may end wingspan's full screen too; else the taskbar goes down again, and the property off.
        if by_f11 && !wait_until(OBSERVE, || !logged("leave", &log_id(&w)).is_empty()) {
            wait_lowered(&main.device, how)?;
            taken_off(&w, 1, how)?;
            note(format!("{how}: still full screen"));
            leave_by_api(&w);
        }
        wait_non_rude(&w, 1, how)?;
        both_hold_shown(&main, &side).map_err(|e| format!("{how}: {e}"))?;
        nothing_left().map_err(|e| format!("{how}: {e}"))?;
    }
    finish(&s)
}
