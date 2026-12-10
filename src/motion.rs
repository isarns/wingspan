//! The Mac-style animation's motion (PRD section 5): the timing and easing
//! measured from the Mac, window rectangles in between, and when the
//! watchdog takes a freeze-frame down. Pure, no Windows imports.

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

/// What the engine's watchdog does when its timer fires (PRD section 5:
/// the overlay is always removed within about a second).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watchdog {
    /// The freeze-frame up was asked for the limit ago or longer: take it
    /// down now.
    TakeDown,
    /// Look again this much later: the freeze-frame up is younger, or the
    /// newest freeze may still come up.
    Wait(Duration),
    /// Nothing is up, and nothing can come up any more: stop.
    Done,
}

/// The watchdog's verdict. `up`: how long ago the freeze-frame whose
/// thumbnail is registered now was asked for (`None`: none is); `newest`:
/// how long ago the newest freeze was asked for; `limit`: how long a
/// freeze-frame may stay up.
///
/// Tied to the freeze-frame, not to the timer: a fire that comes early, or
/// that was due for an earlier freeze when the next one started, never
/// takes a younger freeze-frame down; it waits for that one's own time. A
/// freeze handed over less than `limit` ago may still come up (the
/// animation thread may not have got to it yet), so it is waited for too.
pub fn watchdog(up: Option<Duration>, newest: Duration, limit: Duration) -> Watchdog {
    match up {
        Some(age) if age >= limit => Watchdog::TakeDown,
        Some(age) => Watchdog::Wait(limit - age),
        None if newest < limit => Watchdog::Wait(limit - newest),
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
    fn watchdog_takes_an_overdue_freeze_frame_down() {
        assert_eq!(
            watchdog(Some(ms(1000)), ms(1000), LIMIT),
            Watchdog::TakeDown
        );
        // One still up behind a newer freeze (the animation thread hangs
        // and has not got to the newer one yet).
        assert_eq!(watchdog(Some(ms(1300)), ms(200), LIMIT), Watchdog::TakeDown);
    }

    #[test]
    fn watchdog_never_cuts_a_younger_freeze_frame_short() {
        // A fire that was due for an earlier freeze, handled just after the
        // next freeze-frame came up: that one gets its own second.
        assert_eq!(
            watchdog(Some(ms(30)), ms(30), LIMIT),
            Watchdog::Wait(ms(970))
        );
        // A timer that fires a little early.
        assert_eq!(
            watchdog(Some(ms(990)), ms(990), LIMIT),
            Watchdog::Wait(ms(10))
        );
    }

    #[test]
    fn watchdog_waits_for_a_freeze_that_may_still_come_up() {
        // Nothing registered yet, but the newest freeze was handed over
        // 80 ms ago (the animation thread is slow to get to it).
        assert_eq!(watchdog(None, ms(80), LIMIT), Watchdog::Wait(ms(920)));
    }

    #[test]
    fn watchdog_stops_when_nothing_is_left_to_guard() {
        assert_eq!(watchdog(None, ms(1000), LIMIT), Watchdog::Done);
        assert_eq!(watchdog(None, ms(5000), LIMIT), Watchdog::Done);
    }
}
