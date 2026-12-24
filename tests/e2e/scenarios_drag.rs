//! A filled window dragged away by its title gets its size back (M7.1-R1); a click changes nothing.

use std::cell::Cell;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_CXDRAG};
use wingspan::decide::drag_away;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::{bounds, fill_story, filled, open_custom_frame, open_on_left_screen};
use crate::scenarios_life::lines_starting;
use crate::windows::*;

/// The drag: 200 px down and left.
const AWAY: (i32, i32) = (-200, 200);

/// Moves in a drag, a [`STEP`] apart, as `drag_holding` makes them.
const STEPS: i32 = 25;

const STEP: Duration = Duration::from_millis(15);

/// The press before the first move, as `drag_holding`: well inside Windows' click-or-drag wait.
const STILL: Duration = Duration::from_millis(100);

/// Past Windows' click-or-drag wait (about 500 ms): its move loop runs before the first move.
const HELD: Duration = Duration::from_millis(800);

/// DPI rounding on the size it gets back.
const SIZE_SLACK: i32 = 1;

/// Where the pointer sits on the title bar (the gate's ±2 px).
const POINTER_SLACK: i32 = 2;

/// Moves after the size came back, each looked at; left first, never right of where the drag ended.
const FOLLOW: [(i32, i32); 4] = [(-30, 12), (-30, 12), (24, 18), (24, 18)];

/// A press then 1 px moves: past half of `SM_CXDRAG` (4) and its whole width.
const SLOW_START_PX: i32 = 8;

/// The largest move the probe tries; Windows' drag rectangle is 4 px by default.
const PROBE_PX: i32 = 12;

/// The probe looks this long after each move: well inside Windows' wait, not scaled by patience.
const PROBE_LOOK: Duration = Duration::from_millis(250);

/// Between the probe's presses: past the double-click time, so no two make a double-click.
const PROBE_GAP: Duration = Duration::from_millis(700);

/// A frame's width and height.
fn size(r: RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

fn near_size(a: (i32, i32), b: (i32, i32), slack: i32) -> bool {
    (a.0 - b.0).abs() <= slack && (a.1 - b.1).abs() <= slack
}

fn cursor() -> POINT {
    let mut at = POINT::default();
    // SAFETY: plain query; `at` outlives it.
    let _ = unsafe { GetCursorPos(&mut at) };
    at
}

fn plus(at: POINT, (dx, dy): (i32, i32)) -> POINT {
    POINT {
        x: at.x + dx,
        y: at.y + dy,
    }
}

/// Its `fill: dragged away` lines.
fn dragged_lines(w: &TestWindow) -> Vec<String> {
    lines_starting(&format!("fill: dragged away {} ", log_id(w)))
}

/// A drag of a filled window's title: what it began from, what it should come to, what it saw.
struct Drag<'a> {
    w: &'a TestWindow,
    /// Its visible frame, filled, and its window rect then (the two give its borders).
    filled: RECT,
    filled_rect: RECT,
    work: RECT,
    press: POINT,
    /// The visible size it should be dragged at: from before its Fill, or as filled (left alone).
    want: (i32, i32),
    started: Instant,
    /// Its window procedure's moves before the press and when the checks while held ended.
    mark: usize,
    until: Cell<usize>,
}

impl<'a> Drag<'a> {
    fn new(w: &'a TestWindow, press: POINT, want: (i32, i32)) -> Drag<'a> {
        let moves = w.moves().len();
        Drag {
            w,
            filled: w.frame(),
            filled_rect: w.rect(),
            work: w.work_area(),
            press,
            want,
            started: Instant::now(),
            mark: moves,
            until: Cell::new(usize::MAX),
        }
    }

    /// The pointer's place on a frame of the size it wants (M7.1-R1): its fraction, its depth.
    fn grip(&self) -> (i32, i32) {
        let width = (self.filled.right - self.filled.left).max(1);
        let fraction = f64::from(self.press.x - self.filled.left) / f64::from(width);
        (
            (fraction * f64::from(self.want.0)).round() as i32,
            (self.press.y - self.filled.top).min(self.want.1 - 1),
        )
    }

    /// The frames, the pointer, the times and the window's log lines, for a failure.
    fn story(&self) -> String {
        let (frame, at) = (self.w.frame(), cursor());
        let width = (self.filled.right - self.filled.left).max(1);
        let fraction = f64::from(self.press.x - self.filled.left) / f64::from(width);
        let (gx, gy) = self.grip();
        format!(
            "; filled {} (window {}), want {}x{}, pressed at ({}, {}) = {fraction:.3} along it, now {} ({}x{}), pointer ({}, {}) = ({}, {}) into it, want ({gx}, {gy}); {} ms since the press; its moves since: {:?}{}",
            rect_text(self.filled),
            rect_text(self.filled_rect),
            self.want.0,
            self.want.1,
            self.press.x,
            self.press.y,
            rect_text(frame),
            size(frame).0,
            size(frame).1,
            at.x,
            at.y,
            at.x - frame.left,
            at.y - frame.top,
            self.started.elapsed().as_millis(),
            self.moves_since(usize::MAX)
                .iter()
                .map(|&(r, max)| format!("{}{}", rect_text(r), if max { " max" } else { "" }))
                .collect::<Vec<_>>(),
            fill_story(self.w, self.work)
        )
    }

    /// Its window procedure's moves since the press, up to move `until` (driver-thread windows only).
    fn moves_since(&self, until: usize) -> Vec<(RECT, bool)> {
        let moves = self.w.moves();
        let end = until.min(moves.len());
        moves.get(self.mark.min(end)..end).unwrap_or(&[]).to_vec()
    }

    /// At the size it wants, with the pointer where it was on the title bar.
    fn on_grip(&self) -> Result<(), String> {
        let (frame, at) = (self.w.frame(), cursor());
        ensure!(
            near_size(size(frame), self.want, SIZE_SLACK),
            "its frame is {}x{}, want {}x{}",
            size(frame).0,
            size(frame).1,
            self.want.0,
            self.want.1
        );
        let (gx, gy) = self.grip();
        let (x, y) = (at.x - frame.left, at.y - frame.top);
        ensure!(
            (x - gx).abs() <= POINTER_SLACK && (y - gy).abs() <= POINTER_SLACK,
            "the pointer is ({x}, {y}) into it, want ({gx}, {gy})"
        );
        Ok(())
    }

    /// While held: its size and the pointer's place, then each further move, followed.
    fn follows(&self) -> Result<(), String> {
        wait_for(TIMEOUT, || self.on_grip())
            .map_err(|e| format!("while held: {e}{}", self.story()))?;
        note(format!(
            "{}x{} with the pointer on its grip {} ms after the press",
            self.want.0,
            self.want.1,
            self.started.elapsed().as_millis()
        ));
        let mut at = cursor();
        for by in FOLLOW {
            at = plus(at, by);
            move_to(at);
            wait_for(TIMEOUT, || self.on_grip()).map_err(|e| {
                format!(
                    "after a further move to ({}, {}): {e}{}",
                    at.x,
                    at.y,
                    self.story()
                )
            })?;
        }
        self.until.set(self.w.moves().len());
        Ok(())
    }

    /// Once its size changed it never had the filled size again, nor a third (the gate's line).
    fn no_snap_back(&self) -> Result<(), String> {
        let sizes: Vec<(i32, i32)> = self
            .moves_since(self.until.get())
            .iter()
            .filter(|(_, maximized)| !maximized)
            .map(|&(r, _)| size(r))
            .collect();
        let full = size(self.filled_rect);
        let want = (
            self.want.0 + full.0 - size(self.filled).0,
            self.want.1 + full.1 - size(self.filled).1,
        );
        let Some(first) = sizes.iter().position(|&s| s != full) else {
            return Ok(());
        };
        let odd: Vec<&(i32, i32)> = sizes[first..]
            .iter()
            .filter(|&&s| !near_size(s, want, SIZE_SLACK))
            .collect();
        ensure!(
            odd.is_empty(),
            "its window procedure saw {odd:?} once its size changed, want only {}x{} (window rects): a snap back or a third size{}",
            want.0,
            want.1,
            self.story()
        );
        Ok(())
    }
}

/// Drags `w`'s title from `press` along `path`; while held it is at `want` on its grip, following.
fn drag_title<'a>(
    w: &'a TestWindow,
    press: POINT,
    path: &[POINT],
    want: (i32, i32),
    still: Duration,
    still_held: impl FnOnce() -> Result<(), String>,
) -> Result<Drag<'a>, String> {
    let drag = Drag::new(w, press, want);
    drag_path(press, still, path, STEP, still_held, || drag.follows())?;
    Ok(drag)
}

/// From `press` by `by`, as a user drags.
fn away_path(press: POINT, by: (i32, i32)) -> Vec<POINT> {
    steps(press, plus(press, by), STEPS)
}

/// Let go: normal at the size it wants, shown, never entered; `dragged` drag-away lines.
fn rests(s: &Start, d: &Drag, dragged: usize) -> Result<(), String> {
    let id = log_id(d.w);
    settles(|| {
        ensure!(!d.w.is_maximized(), "the window is maximized");
        ensure!(d.w.is_visible(), "the window is hidden");
        let frame = d.w.frame();
        ensure!(
            near_size(size(frame), d.want, SIZE_SLACK),
            "let go, it is {}x{} at {}, want {}x{}",
            size(frame).0,
            size(frame).1,
            rect_text(frame),
            d.want.0,
            d.want.1
        );
        ensure!(!is_cloaked(d.w.hwnd()), "the window is cloaked");
        at_start(s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let lines = dragged_lines(d.w);
        ensure!(
            lines.len() == dragged,
            "drag-away lines {lines:?}, want {dragged}"
        );
        Ok(())
    })
    .map_err(|e| format!("let go: {e}{}", d.story()))?;
    d.no_snap_back()
}

/// Filled to `work` (normal, shown, never entered), with `fills` fill lines.
fn filled_times(s: &Start, w: &TestWindow, work: RECT, fills: usize) -> Result<(), String> {
    let id = log_id(w);
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near(frame, work),
            "the window's frame is {}, want the work area {}",
            rect_text(frame),
            rect_text(work)
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(s)?;
        let enters = logged("enter", &id);
        ensure!(enters.is_empty(), "wingspan entered: {enters:?}");
        let lines = logged("fill", &id);
        ensure!(lines.len() == fills, "fill lines {lines:?}, want {fills}");
        Ok(())
    })
    .map_err(|e| format!("{e}{}", fill_story(w, work)))
}

/// Normal at `want` (±1), wherever it is, shown.
fn sized(s: &Start, w: &TestWindow, want: (i32, i32)) -> Result<(), String> {
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near_size(size(frame), want, SIZE_SLACK),
            "it is {}x{} at {}, want {}x{}",
            size(frame).0,
            size(frame).1,
            rect_text(frame),
            want.0,
            want.1
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(s)
    })
    .map_err(|e| format!("{e}{}", fill_story(w, w.work_area())))
}

/// Opened, then filled by a double-click on its title; its frame from before the Fill.
fn open_filled(s: &Start, title: &str) -> Result<(TestWindow, RECT), String> {
    let w = TestWindow::open(title);
    let before = w.frame();
    w.double_click_title();
    filled(s, &w, w.work_area()).map_err(|e| format!("after the double-click: {e}"))?;
    Ok((w, before))
}

/// Filled, dragged 200 px down and left: its size from before, the pointer on its grip, following.
pub fn fill_drag_away_gives_back_its_size(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away")?;
    let press = w.caption_point();
    let d = drag_title(
        &w,
        press,
        &away_path(press, AWAY),
        size(before),
        STILL,
        || Ok(()),
    )?;
    rests(&s, &d, 1)?;
    // Forgotten as filled: a double-click fills it again, not back to before.
    w.double_click_title();
    filled_times(&s, &w, d.work, 2).map_err(|e| format!("double-clicked after the drag: {e}"))?;
    finish(&s)
}

/// From the left and the right quarter of the title bar: the pointer keeps its fraction.
pub fn fill_drag_away_keeps_pointer_fraction(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away fraction")?;
    for (round, (fraction, by)) in [(0.25, (120, 150)), (0.75, (-120, 150))]
        .into_iter()
        .enumerate()
    {
        if round > 0 {
            w.double_click_title();
            filled_times(&s, &w, w.work_area(), round + 1)
                .map_err(|e| format!("filled again for the {fraction} drag: {e}"))?;
        }
        let press = w.caption_point_at(fraction);
        let d = drag_title(
            &w,
            press,
            &away_path(press, by),
            size(before),
            STILL,
            || Ok(()),
        )
        .map_err(|e| format!("from {fraction} along the title: {e}"))?;
        rests(&s, &d, round + 1).map_err(|e| format!("from {fraction} along the title: {e}"))?;
        // Where the window went at the drag's start: inside its screen, left and right.
        let frame = w.frame();
        let left = frame.left - (cursor().x - press.x);
        let monitor = w.monitor();
        ensure!(
            left >= monitor.left && left + size(frame).0 <= monitor.right,
            "from {fraction} along the title it began at x {left}..{}, outside its screen {}{}",
            left + size(frame).0,
            rect_text(monitor),
            d.story()
        );
    }
    finish(&s)
}

/// A click, and a still press past Windows' wait, on a filled window's title change nothing.
pub fn fill_click_on_title_keeps_it_filled(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e click filled title")?;
    let work = w.work_area();
    let filled_frame = w.frame();
    let unchanged = |what: &str| {
        thread::sleep(Duration::from_secs(1));
        let frame = w.frame();
        ensure!(
            near(frame, filled_frame) && !w.is_maximized(),
            "after {what} it is at {} (maximized: {}), want still filled at {}{}",
            rect_text(frame),
            w.is_maximized(),
            rect_text(filled_frame),
            fill_story(&w, work)
        );
        let lines = dragged_lines(&w);
        ensure!(lines.is_empty(), "after {what}: drag-away lines {lines:?}");
        Ok(())
    };
    click_at(w.caption_point());
    unchanged("a click on its title")?;
    // Windows starts its move loop by itself at about 500 ms; nothing moved, nothing changes.
    drag_path(w.caption_point(), HELD, &[], STEP, || Ok(()), || Ok(()))?;
    unchanged("a still press of 800 ms on its title")?;
    // Still filled for wingspan too: a double-click puts back its frame from before.
    w.double_click_title();
    crate::scenarios_core::unfilled(&s, &w, before, 1)
        .map_err(|e| format!("double-clicked after the clicks: {e}"))?;
    finish(&s)
}

/// Filled by a drag to the top: a drag away gives back its size from before that drag.
pub fn fill_drag_away_after_drag_to_top(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e drag away after top");
    let before = w.frame();
    w.drag_to_top();
    filled(&s, &w, w.work_area()).map_err(|e| format!("after the drag to the top: {e}"))?;
    let press = w.caption_point();
    let d = drag_title(
        &w,
        press,
        &away_path(press, AWAY),
        size(before),
        STILL,
        || Ok(()),
    )?;
    rests(&s, &d, 1)?;
    finish(&s)
}

/// A custom frame (as Terminal, Chrome): no borders to add, its size from before exactly.
pub fn fill_drag_away_custom_frame(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = open_custom_frame("e2e drag away custom frame", &["--custom-frame"])?;
    let (before, work) = (w.frame(), w.work_area());
    w.double_click_title();
    filled(&s, &w, work)
        .map_err(|e| format!("after the double-click: {e}{}", fill_story(&w, work)))?;
    let press = w.caption_point();
    let d = drag_title(
        &w,
        press,
        &away_path(press, AWAY),
        size(before),
        STILL,
        || Ok(()),
    )?;
    rests(&s, &d, 1)?;
    finish(&s)
}

/// Dragged away and on to the top in one drag: filled again; a double-click gives the size back.
pub fn fill_drag_away_then_top_fills_again(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away then top")?;
    let (monitor, work) = (w.monitor(), w.work_area());
    let press = w.caption_point();
    // Left of the middle, where Windows 11 offers no snap layouts.
    let top = POINT {
        x: monitor.left + (monitor.right - monitor.left) / 5,
        y: monitor.top,
    };
    // Down and then up: along the edge, Snap may take it for a move to the left half.
    let below = POINT {
        x: top.x,
        y: (monitor.top + monitor.bottom) / 2,
    };
    let mut path = steps(press, below, STEPS);
    path.extend(steps(below, top, STEPS));
    let d = Drag::new(&w, press, size(before));
    drag_path(
        press,
        STILL,
        &path,
        STEP,
        || Ok(()),
        || {
            wait_for(TIMEOUT, || {
                let now = size(w.frame());
                ensure!(
                    near_size(now, d.want, SIZE_SLACK),
                    "on its way to the top it is {}x{}, want {}x{}",
                    now.0,
                    now.1,
                    d.want.0,
                    d.want.1
                );
                Ok(())
            })
            .map_err(|e| format!("while held: {e}{}", d.story()))?;
            d.until.set(w.moves().len());
            // Long enough at the edge for Snap to show where the window will go.
            thread::sleep(Duration::from_millis(500));
            Ok(())
        },
    )?;
    d.no_snap_back()?;
    filled_times(&s, &w, work, 2).map_err(|e| format!("let go at the top: {e}"))?;
    let lines = dragged_lines(&w);
    ensure!(lines.len() == 1, "drag-away lines {lines:?}, want one");
    w.double_click_title();
    sized(&s, &w, d.want).map_err(|e| format!("double-clicked after the top: {e}"))?;
    finish(&s)
}

/// Filled at start with no normal place of its own (no size to give back): it moves as it is.
pub fn fill_drag_away_unknown_size_moves_as_before(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let w = TestWindow::open("e2e drag away unknown size");
    let work = w.work_area();
    // Its normal place is its work area, so its Fill remembers nothing (as `back_to` says).
    w.place_frame(work);
    ensure!(
        near(w.frame(), work),
        "set-up: placed at {}, not its work area {}",
        rect_text(w.frame()),
        rect_text(work)
    );
    w.maximize();
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize"
    );
    let _app = App::start(&ctx.app);
    filled(&s, &w, work).map_err(|e| format!("maximized at start: {e}"))?;
    let press = w.caption_point();
    let d = drag_title(
        &w,
        press,
        &away_path(press, AWAY),
        size(w.frame()),
        STILL,
        || Ok(()),
    )?;
    rests(&s, &d, 0)?;
    finish(&s)
}

/// On DISPLAY2 (negative x): dragged away, it stays there.
pub fn fill_drag_away_second_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, work) = open_on_left_screen("e2e drag away left screen")?;
    let (before, monitor) = (w.frame(), w.monitor());
    w.double_click_title();
    filled(&s, &w, work).map_err(|e| format!("after the double-click: {e}"))?;
    let press = w.caption_point();
    let d = drag_title(
        &w,
        press,
        &away_path(press, (100, 200)),
        size(before),
        STILL,
        || Ok(()),
    )?;
    rests(&s, &d, 1)?;
    let (now, frame) = (w.monitor(), w.frame());
    ensure!(
        now == monitor && frame.left >= monitor.left && frame.right <= monitor.right,
        "let go, it is at {} on the screen {}, want inside DISPLAY2 {}{}",
        rect_text(frame),
        rect_text(now),
        rect_text(monitor),
        d.story()
    );
    finish(&s)
}

/// Let go: its size from before the Fill, its title still at the pointer; at least one drag-away line.
fn let_go_at_old_size(
    s: &Start,
    w: &TestWindow,
    press: POINT,
    want: (i32, i32),
) -> Result<(), String> {
    sized(s, w, want).map_err(|e| format!("let go: {e}"))?;
    let (frame, at) = (w.frame(), cursor());
    ensure!(
        frame.left <= at.x
            && at.x < frame.right
            && (at.y - frame.top - (press.y - w.work_area().top)).abs() <= POINTER_SLACK,
        "let go at ({}, {}), it is at {}, not under the pointer",
        at.x,
        at.y,
        rect_text(frame)
    );
    ensure!(!dragged_lines(w).is_empty(), "no `fill: dragged away` line");
    Ok(())
}

/// A press held past Windows' wait, then a drag: its move loop moves it at full size (C21); let go, it has its old size.
pub fn fill_drag_away_held_press_sized_when_let_go(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away held press")?;
    let d = set_up_tries(&s, || {
        let press = w.caption_point();
        let looping = Cell::new(false);
        let dragged = drag_title(
            &w,
            press,
            &away_path(press, AWAY),
            size(w.frame()),
            HELD,
            || {
                looping.set(w.in_move_loop());
                ensure!(
                    looping.get(),
                    "its move loop had not started {} ms into the still press",
                    HELD.as_millis()
                );
                Ok(())
            },
        );
        match dragged {
            Err(why) if !looping.get() => Ok(Err(why)),
            dragged => dragged.map(Ok),
        }
    })?;
    let_go_at_old_size(&s, &w, d.press, size(before))?;
    finish(&s)
}

/// Its title, a window of its own, dragged by `by` at full size; let go, it is at `want`.
pub fn sized_when_let_go(
    s: &Start,
    w: &TestWindow,
    press: POINT,
    by: (i32, i32),
    want: RECT,
) -> Result<(), String> {
    drag_title(
        w,
        press,
        &away_path(press, by),
        size(w.frame()),
        STILL,
        || Ok(()),
    )?;
    let_go_at_old_size(s, w, press, size(want))
}

/// The same drag, ended by Esc: Windows puts the window back, still filled.
pub fn fill_drag_cancelled_stays_filled(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, _) = open_filled(&s, "e2e drag cancelled")?;
    let work = w.work_area();
    let press = w.caption_point();
    drag_path(
        press,
        HELD,
        &away_path(press, AWAY),
        STEP,
        || Ok(()),
        || {
            ensure!(w.in_move_loop(), "set-up: the window is not being dragged");
            chord(&[VK_ESCAPE]);
            wait_for(TIMEOUT, || {
                ensure!(!w.in_move_loop(), "Esc did not end the drag");
                Ok(())
            })
        },
    )?;
    let still = || {
        ensure!(near(w.frame(), work), "it is at {}", rect_text(w.frame()));
        let lines = dragged_lines(&w);
        ensure!(lines.is_empty(), "drag-away lines {lines:?}");
        Ok(())
    };
    wait_for(TIMEOUT, still)?;
    holds(OBSERVE, still)?;
    finish(&s)
}

/// Its app busy as it is pressed: the first move comes past the double-click time, yet before Windows' move loop. That may put the full size back meanwhile; let go, it has its old size.
pub fn fill_drag_away_late_first_move(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away late")?;
    // SAFETY: plain query.
    let wait = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
    let press = set_up_tries(&s, || {
        let press = w.caption_point();
        let looping = Cell::new(false);
        // Windows' own wait starts once the app takes the press, this much later.
        w.freeze(wait * 4 / 5);
        let dragged = drag_path(
            press,
            wait + Duration::from_millis(100),
            &away_path(press, AWAY),
            STEP,
            || {
                looping.set(w.in_move_loop());
                ensure!(!looping.get(), "its move loop runs before the first move");
                Ok(())
            },
            || Ok(()),
        );
        match dragged {
            Err(why) if looping.get() => Ok(Err(why)),
            dragged => dragged.map(|()| Ok(press)),
        }
    })?;
    let_go_at_old_size(&s, &w, press, size(before))?;
    finish(&s)
}

/// A slow start, 1 px at a time: the size still comes back before Windows' move loop starts.
pub fn fill_drag_away_slow_start(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, before) = open_filled(&s, "e2e drag away slow start")?;
    let press = w.caption_point();
    let mut path: Vec<POINT> = (1..=SLOW_START_PX).map(|dx| plus(press, (dx, 0))).collect();
    let start = plus(press, (SLOW_START_PX, 0));
    path.extend(away_path(start, (-150, 150)));
    let d = drag_title(&w, press, &path, size(before), STILL, || Ok(()))?;
    rests(&s, &d, 1)?;
    finish(&s)
}

/// The largest move along x that Windows still takes for a click on `w`'s title; `Ok(None)`: a stall.
fn click_limit(w: &TestWindow) -> Result<Option<i32>, String> {
    let starts_loop = |dx: i32| -> Result<bool, String> {
        thread::sleep(PROBE_GAP);
        let press = w.caption_point();
        let mut looping = false;
        drag_path(
            press,
            Duration::from_millis(50),
            &[plus(press, (dx, 0))],
            Duration::ZERO,
            || Ok(()),
            || {
                let end = Instant::now() + PROBE_LOOK;
                while !looping && Instant::now() < end {
                    looping = w.in_move_loop();
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            },
        )?;
        Ok(looping)
    };
    for dx in 1..=PROBE_PX {
        if !starts_loop(dx)? {
            continue;
        }
        // Once more each side: a stall in the guest ends Windows' wait by its timer instead.
        let sure = dx > 1 && starts_loop(dx)? && !starts_loop(dx - 1)?;
        return Ok(sure.then_some(dx - 1));
    }
    Err(format!(
        "set-up: no move up to {PROBE_PX} px started Windows' move loop"
    ))
}

/// A press at `press` that slips `px` along x before it is let go: a click for Windows.
fn slip(press: POINT, px: i32) -> Result<(), String> {
    drag_path(
        press,
        STILL,
        &[plus(press, (px, 0))],
        Duration::from_millis(150),
        || Ok(()),
        || Ok(()),
    )
}

/// A slip within half of `SM_CXDRAG` keeps it filled; one past it gives the size back, unmoved.
pub fn fill_click_with_tiny_move_keeps_it_filled(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let probe = TestWindow::open("e2e drag rectangle probe");
    // SAFETY: plain query.
    let half = unsafe { GetSystemMetrics(SM_CXDRAG) } / 2;
    let past = half + 1;
    let limit = set_up_tries(&s, || {
        Ok(match click_limit(&probe)? {
            Some(limit) if limit >= past => Ok(limit),
            Some(limit) => Err(format!(
                "Windows' move loop starts at {} px, so no click slips {past} px",
                limit + 1
            )),
            None => Err("the probe saw a stall (a 1 px move, or no repeat)".to_owned()),
        })
    })?;
    note(format!(
        "Windows takes a move of up to {limit} px along x for a click (its move loop starts at {} px); half of SM_CXDRAG is {half} px",
        limit + 1
    ));
    drop(probe);
    let (w, before) = open_filled(&s, "e2e click tiny move")?;
    let (filled_frame, work) = (w.frame(), w.work_area());
    let press = w.caption_point();
    slip(press, half)?;
    thread::sleep(Duration::from_secs(1));
    let frame = w.frame();
    ensure!(
        near(frame, filled_frame) && !w.is_maximized(),
        "a press that slipped {half} px (within half of SM_CXDRAG) left it at {}, want still filled at {}; drag-away lines {:?}{}",
        rect_text(frame),
        rect_text(filled_frame),
        dragged_lines(&w),
        fill_story(&w, work)
    );
    let lines = dragged_lines(&w);
    ensure!(
        lines.is_empty(),
        "after a {half} px slip: drag-away lines {lines:?}, want none"
    );
    // Where M7.1-R1 puts it for this press: Windows takes the slip for a click and moves nothing.
    let want = drag_away(
        bounds(filled_frame),
        size(before),
        (press.x, press.y),
        bounds(w.monitor()),
        bounds(work),
    )
    .map(|b| RECT {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    })
    .ok_or_else(|| format!("set-up: no size to give back from {}", rect_text(before)))?;
    slip(press, past)?;
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near(frame, want),
            "a press that slipped {past} px (past half of SM_CXDRAG, a click for Windows) left it at {}, want {} (its size back around the press, not moved)",
            rect_text(frame),
            rect_text(want)
        );
        let lines = dragged_lines(&w);
        ensure!(lines.len() == 1, "drag-away lines {lines:?}, want one");
        Ok(())
    })
    .map_err(|e| {
        format!(
            "{e}; pressed at ({}, {}), filled {}, before the Fill {}{}",
            press.x,
            press.y,
            rect_text(filled_frame),
            rect_text(before),
            fill_story(&w, work)
        )
    })?;
    finish(&s)
}
