//! The Mac-style animation's motion (PRD section 5): the timing and easing
//! measured from the Mac, window rectangles in between, where the grow
//! starts so that it hides Windows' own maximize (the catch-up), the
//! choreography of an animated enter or leave between the event engine
//! and the animation thread ([`step`]), and when the watchdog takes an
//! animation down. Pure, no Windows imports.

use std::time::Duration;

/// How long the Mac's grow (and shrink) takes, in ms, measured from a
/// screen recording of the green button (both directions).
pub const DURATION_MS: u32 = 465;

/// The Mac's easing, `cubic-bezier(0.2, 0, 0.05, 1)`: its two inner control
/// points (the outer ones are (0, 0) and (1, 1)).
const CONTROL: [(f64, f64); 2] = [(0.2, 0.0), (0.05, 1.0)];

/// One coordinate of the cubic Bezier from 0 to 1 with inner control
/// values `a` and `b`, at curve parameter `s`.
fn bezier(a: f64, b: f64, s: f64) -> f64 {
    let r = 1.0 - s;
    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
}

/// How far along the animation is (0 to 1) when `t` of its time has passed
/// (0 to 1; clamped): the Mac's easing curve. `ease(0) = 0`, `ease(1) = 1`,
/// never decreasing.
///
/// The curve's x is time and y progress, both given by one parameter `s`.
/// Its x rises with `s` (both inner x values lie in 0..1), so `s` for `t`
/// is found by halving the interval: 50 halvings put it within 1e-15.
pub fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let [(x1, y1), (x2, y2)] = CONTROL;
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..50 {
        let mid = (low + high) / 2.0;
        if bezier(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    bezier(y1, y2, (low + high) / 2.0)
}

/// A rectangle on screen in physical pixels, edges as Windows gives them
/// (`right` and `bottom` just outside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// This rectangle with `origin`'s top-left corner as (0, 0): where it
    /// lies on a window that covers `origin` (a thumbnail's place on the
    /// overlay that covers the monitor).
    pub fn relative_to(self, origin: Rect) -> Rect {
        Rect {
            left: self.left - origin.left,
            top: self.top - origin.top,
            right: self.right - origin.left,
            bottom: self.bottom - origin.top,
        }
    }
}

/// The rectangle `p` of the way (0 to 1) from `from` to `to`: every edge
/// moves by the same share, rounded to the nearest pixel.
pub fn lerp_rect(from: Rect, to: Rect, p: f64) -> Rect {
    let edge = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * p).round() as i32;
    Rect {
        left: edge(from.left, to.left),
        top: edge(from.top, to.top),
        right: edge(from.right, to.right),
        bottom: edge(from.bottom, to.bottom),
    }
}

/// [`ease`] backwards: the earliest time share (0 to 1) at which the curve
/// reaches the share of the way `p` (`p` clamped to 0..1). Found by
/// halving, as [`ease`] never decreases.
pub fn ease_inverse(p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..50 {
        let mid = (low + high) / 2.0;
        if ease(mid) < p {
            low = mid;
        } else {
            high = mid;
        }
    }
    high
}

// ------------------------------------------------------------- catch-up

/// How long Windows' own maximize animation is taken to run, in ms, from
/// the event that reports the maximize to the window drawn at full size.
///
/// An estimate, for the catch-up only (see [`Grow`]); Task 3 tunes it on a
/// real PC. Measured so far only in the test VM, which has no GPU: the
/// native maximize took about 150–200 ms from its first change to full
/// size (`m4-results.md`, E2), and the native restore ended 175–210 ms
/// after the click, the event coming 3–30 ms after it (E3). The short end
/// is taken on purpose: the estimate must never be behind the real thing
/// (see [`AHEAD`]).
pub const NATIVE_MS: u32 = 150;

/// How far ahead of Windows' own maximize, as estimated by [`native`], the
/// grow stays until the window is on its own desktop (a share of the
/// way). The research's superset rule: every edge of both moves from the
/// restored frame to the maximized one, so a thumbnail at least as far
/// along as the native window covers it, and no double image shows; a
/// thumbnail too far ahead only makes the start a little quicker. So the
/// errors all go one way: a short native time ([`NATIVE_MS`]), a native
/// curve that front-loads its motion (the Mac's own, half-way at a fifth
/// of its time), and this margin on top. An estimate; Task 3 tunes it.
pub const AHEAD: f64 = 0.05;

/// How far (0 to 1) Windows' own maximize is estimated to be `since` after
/// its event: the Mac's curve over [`NATIVE_MS`] (see [`AHEAD`] for why).
pub fn native(since: Duration) -> f64 {
    ease(since.as_secs_f64() * 1000.0 / f64::from(NATIVE_MS))
}

/// The grow of an enter, frame by frame: how far along (0 to 1) the
/// thumbnail is at each moment, from the restored frame (0) to the
/// maximized one (1).
///
/// It starts where Windows' own maximize is estimated to be when the
/// overlay comes up, plus [`AHEAD`], and goes on along the Mac's curve
/// from that point: the rest of its [`DURATION_MS`]. Until the window is
/// on its own desktop (cloaked, see [`Grow::moved`]), it is never behind
/// the native estimate plus [`AHEAD`]; from then on it follows the Mac's
/// curve from wherever it is. It never goes back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grow {
    /// The event's age when the overlay came up.
    since_up: Duration,
    /// The curve's time share at `base_run`.
    base_t: f64,
    /// Time since the overlay came up at which `base_t` applies.
    base_run: Duration,
    /// The window is on its own desktop.
    moved: bool,
    /// The progress last given out.
    last: f64,
}

impl Grow {
    /// The grow of a window whose maximize was reported `since_event` ago,
    /// as the overlay comes up now.
    pub fn new(since_event: Duration) -> Grow {
        let start = Grow::ahead_of_native(since_event);
        Grow {
            since_up: since_event,
            base_t: ease_inverse(start),
            base_run: Duration::ZERO,
            moved: false,
            last: 0.0,
        }
    }

    /// Where the native maximize is estimated to be `since` after its
    /// event, plus [`AHEAD`] (at most the end).
    fn ahead_of_native(since: Duration) -> f64 {
        (native(since) + AHEAD).min(1.0)
    }

    /// How far along the grow is `run` after the overlay came up (never
    /// less than it said last; exactly 1 at the end).
    pub fn at(&mut self, run: Duration) -> f64 {
        let along = run.saturating_sub(self.base_run).as_secs_f64() * 1000.0;
        let t = self.base_t + along / f64::from(DURATION_MS);
        let mut p = if t >= 1.0 { 1.0 } else { ease(t) };
        if !self.moved {
            p = p.max(Grow::ahead_of_native(self.since_up + run));
        }
        if p >= 1.0 - 1e-9 {
            p = 1.0;
        }
        self.last = p.max(self.last);
        self.last
    }

    /// The window is on its own desktop, `run` after the overlay came up:
    /// from here on the grow follows the Mac's curve from where it is
    /// then (whether a frame showed it or not). So it never takes longer
    /// than the curve it started on.
    pub fn moved(&mut self, run: Duration) {
        if !self.moved {
            let now = self.at(run);
            self.moved = true;
            self.base_t = ease_inverse(now);
            self.base_run = run;
        }
    }

    /// Whether the grow has reached the maximized frame.
    pub fn ended(&self) -> bool {
        self.last >= 1.0
    }
}

/// Whether an enter's grow can start from `from`, the window's restored
/// frame, on `monitor`, the monitor the overlay covers (only the window's
/// monitor is animated): it is not empty, and at least half of it lies on
/// that monitor. Otherwise the enter is instant.
pub fn usable_start(from: Rect, monitor: Rect) -> bool {
    let area =
        |r: Rect| i64::from((r.right - r.left).max(0)) * i64::from((r.bottom - r.top).max(0));
    let on = Rect {
        left: from.left.max(monitor.left),
        top: from.top.max(monitor.top),
        right: from.right.min(monitor.right),
        bottom: from.bottom.min(monitor.bottom),
    };
    area(from) > 0 && 2 * area(on) >= area(from)
}

/// Whether the frames an animation drew went the one way: every edge only
/// ever moved from where it was in `from` toward where it is in `to`, and
/// stayed between the two. (A grow, and the time-based frames after a
/// late one, can repeat a rectangle; that counts.)
pub fn monotonic(frames: &[Rect], from: Rect, to: Rect) -> bool {
    let edges = |r: Rect| [r.left, r.top, r.right, r.bottom];
    let (start, end) = (edges(from), edges(to));
    let between = |i: usize, v: i32| start[i].min(end[i]) <= v && v <= start[i].max(end[i]);
    let toward = |i: usize, a: i32, b: i32| {
        if end[i] >= start[i] { b >= a } else { b <= a }
    };
    frames
        .iter()
        .all(|&r| edges(r).iter().enumerate().all(|(i, &v)| between(i, v)))
        && frames.windows(2).all(|pair| {
            let (a, b) = (edges(pair[0]), edges(pair[1]));
            (0..4).all(|i| toward(i, a[i], b[i]))
        })
}

// --------------------------------------------------------- choreography

/// Where an animated enter or leave is, as the event engine sees it.
///
/// Enter: asked → (`UP`: create, name, move; `MOVED`) → moved → (`AT_END`:
/// switch; `SWITCHED`; focus) → switched → (`DONE`) → over. Leave (a
/// freeze-frame hand-over, no motion): asked → (`UP`: move home, switch;
/// `SWITCHED`; focus; remove) → switched → (`DONE`) → over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Nothing is under way.
    Idle,
    /// An enter was handed to the animation thread; its overlay is not up
    /// yet. Nothing of the desktop work is done.
    EnterAsked,
    /// The window is on its own desktop, under the growing overlay; the
    /// switch waits for the grow to reach its end.
    EnterMoved,
    /// The own desktop is on screen and the window focused; the overlay
    /// goes two compositor frames after the switch.
    EnterSwitched,
    /// A leave was handed to the animation thread; its freeze-frame is not
    /// up yet. Nothing of the desktop work is done.
    LeaveAsked,
    /// The window is home, home is on screen; the freeze-frame goes two
    /// compositor frames after the switch.
    LeaveSwitched,
}

/// What happens to an animated enter or leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// `UP` (animation thread): the overlay is on screen.
    Up,
    /// `AT_END` (animation thread): the grow reached the maximized frame.
    AtEnd,
    /// `DONE` (animation thread): the overlay is gone, two compositor
    /// frames after the switch.
    Done,
    /// `FAILED` (animation thread): it cannot go on (a DWM call failed,
    /// or its own guard took the overlay down after a second); the
    /// overlay is gone.
    Failed,
    /// The engine ends it early: the window was closed, hidden, minimized,
    /// or restored (maximized again, for a leave), or wingspan quits or
    /// the session ends.
    Abort,
    /// The engine's watchdog: it was asked for [`crate::anim::WATCHDOG`]
    /// ago or longer and is still under way.
    Watchdog,
    /// The engine's own step ended it: the step failed and was undone, or
    /// it left nothing to show (a leave that did not switch).
    Ended,
}

/// What the engine does on a [`step`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Nothing: the event does not belong to this stage.
    Nothing,
    /// Enter: create the own desktop, name it, move the window there;
    /// then tell the animation thread (`MOVED`).
    Move,
    /// Enter: switch to the own desktop; tell the animation thread
    /// (`SWITCHED`); focus the window.
    Switch,
    /// Leave: move the window home, switch home (telling the animation
    /// thread, `SWITCHED`), focus it, remove the own desktop.
    GoHome,
    /// It is over; the overlay went by itself.
    Finish,
    /// The rest of it, from this stage on, the instant way; the overlay
    /// taken down at once; then it is over.
    Instant(Stage),
    /// The overlay taken down at once; it is over (nothing is left to do).
    Release,
}

impl Effect {
    /// Whether the action is over after this effect.
    pub fn ends(self) -> bool {
        matches!(self, Effect::Finish | Effect::Instant(_) | Effect::Release)
    }
}

/// The choreography: what the engine does when `event` comes in `stage`,
/// and the stage after it. Every stage under way has a way out to the
/// instant path, with the overlay taken down at once: a failure on the
/// animation thread, an abort and the watchdog. A message that does not
/// belong to the stage (a late one) changes nothing.
pub fn step(stage: Stage, event: Event) -> (Stage, Effect) {
    use Effect as F;
    use Event as E;
    use Stage as S;
    match (stage, event) {
        (S::Idle, _) => (S::Idle, F::Nothing),
        (_, E::Failed | E::Abort | E::Watchdog) => (S::Idle, F::Instant(stage)),
        (_, E::Ended) => (S::Idle, F::Release),
        (S::EnterAsked, E::Up) => (S::EnterMoved, F::Move),
        (S::EnterMoved, E::AtEnd) => (S::EnterSwitched, F::Switch),
        (S::LeaveAsked, E::Up) => (S::LeaveSwitched, F::GoHome),
        (S::EnterSwitched | S::LeaveSwitched, E::Done) => (S::Idle, F::Finish),
        (_, E::Up | E::AtEnd | E::Done) => (stage, F::Nothing),
    }
}

/// Whether an animated action can go on with the window as it is now
/// (`entering`: an enter, else a leave): an enter wants it still shown,
/// maximized and not minimized; a leave, still shown, restored and not
/// minimized. Anything else aborts it (see [`Event::Abort`]).
pub fn stands(entering: bool, gone: bool, maximized: bool, minimized: bool) -> bool {
    !gone && !minimized && maximized == entering
}

// ------------------------------------------------------------- watchdog

/// What the engine's watchdog does about one animation when its timer
/// fires (PRD section 5: the overlay is always removed within about a
/// second).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watchdog {
    /// It was asked for the limit ago or longer: take it down now.
    TakeDown,
    /// Look again this much later: it is younger.
    Wait(Duration),
    /// There is nothing to guard.
    Done,
}

/// The watchdog's verdict on an animation asked for `age` ago (`None`:
/// there is none), `limit` being how long one may stay up. Tied to the
/// animation, not to the timer: a fire that comes early, or that was due
/// for an earlier animation, never takes a younger one down.
pub fn watchdog(age: Option<Duration>, limit: Duration) -> Watchdog {
    match age {
        Some(age) if age >= limit => Watchdog::TakeDown,
        Some(age) => Watchdog::Wait(limit - age),
        None => Watchdog::Done,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_endpoints_and_monotonic() {
        assert!(ease(0.0).abs() < 1e-9);
        assert!((ease(1.0) - 1.0).abs() < 1e-9);
        // Outside 0..1 it is held at the ends.
        assert!(ease(-0.5).abs() < 1e-9);
        assert!((ease(1.5) - 1.0).abs() < 1e-9);
        let mut last = ease(0.0);
        for i in 1..=1000 {
            let now = ease(f64::from(i) / 1000.0);
            assert!(now >= last, "ease falls at t={}", f64::from(i) / 1000.0);
            last = now;
        }
    }

    #[test]
    fn ease_matches_reference_points() {
        // From the definition, cubic-bezier(0.2, 0, 0.05, 1) at curve
        // parameter s:
        //   x(s) = 3(1-s)²s·0.2 + 3(1-s)s²·0.05 + s³
        //   y(s) = 3(1-s)s² + s³
        // s = 0.25: x = 0.084375 + 0.00703125 + 0.015625 = 0.10703125,
        //           y = 0.140625 + 0.015625 = 0.15625
        // s = 0.5:  x = 0.075 + 0.01875 + 0.125 = 0.21875, y = 0.5
        // s = 0.75: x = 0.028125 + 0.02109375 + 0.421875 = 0.47109375,
        //           y = 0.421875 + 0.421875 = 0.84375
        for (t, want) in [(0.10703125, 0.15625), (0.21875, 0.5), (0.47109375, 0.84375)] {
            let got = ease(t);
            assert!((got - want).abs() < 1e-3, "ease({t}) = {got}, want {want}");
        }
    }

    const FROM: Rect = Rect {
        left: 160,
        top: 120,
        right: 800,
        bottom: 540,
    };
    const TO: Rect = Rect {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 720,
    };

    #[test]
    fn lerp_rect_endpoints() {
        assert_eq!(lerp_rect(FROM, TO, 0.0), FROM);
        assert_eq!(lerp_rect(FROM, TO, 1.0), TO);
    }

    #[test]
    fn lerp_rect_midpoint() {
        assert_eq!(
            lerp_rect(FROM, TO, 0.5),
            Rect {
                left: 80,
                top: 60,
                right: 912,
                bottom: 630,
            }
        );
        // Every edge moves by the same share, also when they move apart.
        let third = lerp_rect(FROM, TO, 1.0 / 3.0);
        assert_eq!(
            third,
            Rect {
                left: 107,
                top: 80,
                right: 875,
                bottom: 600,
            }
        );
    }

    #[test]
    fn relative_to_moves_the_origin() {
        let monitor = Rect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let on_it = Rect {
            left: -1900,
            top: 10,
            right: -100,
            bottom: 1040,
        };
        assert_eq!(
            on_it.relative_to(monitor),
            Rect {
                left: 20,
                top: 10,
                right: 1820,
                bottom: 1040,
            }
        );
    }

    const LIMIT: Duration = Duration::from_millis(1000);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn watchdog_takes_an_overdue_animation_down() {
        assert_eq!(watchdog(Some(ms(1000)), LIMIT), Watchdog::TakeDown);
        assert_eq!(watchdog(Some(ms(1300)), LIMIT), Watchdog::TakeDown);
    }

    #[test]
    fn watchdog_never_cuts_a_younger_animation_short() {
        // A fire that was due for an earlier animation, handled just
        // after the next one started: that one gets its own second.
        assert_eq!(watchdog(Some(ms(30)), LIMIT), Watchdog::Wait(ms(970)));
        // A timer that fires a little early.
        assert_eq!(watchdog(Some(ms(990)), LIMIT), Watchdog::Wait(ms(10)));
    }

    #[test]
    fn watchdog_stops_when_nothing_is_left_to_guard() {
        assert_eq!(watchdog(None, LIMIT), Watchdog::Done);
    }

    #[test]
    fn ease_inverse_undoes_ease() {
        assert!(ease_inverse(0.0).abs() < 1e-9);
        assert!((ease_inverse(1.0) - 1.0).abs() < 1e-6);
        for i in 0..=100 {
            let t = f64::from(i) / 100.0;
            let back = ease_inverse(ease(t));
            assert!((back - t).abs() < 1e-6, "ease_inverse(ease({t})) = {back}");
        }
        // Outside 0..1 it is held at the ends.
        assert!(ease_inverse(-1.0).abs() < 1e-9);
        assert!((ease_inverse(2.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn native_runs_the_macs_curve_over_its_estimate() {
        assert!(native(ms(0)).abs() < 1e-9);
        assert!((native(ms(u64::from(NATIVE_MS))) - 1.0).abs() < 1e-9);
        assert!((native(ms(10_000)) - 1.0).abs() < 1e-9);
        // Half-way at 0.21875 of its time (see `ease_matches_reference_points`).
        let half = Duration::from_secs_f64(0.21875 * f64::from(NATIVE_MS) / 1000.0);
        assert!((native(half) - 0.5).abs() < 1e-3);
    }

    /// Steps a grow frame by frame (`frame` apart), the window moved at
    /// `moved_at` (if ever), until it ends or `limit` passes; the
    /// progress of every frame and when it ended.
    fn run_grow(
        since: Duration,
        frame: Duration,
        moved_at: Option<Duration>,
        limit: Duration,
    ) -> (Vec<(Duration, f64)>, Option<Duration>) {
        let mut grow = Grow::new(since);
        let mut frames = Vec::new();
        let mut run = Duration::ZERO;
        let mut moved = false;
        while run <= limit {
            if let Some(at) = moved_at
                && !moved
                && run >= at
            {
                grow.moved(run);
                moved = true;
            }
            frames.push((run, grow.at(run)));
            if grow.ended() {
                return (frames, Some(run));
            }
            run += frame;
        }
        (frames, None)
    }

    #[test]
    fn grow_starts_ahead_of_the_native_maximize() {
        for since in [0, 10, 23, 48, 100] {
            let since = ms(since);
            let mut grow = Grow::new(since);
            let first = grow.at(Duration::ZERO);
            let want = (native(since) + AHEAD).min(1.0);
            assert!(
                (first - want).abs() < 1e-6,
                "{since:?} after the event: starts at {first}, want {want}"
            );
        }
        // Past the native estimate's end it starts (and ends) full size.
        let mut late = Grow::new(ms(u64::from(NATIVE_MS)));
        assert_eq!(late.at(Duration::ZERO), 1.0);
        assert!(late.ended());
    }

    #[test]
    fn grow_is_never_behind_the_native_maximize_until_moved() {
        let since = ms(20);
        let (frames, _) = run_grow(since, ms(4), None, ms(600));
        for (run, p) in frames {
            let native = (native(since + run) + AHEAD).min(1.0);
            assert!(p + 1e-9 >= native, "at {run:?}: {p} behind {native}");
        }
    }

    #[test]
    fn grow_never_goes_back_and_ends_at_the_maximized_frame() {
        for since in [0, 20, 60] {
            for moved_at in [None, Some(0), Some(30), Some(100), Some(300)] {
                for frame in [1, 16, 33, 120] {
                    let (frames, ended) =
                        run_grow(ms(since), ms(frame), moved_at.map(ms), ms(2000));
                    let ended = ended.unwrap_or_else(|| {
                        panic!("since {since} moved {moved_at:?} frame {frame}: never ended")
                    });
                    for pair in frames.windows(2) {
                        assert!(
                            pair[1].1 >= pair[0].1,
                            "since {since} moved {moved_at:?} frame {frame}: goes back {pair:?}"
                        );
                    }
                    assert_eq!(frames.last().map(|f| f.1), Some(1.0));
                    // Never longer than the Mac's whole grow (plus a frame).
                    assert!(
                        ended <= ms(u64::from(DURATION_MS) + frame),
                        "since {since} moved {moved_at:?} frame {frame}: ended after {ended:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn grow_moved_at_once_runs_the_rest_of_the_macs_curve() {
        // Moved as it comes up: the rest of the curve, from where it starts.
        let since = ms(10);
        let mut grow = Grow::new(since);
        let start = grow.at(Duration::ZERO);
        grow.moved(Duration::ZERO);
        let t0 = ease_inverse(start);
        let half = Duration::from_secs_f64((1.0 - t0) * f64::from(DURATION_MS) / 2000.0);
        let want = ease(t0 + (1.0 - t0) / 2.0);
        assert!((grow.at(half) - want).abs() < 1e-3);
        let rest = Duration::from_secs_f64((1.0 - t0) * f64::from(DURATION_MS) / 1000.0);
        assert_eq!(grow.at(rest + ms(1)), 1.0);
        assert!(grow.ended());
    }

    #[test]
    fn grow_goes_on_from_where_it_is_once_moved() {
        // The native estimate pulled it ahead of the curve; moved, it
        // goes on from there, not back to the curve.
        let mut grow = Grow::new(ms(5));
        let before = grow.at(ms(60));
        grow.moved(ms(60));
        let after = grow.at(ms(61));
        assert!(
            after >= before && after - before < 0.05,
            "{before} -> {after}"
        );
    }

    #[test]
    fn usable_start_wants_most_of_it_on_the_monitor() {
        let monitor = TO;
        assert!(usable_start(FROM, monitor));
        let empty = Rect {
            right: FROM.left,
            ..FROM
        };
        assert!(!usable_start(empty, monitor), "empty");
        let inverted = Rect {
            left: FROM.right,
            right: FROM.left,
            ..FROM
        };
        assert!(!usable_start(inverted, monitor), "inverted");
        // 640 wide, 100 of it on the monitor.
        let mostly_off = Rect {
            left: 924,
            top: 120,
            right: 1564,
            bottom: 540,
        };
        assert!(!usable_start(mostly_off, monitor), "mostly off");
        // Exactly half on it still counts.
        let half = Rect {
            left: 704,
            right: 1344,
            ..mostly_off
        };
        assert!(usable_start(half, monitor), "half");
        // Wholly on another monitor.
        let elsewhere = Rect {
            left: -800,
            right: -160,
            ..FROM
        };
        assert!(!usable_start(elsewhere, monitor), "elsewhere");
    }

    #[test]
    fn monotonic_wants_every_edge_to_go_one_way() {
        let mid = lerp_rect(FROM, TO, 0.5);
        assert!(monotonic(&[FROM, mid, mid, TO], FROM, TO));
        assert!(monotonic(&[mid, TO], FROM, TO));
        assert!(monotonic(&[], FROM, TO));
        // Back toward the start.
        assert!(!monotonic(&[FROM, mid, FROM, TO], FROM, TO));
        // Past the end.
        let past = Rect { left: -1, ..TO };
        assert!(!monotonic(&[FROM, past, TO], FROM, TO));
        // One edge the wrong way only.
        let wrong = Rect {
            right: FROM.right - 1,
            ..mid
        };
        assert!(!monotonic(&[FROM, wrong, TO], FROM, TO));
        // A shrink is monotonic toward its own end.
        assert!(monotonic(&[TO, mid, FROM], TO, FROM));
    }

    #[test]
    fn stands_until_the_window_changes() {
        // Enter: shown, maximized, not minimized.
        assert!(stands(true, false, true, false));
        assert!(!stands(true, true, true, false), "closed");
        assert!(!stands(true, false, false, false), "restored");
        assert!(!stands(true, false, true, true), "minimized");
        // Leave: shown, restored, not minimized.
        assert!(stands(false, false, false, false));
        assert!(!stands(false, true, false, false), "closed");
        assert!(!stands(false, false, true, false), "maximized again");
        assert!(!stands(false, false, false, true), "minimized");
    }

    const UNDER_WAY: [Stage; 5] = [
        Stage::EnterAsked,
        Stage::EnterMoved,
        Stage::EnterSwitched,
        Stage::LeaveAsked,
        Stage::LeaveSwitched,
    ];
    const ALL_EVENTS: [Event; 7] = [
        Event::Up,
        Event::AtEnd,
        Event::Done,
        Event::Failed,
        Event::Abort,
        Event::Watchdog,
        Event::Ended,
    ];

    #[test]
    fn step_enter_runs_its_course() {
        use Effect as F;
        use Stage as S;
        assert_eq!(step(S::EnterAsked, Event::Up), (S::EnterMoved, F::Move));
        assert_eq!(
            step(S::EnterMoved, Event::AtEnd),
            (S::EnterSwitched, F::Switch)
        );
        assert_eq!(step(S::EnterSwitched, Event::Done), (S::Idle, F::Finish));
    }

    #[test]
    fn step_leave_runs_its_course() {
        use Effect as F;
        use Stage as S;
        assert_eq!(
            step(S::LeaveAsked, Event::Up),
            (S::LeaveSwitched, F::GoHome)
        );
        assert_eq!(step(S::LeaveSwitched, Event::Done), (S::Idle, F::Finish));
    }

    #[test]
    fn step_watchdog_and_abort_go_instant_from_every_stage() {
        for stage in UNDER_WAY {
            for event in [Event::Watchdog, Event::Abort, Event::Failed] {
                let (after, effect) = step(stage, event);
                assert_eq!(
                    (after, effect),
                    (Stage::Idle, Effect::Instant(stage)),
                    "{event:?} in {stage:?}"
                );
                assert!(effect.ends());
            }
        }
    }

    #[test]
    fn step_registration_failure_goes_instant_overlay_released() {
        // The thumbnail could not be registered: the animation thread says
        // FAILED before UP. The whole enter goes the instant way, the
        // overlay taken down at once.
        let (after, effect) = step(Stage::EnterAsked, Event::Failed);
        assert_eq!(after, Stage::Idle);
        assert_eq!(effect, Effect::Instant(Stage::EnterAsked));
        assert!(effect.ends());
        // The same for a leave's freeze-frame.
        assert_eq!(
            step(Stage::LeaveAsked, Event::Failed),
            (Stage::Idle, Effect::Instant(Stage::LeaveAsked))
        );
    }

    #[test]
    fn step_an_engine_step_that_ends_it_releases_the_overlay() {
        for stage in UNDER_WAY {
            assert_eq!(
                step(stage, Event::Ended),
                (Stage::Idle, Effect::Release),
                "{stage:?}"
            );
        }
    }

    #[test]
    fn step_ignores_messages_that_do_not_belong() {
        use Event as E;
        use Stage as S;
        let late = [
            (S::EnterAsked, E::AtEnd),
            (S::EnterAsked, E::Done),
            (S::EnterMoved, E::Up),
            (S::EnterMoved, E::Done),
            (S::EnterSwitched, E::Up),
            (S::EnterSwitched, E::AtEnd),
            (S::LeaveAsked, E::AtEnd),
            (S::LeaveAsked, E::Done),
            (S::LeaveSwitched, E::Up),
            (S::LeaveSwitched, E::AtEnd),
        ];
        for (stage, event) in late {
            assert_eq!(
                step(stage, event),
                (stage, Effect::Nothing),
                "{event:?} in {stage:?}"
            );
        }
        for event in ALL_EVENTS {
            assert_eq!(
                step(S::Idle, event),
                (S::Idle, Effect::Nothing),
                "{event:?}"
            );
        }
    }

    #[test]
    fn step_covers_every_stage_and_event() {
        // Every pair has an answer; only the ends end it, and an effect
        // that does work moves the stage on.
        for stage in UNDER_WAY {
            for event in ALL_EVENTS {
                let (after, effect) = step(stage, event);
                assert_eq!(
                    effect.ends(),
                    after == Stage::Idle,
                    "{event:?} in {stage:?}"
                );
                if matches!(effect, Effect::Move | Effect::Switch | Effect::GoHome) {
                    assert_ne!(after, stage, "{event:?} in {stage:?}");
                }
            }
        }
    }
}
