//! Mac-style motion (PRD section 5): easing, catch-up, enter/leave choreography ([`step`]); pure.

use std::fmt;
use std::time::{Duration, Instant};

/// Measured from a screen recording of the Mac's green button (both directions).
pub const DURATION_MS: u32 = 465;

/// An enter's own length: its grow's; the slide under it is shorter.
pub const ENTER_LENGTH: Duration = Duration::from_millis(DURATION_MS as u64);

/// `cubic-bezier(0.2, 0, 0.05, 1)`: the inner control points (the outer are (0, 0) and (1, 1)).
const CONTROL: [(f64, f64); 2] = [(0.2, 0.0), (0.05, 1.0)];

/// One coordinate of the cubic Bezier from 0 to 1 with inner control values `a`, `b`, at `s`.
fn bezier(a: f64, b: f64, s: f64) -> f64 {
    let r = 1.0 - s;
    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
}

/// Progress at time share `t` (clamped); x rises with `s`, so 50 halvings find `s` within 1e-15.
pub fn ease(t: f64) -> f64 {
    cubic(CONTROL, t)
}

/// The CSS `cubic-bezier` with inner control points `control`, at time share `t` (clamped).
fn cubic(control: [(f64, f64); 2], t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let [(x1, y1), (x2, y2)] = control;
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

/// Physical pixels, edges as Windows gives them (`right` and `bottom` just outside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// Where it lies on a window covering `origin` (a thumbnail's place on the overlay).
    pub fn relative_to(self, origin: Rect) -> Rect {
        Rect {
            left: self.left - origin.left,
            top: self.top - origin.top,
            right: self.right - origin.left,
            bottom: self.bottom - origin.top,
        }
    }
}

/// What is seen of a window drawn at `frame`, without `caption` rows of its title bar: `full` (maximized or covering `monitor`), nothing past the screen.
pub fn seen(frame: Rect, monitor: Rect, full: bool, caption: i32) -> Rect {
    let below = Rect {
        top: frame.top + caption,
        ..frame
    };
    if full {
        Rect {
            left: below.left.max(monitor.left),
            top: below.top.max(monitor.top),
            right: below.right.min(monitor.right),
            bottom: below.bottom.min(monitor.bottom),
        }
    } else {
        below
    }
}

/// The part of its thumbnail to ask for so that a window at `window`, drawn at `frame`, shows what is [`seen`] of it. `None`: all of it, as DWM draws it unasked, `cut` never having been set; a part counts from `window` (measured), all of it is `frame`.
pub fn shown_part(
    window: Rect,
    frame: Rect,
    monitor: Rect,
    full: bool,
    caption: i32,
    cut: bool,
) -> Option<Rect> {
    let seen = seen(frame, monitor, full, caption);
    (cut || seen != frame).then(|| seen.relative_to(window))
}

/// How far apart the farthest edges of `a` and `b` are, by what is on `monitor` of each.
pub fn off(a: Rect, b: Rect, monitor: Rect) -> i32 {
    let (a, b) = (seen(a, monitor, true, 0), seen(b, monitor, true, 0));
    [
        a.left - b.left,
        a.top - b.top,
        a.right - b.right,
        a.bottom - b.bottom,
    ]
    .into_iter()
    .map(i32::abs)
    .max()
    .unwrap_or(0)
}

/// How evenly an animation is drawn: when each frame came, while something moved.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// The screen shows a frame this often.
    every: Duration,
    last: Instant,
    frames: u32,
    late: u32,
    worst: Duration,
}

impl Pace {
    /// Its first frame came at `at`.
    pub fn from(at: Instant, every: Duration) -> Pace {
        Pace {
            every,
            last: at,
            frames: 0,
            late: 0,
            worst: Duration::ZERO,
        }
    }

    /// One more came at `at`; `moved`: it was to show something move. Late: half a frame or more after its turn.
    pub fn frame(&mut self, at: Instant, moved: bool) {
        let gap = at.saturating_duration_since(self.last);
        self.last = at;
        if moved {
            self.frames += 1;
            self.late += u32::from(gap >= self.every * 3 / 2);
            self.worst = self.worst.max(gap);
        }
    }
}

impl fmt::Display for Pace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "drawn={} late={} worst_us={}",
            self.frames,
            self.late,
            self.worst.as_micros()
        )
    }
}

/// Every edge moves by the same share `p`, rounded to the nearest pixel.
pub fn lerp_rect(from: Rect, to: Rect, p: f64) -> Rect {
    let edge = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * p).round() as i32;
    Rect {
        left: edge(from.left, to.left),
        top: edge(from.top, to.top),
        right: edge(from.right, to.right),
        bottom: edge(from.bottom, to.bottom),
    }
}

/// The earliest time share at which [`ease`] reaches `p` (clamped to 0..1).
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

/// An estimate (VM: 150 to 200 ms); the short end on purpose, so the estimate is never behind.
pub const NATIVE_MS: u32 = 150;

/// Superset rule: a thumbnail at or past the native window's progress covers it: no double image.
pub const AHEAD: f64 = 0.05;

/// The Mac's curve over [`NATIVE_MS`] (see [`AHEAD`] for why).
pub fn native(since: Duration) -> f64 {
    ease(since.as_secs_f64() * 1000.0 / f64::from(NATIVE_MS))
}

/// Plus a compositor frame: what is placed now shows at the next composition, at most a frame on.
pub fn on_screen(now: Duration, frame: Duration) -> Duration {
    now + frame
}

/// Never behind native plus [`AHEAD`] until moved, then the Mac's curve from there; never back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grow {
    /// The compositor's frame interval.
    frame: Duration,
    /// The curve's time share at `base`.
    base_t: f64,
    /// The time since the event at which `base_t` applies: the first frame's, then the move's.
    base: Duration,
    /// The window is on its own desktop, or never seen: no native maximize to stay ahead of.
    moved: bool,
    /// The progress last given out.
    last: f64,
}

impl Grow {
    /// First rect drawn `now` after the maximize's event; compositor frames come `frame` apart.
    pub fn new(now: Duration, frame: Duration) -> Grow {
        let first = on_screen(now, frame);
        Grow {
            frame,
            base_t: ease_inverse(Grow::ahead_of_native(first)),
            base: first,
            moved: false,
            last: 0.0,
        }
    }

    /// Where the overlay covers the whole screen, Windows' maximize is not seen: the Mac's curve, counted from the event.
    pub fn covered(frame: Duration) -> Grow {
        Grow {
            frame,
            base_t: 0.0,
            base: Duration::ZERO,
            moved: true,
            last: 0.0,
        }
    }

    /// The native estimate `since` its event, plus [`AHEAD`] (at most the end).
    fn ahead_of_native(since: Duration) -> f64 {
        (native(since) + AHEAD).min(1.0)
    }

    /// Never less than it said last; exactly 1 at the end.
    pub fn at(&mut self, now: Duration) -> f64 {
        let since = on_screen(now, self.frame);
        let along = since.saturating_sub(self.base).as_secs_f64() * 1000.0;
        let t = self.base_t + along / f64::from(DURATION_MS);
        let mut p = if t >= 1.0 { 1.0 } else { ease(t) };
        if !self.moved {
            p = p.max(Grow::ahead_of_native(since));
        }
        if p >= 1.0 - 1e-9 {
            p = 1.0;
        }
        self.last = p.max(self.last);
        self.last
    }

    /// From here the grow follows the Mac's curve from where it is: never longer than the curve.
    pub fn moved(&mut self, now: Duration) {
        if !self.moved {
            let p = self.at(now);
            self.moved = true;
            self.base_t = ease_inverse(p);
            self.base = on_screen(now, self.frame);
        }
    }

    /// The progress last drawn.
    pub fn progress(&self) -> f64 {
        self.last
    }

    pub fn is_moved(&self) -> bool {
        self.moved
    }

    pub fn ended(&self) -> bool {
        self.last >= 1.0
    }
}

/// Windows' 250 ms fade from maximized to normal shows the desktop alone if the overlay goes too early: seen up to 324 ms after the cover landed (VM).
const COVER_FADES: Duration = Duration::from_millis(350);
/// An app that has not done the cover this long after the switch is not waited for.
const COVER_LANDS: Duration = Duration::from_millis(500);
/// The overlay goes this long before the animation thread's guard would take it down.
const COVER_SPARE: Duration = Duration::from_millis(200);

/// Whether an enter's overlay may go: the switch made `switched` ago, the window no longer maximized since `landed`, the guard firing in `left`.
pub fn cover_settled(switched: Duration, landed: Option<Duration>, left: Duration) -> bool {
    left <= COVER_SPARE || landed.map_or(switched >= COVER_LANDS, |since| since >= COVER_FADES)
}

/// The two settings that make Windows' maximize a jump when off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsAnimates {
    /// Settings, Accessibility, Visual effects (`SPI_GETCLIENTAREAANIMATION`).
    pub effects: bool,
    /// System Properties, Performance Options (`SPI_GETANIMATION`).
    pub min_max: bool,
}

/// The setting that is off, else `None`: Windows then maximizes in one jump before we hear of it, and a grow would show the window behind it.
pub fn windows_still(windows: WindowsAnimates) -> Option<&'static str> {
    match (windows.effects, windows.min_max) {
        (true, true) => None,
        (false, true) => Some("Windows' animation effects are off"),
        (true, false) => Some("Windows' minimize and maximize animation is off"),
        (false, false) => {
            Some("Windows' animation effects and its minimize and maximize animation are off")
        }
    }
}

/// Not empty and at least half on `monitor` (the only one animated); else the enter is instant.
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

/// Every edge only moved from `from` toward `to` and stayed between them; repeated rects count.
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

/// The Mac's desktop slide on enter (mac-timing), used for every key and follow slide.
pub const SLIDE_MS: u32 = 417;

/// `cubic-bezier(0.48, 0.23, 0.59, 0.73)` over [`SLIDE_RUN_MS`] from [`SLIDE_LEAD_MS`] in.
const SLIDE_CONTROL: [(f64, f64); 2] = [(0.48, 0.23), (0.59, 0.73)];
const SLIDE_LEAD_MS: f64 = 13.0;
const SLIDE_RUN_MS: f64 = 394.0;

/// The old space's travel in screen widths, 0 to 1.
pub fn slide_out(t: Duration) -> f64 {
    let along = (t.as_secs_f64() * 1000.0 - SLIDE_LEAD_MS) / SLIDE_RUN_MS;
    if along <= 0.0 {
        0.0
    } else if along >= 1.0 {
        1.0
    } else {
        cubic(SLIDE_CONTROL, along)
    }
}

/// The home space coming back on the Mac's leave (mac-timing).
pub const LEAVE_MS: u32 = 500;

/// Measured exit (ms, visible share): the home space is 0.43 in when it first shows.
const LEAVE_POINTS: [(f64, f64); 9] = [
    (0.0, 0.43),
    (67.0, 0.516),
    (133.0, 0.600),
    (200.0, 0.689),
    (267.0, 0.798),
    (333.0, 0.896),
    (400.0, 0.967),
    (467.0, 0.997),
    (483.0, 1.0),
];

/// The coming space's visible share, straight between the measured points.
pub fn slide_in(t: Duration) -> f64 {
    let ms = t.as_secs_f64() * 1000.0;
    let mut last = LEAVE_POINTS[0];
    for point in LEAVE_POINTS {
        if ms <= point.0 {
            if point.0 <= last.0 {
                return point.1;
            }
            return last.1 + (point.1 - last.1) * (ms - last.0) / (point.0 - last.0);
        }
        last = point;
    }
    1.0
}

/// The leaving window's own clock (mac-timing): [`ease`] over 474 ms, from 20 ms after home is first seen.
const SHRINK_LEAD_MS: f64 = 20.0;
const SHRINK_MS: f64 = 474.0;

/// The leaving window's way from the full screen (0) to its old place (1), `t` after the leave began.
pub fn shrink(t: Duration) -> f64 {
    ease((t.as_secs_f64() * 1000.0 - SHRINK_LEAD_MS) / SHRINK_MS)
}

/// How a slide moves: the Mac's enter curve, or its leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// [`slide_out`] over [`SLIDE_MS`]: keys, follow, enter.
    Out,
    /// [`slide_in`] over [`LEAVE_MS`]: the leave.
    In,
}

impl Curve {
    pub fn length(self) -> Duration {
        Duration::from_millis(u64::from(match self {
            Curve::Out => SLIDE_MS,
            Curve::In => LEAVE_MS,
        }))
    }

    /// The share of the way from the old space to the new one, `t` after the slide began.
    pub fn at(self, t: Duration) -> f64 {
        match self {
            Curve::Out => slide_out(t),
            Curve::In => slide_in(t),
        }
    }
}

/// Where the old (`from`) and new (`to`) spaces sit across a screen `width` wide at progress `p`.
pub fn slide_offsets(width: i32, p: f64, toward_right: bool) -> (i32, i32) {
    let w = f64::from(width);
    let gone = (w * p.clamp(0.0, 1.0)).round() as i32;
    if toward_right {
        (-gone, width - gone)
    } else {
        (gone, gone - width)
    }
}

/// An overlay, as the choice for the next animation sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// The screen its last animation was on, or that it is kept for.
    pub screen: Option<Rect>,
    pub up: bool,
    /// The number of its last animation; 0: none yet.
    pub asked: u64,
}

/// The overlay for an animation on `screen`: that screen's, else one that is down and of no screen yet, else the one used longest ago.
pub fn overlay_for(slots: &[Slot], screen: Rect) -> Option<usize> {
    let rank = |s: &Slot| (s.screen != Some(screen), s.up, s.screen.is_some(), s.asked);
    (0..slots.len()).min_by_key(|&i| rank(&slots[i]))
}

/// Enter: asked, moved, switched, over; leave: asked, switched, over (its window and home go on moving).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Idle,
    /// Handed to the animation thread, overlay not up yet; no desktop work done.
    EnterAsked,
    /// On its own desktop under the growing overlay; the switch waits for the grow's end.
    EnterMoved,
    /// Own desktop on screen, window focused; the overlay goes two compositor frames later.
    EnterSwitched,
    /// Handed to the animation thread, overlay not up yet; no desktop work done.
    LeaveAsked,
    /// Window and user home beneath the overlay; the animation thread is told.
    LeaveSwitched,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// `UP` (animation thread): the overlay is on screen.
    Up,
    /// `AT_END` (animation thread): the grow reached the maximized frame.
    AtEnd,
    /// `LANDED` (animation thread): the window is on its cover, the overlay still over it.
    Landed,
    /// `DONE` (animation thread): an enter's overlay is gone; a leave's knows of the switch and runs on by itself.
    Done,
    /// `FAILED` (animation thread): a DWM call failed or its guard fired; the overlay is gone.
    Failed,
    /// Engine ends it: window gone, minimized or restored before the switch, or a quit.
    Abort,
    /// The engine's watchdog ([`watchdog`]): its time is over and it is still under way.
    Watchdog,
    /// Its engine step ended it: failed and undone, or nothing to show (a leave with no switch).
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Nothing: the event does not belong to this stage.
    Nothing,
    /// Enter: create, name and move to the own desktop; then tell the thread (`MOVED`).
    Move,
    /// Enter: switch to the own desktop, tell the thread (`SWITCHED`), focus the window.
    Switch,
    /// Enter: what is left to place, its title bar out of sight, while the overlay still hides it.
    Settle,
    /// Leave: move home, switch home (`SWITCHED`), focus, remove the own desktop.
    GoHome,
    /// It is over; the overlay went by itself.
    Finish,
    /// The rest, from this stage on, the instant way; the overlay down at once.
    Instant(Stage),
    /// The overlay taken down at once; it is over (nothing is left to do).
    Release,
}

impl Effect {
    pub fn ends(self) -> bool {
        matches!(self, Effect::Finish | Effect::Instant(_) | Effect::Release)
    }
}

/// Every stage under way can fall back to the instant path; a late message changes nothing.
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
        (S::EnterSwitched, E::Landed) => (S::EnterSwitched, F::Settle),
        (S::LeaveAsked, E::Up) => (S::LeaveSwitched, F::GoHome),
        (S::EnterSwitched | S::LeaveSwitched, E::Done) => (S::Idle, F::Finish),
        (_, E::Up | E::AtEnd | E::Landed | E::Done) => (stage, F::Nothing),
    }
}

/// Shown and not minimized; till the switch also maximized (an enter's start, a leave's trigger).
pub fn stands(stage: Stage, gone: bool, maximized: bool, minimized: bool) -> bool {
    let switched = matches!(stage, Stage::EnterSwitched | Stage::LeaveSwitched);
    !gone && !minimized && (maximized || switched)
}

/// The engine watchdog's verdict on one animation (PRD section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watchdog {
    /// Its time is over: take it down now.
    TakeDown,
    /// Look again this much later: it has that long yet.
    Wait(Duration),
    /// There is nothing to guard.
    Done,
}

/// An animation under way, as the watchdog sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Age {
    /// Since it was asked for.
    pub asked: Duration,
    /// Since its overlay was on screen; `None`: not yet.
    pub up: Option<Duration>,
    /// Its own length, on top of the limit from "up".
    pub length: Duration,
}

/// `limit` from the ask to "up", then `limit` and its length from "up"; per animation, so a stale fire cuts nothing.
pub fn watchdog(age: Option<Age>, limit: Duration) -> Watchdog {
    let Some(age) = age else {
        return Watchdog::Done;
    };
    let (since, limit) = match age.up {
        Some(up) => (up, limit + age.length),
        None => (age.asked, limit),
    };
    if since >= limit {
        Watchdog::TakeDown
    } else {
        Watchdog::Wait(limit - since)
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
        // At s = 0.25, 0.5, 0.75: x(s) = 3(1-s)²s·0.2 + 3(1-s)s²·0.05 + s³, y(s) = 3(1-s)s² + s³.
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

    /// An enter asked for `asked` ms ago, up since `up` ms.
    fn enter(asked: u64, up: Option<u64>) -> Option<Age> {
        Some(Age {
            asked: ms(asked),
            up: up.map(ms),
            length: ENTER_LENGTH,
        })
    }

    /// A leave: its window shrinks while home slides in.
    fn leave(asked: u64, up: Option<u64>) -> Option<Age> {
        Some(Age {
            asked: ms(asked),
            up: up.map(ms),
            length: Curve::In.length(),
        })
    }

    #[test]
    fn watchdog_takes_an_animation_not_up_in_time_down() {
        for age in [enter, leave] {
            assert_eq!(watchdog(age(1000, None), LIMIT), Watchdog::TakeDown);
            assert_eq!(watchdog(age(1300, None), LIMIT), Watchdog::TakeDown);
        }
    }

    #[test]
    fn watchdog_never_cuts_a_younger_animation_short() {
        for age in [enter, leave] {
            // A stale fire handled after the next animation started: that one gets its own second.
            assert_eq!(watchdog(age(30, None), LIMIT), Watchdog::Wait(ms(970)));
            // A timer that fires a little early.
            assert_eq!(watchdog(age(990, None), LIMIT), Watchdog::Wait(ms(10)));
        }
    }

    #[test]
    fn watchdog_counts_anew_from_up_with_the_animations_length() {
        // As recorded in the VM: two enters and a leave cut a second after they were asked for.
        assert_eq!(
            watchdog(enter(1035, Some(826)), LIMIT),
            Watchdog::Wait(ms(639))
        );
        assert_eq!(
            watchdog(enter(1028, Some(817)), LIMIT),
            Watchdog::Wait(ms(648))
        );
        assert_eq!(
            watchdog(leave(1025, Some(412)), LIMIT),
            Watchdog::Wait(ms(1088))
        );
    }

    #[test]
    fn watchdog_takes_a_hung_animation_down() {
        assert_eq!(
            watchdog(enter(1600, Some(1464)), LIMIT),
            Watchdog::Wait(ms(1))
        );
        assert_eq!(watchdog(enter(1600, Some(1465)), LIMIT), Watchdog::TakeDown);
        assert_eq!(
            watchdog(leave(1600, Some(1499)), LIMIT),
            Watchdog::Wait(ms(1))
        );
        assert_eq!(watchdog(leave(1600, Some(1500)), LIMIT), Watchdog::TakeDown);
    }

    #[test]
    fn an_enters_length_covers_its_grow_and_its_slide() {
        assert_eq!(ENTER_LENGTH, ms(u64::from(DURATION_MS)));
        assert!(ENTER_LENGTH >= Curve::Out.length());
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
    fn the_overlay_outlasts_the_covers_fade_but_not_the_guard() {
        let long = ms(5000);
        // Counted from the landing, not from the switch.
        assert!(!cover_settled(ms(450), Some(ms(349)), long));
        assert!(cover_settled(ms(450), Some(ms(350)), long));
        // An app that does not do the cover is waited for only so long.
        assert!(!cover_settled(ms(499), None, long));
        assert!(cover_settled(ms(500), None, long));
        // The guard is near: at once.
        assert!(!cover_settled(ms(10), Some(ms(5)), ms(201)));
        assert!(cover_settled(ms(10), Some(ms(5)), ms(200)));
        assert!(cover_settled(ms(10), None, Duration::ZERO));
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

    /// A frame interval for the tests that are not about it: 60 Hz.
    const F: Duration = Duration::from_micros(16_667);

    /// Each rect's draw time (since the event) and progress, and when (after the first) it ended.
    fn run_grow(
        first: Duration,
        frame: Duration,
        moved_at: Option<Duration>,
        limit: Duration,
    ) -> (Vec<(Duration, f64)>, Option<Duration>) {
        let mut grow = Grow::new(first, frame);
        let mut frames = Vec::new();
        let mut run = Duration::ZERO;
        let mut moved = false;
        while run <= limit {
            let now = first + run;
            if let Some(at) = moved_at
                && !moved
                && run >= at
            {
                grow.moved(now);
                moved = true;
            }
            frames.push((now, grow.at(now)));
            if grow.ended() {
                return (frames, Some(run));
            }
            run += frame;
        }
        (frames, None)
    }

    #[test]
    fn on_screen_is_one_frame_after_now() {
        assert_eq!(
            on_screen(ms(40), Duration::from_micros(6_944)),
            Duration::from_micros(46_944)
        );
        assert_eq!(on_screen(Duration::ZERO, ms(16)), ms(16));
    }

    #[test]
    fn grow_starts_ahead_of_the_native_maximize() {
        for drawn in [0, 10, 23, 48, 100] {
            let drawn = ms(drawn);
            let mut grow = Grow::new(drawn, F);
            let start = grow.at(drawn);
            let want = (native(drawn + F) + AHEAD).min(1.0);
            assert!(
                (start - want).abs() < 1e-6,
                "drawn {drawn:?} after the event: starts at {start}, want {want}"
            );
        }
        // Past the native estimate's end it starts (and ends) full size.
        let late = ms(u64::from(NATIVE_MS));
        let mut grow = Grow::new(late, F);
        assert_eq!(grow.at(late), 1.0);
        assert!(grow.ended());
    }

    /// Compositor frame intervals from 144 Hz to 60 Hz, in µs.
    const FRAMES_US: [u64; 6] = [6_944, 8_333, 11_111, 13_889, 15_625, 16_667];

    /// Where in a frame the composition after the first rect comes (none precedes the first).
    const PHASES: [f64; 4] = [0.01, 0.25, 0.5, 1.0];

    #[test]
    fn grow_starts_ahead_of_the_native_maximize_whatever_the_put_up() {
        // First rect drawn `put_up` after the event; the next composition shows it, within a frame.
        for put_up in 0..=100 {
            for frame in FRAMES_US.map(Duration::from_micros) {
                let drawn = ms(put_up);
                let mut grow = Grow::new(drawn, frame);
                let start = grow.at(drawn);
                for phase in PHASES {
                    let shown = drawn + frame.mul_f64(phase);
                    let native = native(shown);
                    assert!(
                        start >= (native + AHEAD).min(1.0) - 1e-9,
                        "put-up {put_up} ms, frame {frame:?}, shown {shown:?}: starts at {start:.3}, native at {native:.3}"
                    );
                }
            }
        }
    }

    #[test]
    fn grow_stays_ahead_of_the_native_maximize_in_every_frame() {
        // Later rects are drawn as compositions end; until moved, each shows ahead of native.
        for put_up in 0..=100 {
            for frame in FRAMES_US.map(Duration::from_micros) {
                for phase in PHASES {
                    let drawn = ms(put_up);
                    let mut grow = Grow::new(drawn, frame);
                    let mut p = grow.at(drawn);
                    let mut shown = drawn + frame.mul_f64(phase);
                    while shown < ms(600) {
                        let native = native(shown);
                        assert!(
                            p >= (native + AHEAD).min(1.0) - 1e-9,
                            "put-up {put_up} ms, frame {frame:?}, phase {phase}: {p:.3} on screen at {shown:?}, native at {native:.3}"
                        );
                        p = grow.at(shown);
                        shown += frame;
                    }
                }
            }
        }
    }

    #[test]
    fn grow_is_never_behind_the_native_maximize_until_moved() {
        let (frames, _) = run_grow(ms(20), ms(4), None, ms(600));
        for (drawn, p) in frames {
            let native = (native(drawn + ms(4)) + AHEAD).min(1.0);
            assert!(
                p + 1e-9 >= native,
                "drawn at {drawn:?}: {p} behind {native}"
            );
        }
    }

    #[test]
    fn grow_never_goes_back_and_ends_at_the_maximized_frame() {
        for first in [0, 20, 60] {
            for moved_at in [None, Some(0), Some(30), Some(100), Some(300)] {
                for frame in [1, 16, 33, 120] {
                    let (frames, ended) =
                        run_grow(ms(first), ms(frame), moved_at.map(ms), ms(2000));
                    let ended = ended.unwrap_or_else(|| {
                        panic!("first {first} moved {moved_at:?} frame {frame}: never ended")
                    });
                    for pair in frames.windows(2) {
                        assert!(
                            pair[1].1 >= pair[0].1,
                            "first {first} moved {moved_at:?} frame {frame}: goes back {pair:?}"
                        );
                    }
                    assert_eq!(frames.last().map(|f| f.1), Some(1.0));
                    // Never longer than the Mac's whole grow (plus a frame).
                    assert!(
                        ended <= ms(u64::from(DURATION_MS) + frame),
                        "first {first} moved {moved_at:?} frame {frame}: ended after {ended:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn grow_moved_at_once_runs_the_rest_of_the_macs_curve() {
        // Moved as it comes up: the rest of the curve, from where it starts.
        let first = ms(10);
        let mut grow = Grow::new(first, F);
        let start = grow.at(first);
        assert!(!grow.is_moved());
        grow.moved(first);
        assert!(grow.is_moved());
        let t0 = ease_inverse(start);
        let half = Duration::from_secs_f64((1.0 - t0) * f64::from(DURATION_MS) / 2000.0);
        let want = ease(t0 + (1.0 - t0) / 2.0);
        assert!((grow.at(first + half) - want).abs() < 1e-3);
        let rest = Duration::from_secs_f64((1.0 - t0) * f64::from(DURATION_MS) / 1000.0);
        assert_eq!(grow.at(first + rest + ms(1)), 1.0);
        assert!(grow.ended());
    }

    #[test]
    fn a_covered_grow_is_seen_however_late_the_overlay_comes() {
        // The Mac's curve from the maximize on: under half way when the overlay comes 80 ms late, never at its end.
        for late in [0, 40, 80, 100, 150] {
            let mut grow = Grow::covered(F);
            let start = grow.at(ms(late));
            let want = ease((ms(late) + F).as_secs_f64() * 1000.0 / f64::from(DURATION_MS));
            assert!((start - want).abs() < 1e-9, "{late}: {start}, want {want}");
            assert!(start < 0.8 && !grow.ended(), "{late}: starts at {start}");
            assert!(start <= Grow::new(ms(late), F).at(ms(late)));
        }
        // Told that the window moved, it goes on; it ends as the Mac's does.
        let mut grow = Grow::covered(F);
        let before = grow.at(ms(100));
        grow.moved(ms(101));
        assert!(grow.is_moved() && grow.at(ms(102)) - before < 0.05);
        assert!(grow.at(ms(400)) < 1.0);
        assert_eq!(grow.at(ENTER_LENGTH), 1.0);
        // No black under it after all: ahead of Windows' maximize from there on, not back.
        let mut bare = Grow::new(ms(100), F);
        assert!(bare.at(ms(100)) >= before);
    }

    #[test]
    fn the_leaving_window_shrinks_while_home_slides_in() {
        assert!(shrink(ms(0)) < 1e-9 && shrink(ms(20)) < 1e-9);
        // Measured: half way about 100 ms after its lead, all but there at three quarters of its time.
        assert!((0.4..0.6).contains(&shrink(ms(124))), "{}", shrink(ms(124)));
        assert!(shrink(ms(376)) > 0.9);
        assert!((shrink(Curve::In.length()) - 1.0).abs() < 1e-9);
        assert!(monotonic_f(|t| shrink(ms(t)), 0..=LEAVE_MS as u64));
        assert_eq!(lerp_rect(TO, FROM, shrink(Curve::In.length())), FROM);
    }

    #[test]
    fn grow_goes_on_from_where_it_is_once_moved() {
        // The native estimate pulled it ahead of the curve; moved, it goes on from there, not back.
        let mut grow = Grow::new(ms(5), F);
        let before = grow.at(ms(60));
        grow.moved(ms(60));
        let after = grow.at(ms(61));
        assert!(
            after >= before && after - before < 0.05,
            "{before} -> {after}"
        );
    }

    #[test]
    fn an_enter_skips_the_grow_only_while_windows_does_not_animate() {
        let still = |effects, min_max| windows_still(WindowsAnimates { effects, min_max });
        // Both on: every window grows, Chromium's too.
        assert_eq!(still(true, true), None);
        assert_eq!(
            still(false, true),
            Some("Windows' animation effects are off")
        );
        assert_eq!(
            still(true, false),
            Some("Windows' minimize and maximize animation is off")
        );
        assert_eq!(
            still(false, false),
            Some("Windows' animation effects and its minimize and maximize animation are off")
        );
    }

    #[test]
    fn a_thumbnail_leaves_out_what_is_past_the_screen() {
        let r = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        let monitor = r(0, 0, 3840, 2160);
        // Measured at 150 %: normal, half off the screen, maximized: all of it, which is its frame.
        let normal = (r(300, 200, 1500, 1000), r(309, 200, 1491, 991));
        assert_eq!(
            shown_part(normal.0, normal.1, monitor, false, 0, false),
            None
        );
        let off = (r(-600, 200, 600, 1000), r(-591, 200, 591, 991));
        assert_eq!(shown_part(off.0, off.1, monitor, false, 0, false), None);
        let maximized = r(-11, -11, 3851, 2171);
        assert_eq!(
            shown_part(maximized, monitor, monitor, true, 0, false),
            None
        );
        // Full screen, its title bar above the screen: without it.
        let window = r(-11, -45, 3851, 2171);
        let frame = r(0, -45, 3840, 2160);
        assert_eq!(
            shown_part(window, frame, monitor, true, 0, false),
            Some(r(11, 45, 3851, 2205))
        );
        // Cut before, normal by now: its frame, asked for.
        assert_eq!(
            shown_part(normal.0, normal.1, monitor, false, 0, true),
            Some(r(9, 0, 1191, 791))
        );
    }

    #[test]
    fn the_picture_stays_when_the_title_bar_goes_above_the_screen() {
        let r = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        let monitor = r(0, 0, 3840, 2160);
        // Measured at 150 %: on its cover with 45 px of title bar, then placed 45 px higher.
        let covered = shown_part(
            r(-9, 0, 3849, 2169),
            r(0, 0, 3840, 2160),
            monitor,
            true,
            45,
            true,
        );
        let hidden = shown_part(
            r(-9, -45, 3849, 2169),
            r(0, -45, 3840, 2160),
            monitor,
            true,
            45,
            true,
        );
        // The app's own first row is on top in both.
        assert_eq!(covered.map(|p| p.top), Some(45));
        assert_eq!(hidden.map(|p| p.top), Some(45));
        // Half way through the grow, half of it is gone.
        let maximized = r(-11, -11, 3851, 2171);
        assert_eq!(
            shown_part(maximized, monitor, monitor, true, 17, false),
            Some(r(11, 28, 3851, 2171))
        );
    }

    #[test]
    fn a_pace_counts_the_late_frames_of_what_moves() {
        let start = Instant::now();
        let every = Duration::from_micros(4166);
        let at = |us| start + Duration::from_micros(us);
        let mut pace = Pace::from(start, every);
        pace.frame(at(4_166), true);
        pace.frame(at(8_400), true);
        assert_eq!(pace.to_string(), "drawn=2 late=0 worst_us=4234");
        // Two frames missed.
        pace.frame(at(20_900), true);
        assert_eq!(pace.to_string(), "drawn=3 late=1 worst_us=12500");
        // At rest nothing is late.
        pace.frame(at(90_000), false);
        assert_eq!(pace.to_string(), "drawn=3 late=1 worst_us=12500");
    }

    #[test]
    fn off_is_the_farthest_edge_on_the_screen() {
        let r = |left, top, right, bottom| Rect {
            left,
            top,
            right,
            bottom,
        };
        let monitor = r(0, 0, 3840, 2160);
        let (a, b) = (r(100, 100, 1300, 900), r(100, 140, 1290, 900));
        assert_eq!(off(a, a, monitor), 0);
        assert_eq!(off(a, b, monitor), 40);
        // Measured: full screen, its frame 2 px past the screen at three sides, its title bar above it.
        let frame = r(-2, -45, 3842, 2162);
        assert_eq!(off(seen(frame, monitor, true, 45), monitor, monitor), 0);
        // Its title bar still on the screen is a jump to come.
        let shown = r(-2, 0, 3842, 2162);
        assert_eq!(off(seen(shown, monitor, true, 45), monitor, monitor), 45);
        // Measured: back at an old place that itself reaches past the screen.
        assert_eq!(off(seen(shown, monitor, true, 0), shown, monitor), 0);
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

    /// Never falls over `range`, one ms at a time.
    fn monotonic_f(f: impl Fn(u64) -> f64, range: std::ops::RangeInclusive<u64>) -> bool {
        let values: Vec<f64> = range.map(f).collect();
        values.windows(2).all(|pair| pair[1] >= pair[0])
    }

    #[test]
    fn slide_out_follows_the_mac_desktop() {
        assert_eq!(slide_out(ms(0)), 0.0);
        assert!(slide_out(ms(13)) < 0.01);
        let mid = slide_out(ms(210));
        assert!((0.40..0.50).contains(&mid), "{mid}"); // measured 0.421 at 200 ms, 0.477 at 217 ms
        assert!(slide_out(ms(407)) > 0.99);
        assert_eq!(slide_out(ms(SLIDE_MS as u64)), 1.0);
        assert!(monotonic_f(|t| slide_out(ms(t)), 0..=SLIDE_MS as u64));
    }

    #[test]
    fn slide_in_follows_the_measured_exit() {
        assert!((slide_in(ms(67)) - 0.516).abs() < 1e-9);
        assert!((slide_in(ms(300)) - 0.847).abs() < 1e-3);
        assert_eq!(slide_in(ms(LEAVE_MS as u64)), 1.0);
        assert!(monotonic_f(|t| slide_in(ms(t)), 0..=LEAVE_MS as u64));
    }

    #[test]
    fn a_slide_moves_the_old_space_out_and_the_new_one_in() {
        assert_eq!(slide_offsets(1024, 0.0, true), (0, 1024));
        assert_eq!(slide_offsets(1024, 0.5, true), (-512, 512));
        assert_eq!(slide_offsets(1024, 1.0, true), (-1024, 0));
        // Mirrored for a step left.
        assert_eq!(slide_offsets(1024, 0.25, false), (256, -768));
        assert_eq!(slide_offsets(1024, 1.0, false), (1024, 0));
        // Side by side all the way, never past either end.
        for i in -10..=110 {
            let p = f64::from(i) / 100.0;
            for right in [true, false] {
                let (from, to) = slide_offsets(1920, p, right);
                assert_eq!((to - from).abs(), 1920, "p {p} right {right}");
                assert!(
                    from.abs() <= 1920 && to.abs() <= 1920,
                    "p {p} right {right}"
                );
            }
        }
    }

    #[test]
    fn each_curve_ends_its_slide_at_its_length() {
        assert_eq!(Curve::Out.length(), ms(u64::from(SLIDE_MS)));
        assert_eq!(Curve::In.length(), ms(u64::from(LEAVE_MS)));
        for curve in [Curve::Out, Curve::In] {
            assert_eq!(curve.at(curve.length()), 1.0, "{curve:?}");
            assert_eq!(curve.at(ms(10_000)), 1.0, "{curve:?}");
        }
        // The leave's home space is part way in when it first shows; the enter's old space is still home.
        assert_eq!(Curve::Out.at(Duration::ZERO), 0.0);
        assert!((Curve::In.at(Duration::ZERO) - 0.43).abs() < 1e-9);
    }

    #[test]
    fn each_screen_slides_on_its_own_overlay() {
        let screen = |left: i32| Rect {
            left,
            top: 0,
            right: left + 1024,
            bottom: 720,
        };
        let (primary, left, right) = (screen(0), screen(-1024), screen(1024));
        let slot = |screen, up, asked| Slot { screen, up, asked };
        // Its own one, also while it is up: only that screen's animation is cut.
        let two = [slot(Some(primary), true, 7), slot(Some(left), true, 8)];
        assert_eq!(overlay_for(&two, primary), Some(0));
        assert_eq!(overlay_for(&two, left), Some(1));
        // The first one is kept for the primary; the other screen takes the free one, whichever slides first.
        let fresh = [slot(Some(primary), false, 0), slot(None, false, 0)];
        assert_eq!(overlay_for(&fresh, left), Some(1));
        assert_eq!(overlay_for(&fresh, primary), Some(0));
        // A screen that moved: one that is down, used longest ago.
        let used = [
            slot(Some(primary), true, 3),
            slot(Some(left), false, 9),
            slot(Some(screen(5000)), false, 4),
        ];
        assert_eq!(overlay_for(&used, right), Some(2));
        // Every one up (a screen just plugged in): the oldest gives way.
        assert_eq!(overlay_for(&two, right), Some(0));
        assert_eq!(overlay_for(&[], primary), None);
    }

    #[test]
    fn stands_until_the_window_changes() {
        // Before the switch: shown, maximized, not minimized (a leave's trigger is a maximize too).
        for stage in [Stage::EnterAsked, Stage::EnterMoved, Stage::LeaveAsked] {
            assert!(stands(stage, false, true, false), "{stage:?}");
            assert!(!stands(stage, true, true, false), "{stage:?} closed");
            assert!(!stands(stage, false, false, false), "{stage:?} restored");
            assert!(!stands(stage, false, true, true), "{stage:?} minimized");
        }
        // After it wingspan placed the window itself: only closed or minimized ends it.
        for stage in [Stage::EnterSwitched, Stage::LeaveSwitched] {
            assert!(stands(stage, false, false, false), "{stage:?}");
            assert!(stands(stage, false, true, false), "{stage:?} maximized");
            assert!(!stands(stage, true, false, false), "{stage:?} closed");
            assert!(!stands(stage, false, false, true), "{stage:?} minimized");
        }
    }

    const UNDER_WAY: [Stage; 5] = [
        Stage::EnterAsked,
        Stage::EnterMoved,
        Stage::EnterSwitched,
        Stage::LeaveAsked,
        Stage::LeaveSwitched,
    ];
    const ALL_EVENTS: [Event; 8] = [
        Event::Up,
        Event::AtEnd,
        Event::Landed,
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
        // The title bar goes while the overlay is still up.
        assert_eq!(
            step(S::EnterSwitched, Event::Landed),
            (S::EnterSwitched, F::Settle)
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
        // FAILED before UP (thumbnail could not be registered): all instant, overlay down at once.
        let (after, effect) = step(Stage::EnterAsked, Event::Failed);
        assert_eq!(after, Stage::Idle);
        assert_eq!(effect, Effect::Instant(Stage::EnterAsked));
        assert!(effect.ends());
        // The same for a leave.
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
            (S::EnterMoved, E::Landed),
            (S::EnterMoved, E::Done),
            (S::EnterSwitched, E::Up),
            (S::EnterSwitched, E::AtEnd),
            (S::LeaveAsked, E::AtEnd),
            (S::LeaveAsked, E::Done),
            (S::LeaveSwitched, E::Up),
            (S::LeaveSwitched, E::AtEnd),
            (S::LeaveSwitched, E::Landed),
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
        // Every pair has an answer; only ends end it; an effect doing work moves the stage on.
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
