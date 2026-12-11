//! The core decision: what to do with one top-level window, given what is
//! known about it right now. Pure, no Windows imports (PRD section 8).

use std::time::{Duration, Instant};

/// Everything [`decide`] needs to know about one top-level window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// wingspan is enabled (`enabled` in the settings; not paused).
    pub enabled: bool,
    /// The window's program is on the exclusion list, or runs above
    /// wingspan (see [`above`]).
    pub excluded: bool,
    /// The window has its own desktop: tracked from rule 1 until rule 2, 3 or 6.
    pub tracked: bool,
    /// The window was destroyed or hidden.
    pub gone: bool,
    /// The window is tracked, but its own desktop no longer exists or the
    /// window is no longer on it. When `gone` is true, set `displaced` only
    /// if the own desktop itself no longer exists.
    pub displaced: bool,
    /// The window was maximized the last time it was neither minimized nor
    /// fullscreen, or Windows reported it maximized while it was fullscreen
    /// (see [`was_maximized_after`]). Un-minimizing an untracked maximized
    /// window, or an untracked maximized window leaving fullscreen, must
    /// not look like a maximize done by hand. On first sight of a window
    /// the caller sets this to `maximized` (for a minimized window: whether
    /// it will come back maximized), and while the window is still
    /// [`opening`] it records a maximize here without asking [`decide`],
    /// so a window that opens maximized never counts as maximized by hand.
    pub was_maximized: bool,
    /// The window is maximized now.
    pub maximized: bool,
    /// The window is minimized now.
    pub minimized: bool,
    /// The window covers its whole monitor (see [`is_fullscreen`]).
    pub fullscreen: bool,
    /// The window is the foreground window.
    pub foreground: bool,
}

/// What to do with the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Rule 1 (Maximize): give the window its own desktop, go there, start tracking.
    Enter,
    /// Rules 2 (Restore) and 3 (Close): go home, remove its own desktop, stop tracking.
    /// For a closed window (rule 3) there is no window to move, and wingspan
    /// goes home only if the user was looking at its own desktop.
    Leave,
    /// Rule 6 (Reality disagrees): its own desktop is gone or it was moved off it; just stop tracking.
    Forget,
    /// Do nothing.
    Nothing,
}

/// Decides what to do with one window. The first matching case wins:
///
/// 1. Not tracked: [`Action::Enter`] only for a maximize by hand (rule 1 with
///    the notes "By hand only", "Foreground only" and "Paused"), never for
///    a window that is fullscreen; otherwise [`Action::Nothing`].
/// 2. Displaced: [`Action::Forget`] (rule 6).
/// 3. Gone: [`Action::Leave`] (rule 3).
/// 4. Minimized or fullscreen: [`Action::Nothing`] (rules 4 and 5).
/// 5. Not maximized: [`Action::Leave`] (rule 2).
/// 6. Still maximized: [`Action::Nothing`].
///
/// Pausing wingspan or excluding an app only stops rule 1. Windows already
/// tracked still follow rules 2 to 6.
pub fn decide(facts: Facts) -> Action {
    let Facts {
        enabled,
        excluded,
        tracked,
        gone,
        displaced,
        was_maximized,
        maximized,
        minimized,
        fullscreen,
        foreground,
    } = facts;

    if !tracked {
        // A window going fullscreen is out of scope (PRD section 3), even
        // when Windows also reports it maximized.
        let by_hand = enabled
            && !excluded
            && !gone
            && foreground
            && maximized
            && !minimized
            && !fullscreen
            && !was_maximized;
        return if by_hand {
            Action::Enter
        } else {
            Action::Nothing
        };
    }
    if displaced {
        Action::Forget
    } else if gone {
        Action::Leave
    } else if minimized || fullscreen {
        Action::Nothing
    } else if !maximized {
        Action::Leave
    } else {
        Action::Nothing
    }
}

/// [`Facts::was_maximized`] to remember after looking at a window: kept
/// while it is minimized; while it is fullscreen, kept, or set if Windows
/// reports it maximized (a captionless window maximized in the background
/// can cover the whole monitor, and must not look maximized by hand once
/// it stops counting as fullscreen); otherwise whether it is maximized.
pub fn was_maximized_after(
    before: bool,
    maximized: bool,
    minimized: bool,
    fullscreen: bool,
) -> bool {
    if minimized {
        before
    } else if fullscreen {
        before || maximized
    } else {
        maximized
    }
}

/// A rectangle on screen, in pixels; `right` and `bottom` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// [`Facts::fullscreen`]: the window's rectangle is exactly its monitor's
/// full rectangle (not the work area), and it has no title bar
/// (`WS_CAPTION`). The title bar is the test that tells fullscreen from a
/// window that merely fills a monitor: a restored window sized to a
/// monitor without a taskbar, or a maximized one there (its frame reaches
/// past every edge), keeps its title bar; a browser after F11, a video
/// player or a borderless game drops it.
pub fn is_fullscreen(window: Bounds, monitor: Bounds, has_caption: bool) -> bool {
    window == monitor && !has_caption
}

/// How long after wingspan first sees a window a maximize of it is only
/// recorded (see [`opening`]).
pub const OPEN_GRACE: Duration = Duration::from_millis(1000);

/// Whether a window wingspan first saw `since_first_seen` ago is still
/// opening: an app that shows its window and then puts back the maximized
/// state it remembered does so within [`OPEN_GRACE`]. Such a maximize is
/// the note "By hand only": recorded, never acted on.
///
/// Both ends are the times the events happened (see [`ticks_ago`]), not
/// when wingspan got to them: while it is busy (an animation runs) the
/// events of other windows wait, and an app's own maximize must not pass
/// for one by hand because it was handled after the grace ran out.
pub fn opening(since_first_seen: Duration) -> bool {
    since_first_seen < OPEN_GRACE
}

/// How long after its first sight a window's event that happened at
/// `happened` came, if the window was still opening then (see
/// [`opening`]); `None` if its opening was over. `first_seen` is when the
/// event happened at which wingspan first saw it. Judged by the events'
/// own times, whenever their turn comes; an event stamped a little before
/// the first sight (the tick count's steps) counts as at it.
pub fn opening_at(first_seen: Instant, happened: Instant) -> Option<Duration> {
    let since = happened.saturating_duration_since(first_seen);
    opening(since).then_some(since)
}

/// How long ago an event happened that Windows stamped `then` (a window
/// event's `dwmsEventTime`), the tick count being `now` now: both on the
/// `GetTickCount` clock, in ms, which wraps every 49.7 days (the
/// difference is taken across the wrap). The clock's steps are about
/// 16 ms.
pub fn ticks_ago(now: u32, then: u32) -> Duration {
    Duration::from_millis(u64::from(now.wrapping_sub(then)))
}

/// The most times wingspan asks Windows to give a window the foreground
/// after a desktop switch (see [`may_request_focus`]).
pub const FOCUS_REQUESTS: u32 = 3;

/// How long after a desktop switch wingspan may still ask for the
/// foreground (see [`may_request_focus`]).
pub const FOCUS_BUDGET: Duration = Duration::from_millis(60);

/// Whether wingspan may ask (again) for the foreground for the window it
/// just switched to, having asked `asked` times so far, `since_switch`
/// after the switch: at most [`FOCUS_REQUESTS`] times, all within
/// [`FOCUS_BUDGET`] of the switch, and never later. A person reacting to
/// the switch takes longer than that, so whatever they click afterwards
/// keeps the focus; and no input has to be told apart from theirs.
pub fn may_request_focus(asked: u32, since_switch: Duration) -> bool {
    asked < FOCUS_REQUESTS && since_switch < FOCUS_BUDGET
}

/// The late reorder: the moves that put each given window's own desktop
/// right of its home, as moving it there during the enter would have.
///
/// `order` is every desktop, left to right; `pairs` holds the `(home, own
/// desktop)` of each window to place (the late reorder hands in the
/// windows entered since its last pass) in the order the windows were
/// entered. No other desktop is moved, an own desktop an earlier pass
/// placed included. A pair whose home or own desktop no longer exists is
/// left alone. Several own desktops of one home end newest first: home,
/// the newest window's desktop, ..., the oldest's.
///
/// Returns `(own desktop, index)` moves to make one after the other, each
/// to a 0-based place in the order as it stands after the moves before it
/// (what `move_desktop` takes). Only the own desktops in `pairs` move, and
/// only those not already in place: other desktops keep their order.
pub fn reorder_moves<T: Copy + PartialEq>(order: &[T], pairs: &[(T, T)]) -> Vec<(T, u32)> {
    let mut live: Vec<(T, T)> = Vec::new();
    for &(home, own) in pairs {
        let exists = |d: T| order.contains(&d);
        if home != own && exists(home) && exists(own) && !live.iter().any(|&(_, o)| o == own) {
            live.push((home, own));
        }
    }
    let is_own = |d: T| live.iter().any(|&(_, own)| own == d);

    // Where everything belongs: the other desktops as they are, then each
    // own desktop put right of its home, in the order the windows entered
    // (so the newest ends nearest home). A home that is itself an own
    // desktop was entered earlier, so it is already in place.
    let mut want: Vec<T> = order.iter().copied().filter(|&d| !is_own(d)).collect();
    for &(home, own) in &live {
        let at = want
            .iter()
            .position(|&d| d == home)
            .map_or(want.len(), |i| i + 1);
        want.insert(at, own);
    }

    // Left to right, each own desktop goes right after what comes before
    // it in `want` (already in place), unless it is there.
    let mut now = order.to_vec();
    let mut moves = Vec::new();
    for (i, &desktop) in want.iter().enumerate() {
        if !is_own(desktop) {
            continue;
        }
        let Some(from) = now.iter().position(|&d| d == desktop) else {
            continue;
        };
        let before = i
            .checked_sub(1)
            .and_then(|b| now.iter().position(|&d| d == want[b]));
        let to = match before {
            Some(before) if from > before => before + 1,
            // Left of it: taking the desktop out shifts it one place left.
            Some(before) => before,
            None => 0,
        };
        if to != from {
            now.remove(from);
            now.insert(to, desktop);
            moves.push((desktop, to as u32));
        }
    }
    moves
}

/// Ends the name of every desktop wingspan makes, so a later start can find
/// and remove leftovers (rule 7). Invisible in Task View: word joiner,
/// zero-width space, word joiner.
pub const MARKER: &str = "\u{2060}\u{200B}\u{2060}";

/// The name for a window's own desktop: the app's name, then [`MARKER`].
pub fn own_desktop_name(app: &str) -> String {
    format!("{app}{MARKER}")
}

/// Whether a desktop name is one wingspan gave (see [`own_desktop_name`]).
pub fn is_own_desktop_name(name: &str) -> bool {
    name.ends_with(MARKER)
}

/// Rule 7, one step: given every desktop, left to right, each with whether
/// it carries the wingspan marker, the next leftover to remove and the
/// desktop that takes whatever is on it: the first marked desktop, with
/// its left neighbour (its right one if it is the first desktop). `None`
/// when no desktop is marked, or only one desktop is left (Windows always
/// keeps one).
///
/// Removing the first marked desktop each time means its left neighbour is
/// never marked, so what was on a leftover ends on the nearest unmarked
/// desktop to its left, or, if there is none, to its right.
pub fn next_leftover<T: Copy>(desktops: &[(T, bool)]) -> Option<(T, T)> {
    if desktops.len() < 2 {
        return None;
    }
    let at = desktops.iter().position(|&(_, marked)| marked)?;
    let fallback = if at > 0 { at - 1 } else { at + 1 };
    Some((desktops[at].0, desktops[fallback].0))
}

/// Whether an error code the desktop API returned means that Explorer,
/// which serves it, is starting: measured in the test VM in the moment
/// after Explorer is started again, `E_NOTIMPL` (0x80004001) while it sets
/// up, then for about 200 ms `RPC_E_DISCONNECTED` (0x80010108) from
/// removing a desktop, before every call works again. Such a failure says
/// nothing about the window or the desktop: the same step works a moment
/// later.
pub fn shell_starting(code: i32) -> bool {
    const E_NOTIMPL: u32 = 0x8000_4001;
    const RPC_E_DISCONNECTED: u32 = 0x8001_0108;
    matches!(code as u32, E_NOTIMPL | RPC_E_DISCONNECTED)
}

/// What to call a window's app: its exe's description (as Task Manager
/// shows it), else the exe's file name without extension, else `"Window"`.
pub fn app_label(description: Option<&str>, exe_path: Option<&str>) -> String {
    if let Some(description) = description.map(str::trim).filter(|d| !d.is_empty()) {
        return description.to_owned();
    }
    let file = exe_path
        .and_then(|path| path.rsplit(['\\', '/']).next())
        .unwrap_or("");
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem).trim();
    if stem.is_empty() {
        "Window".to_owned()
    } else {
        stem.to_owned()
    }
}

/// The integrity level (the last part of a process's mandatory label) a
/// program started normally runs at; one run as administrator runs at
/// High, `0x3000`.
pub const MEDIUM: u32 = 0x2000;

/// Why a window's program runs above wingspan (see [`above`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Above {
    /// At a higher integrity level than wingspan: run as administrator
    /// while wingspan is not.
    Elevated,
    /// Windows does not let wingspan look at the program's level at all.
    Denied,
}

impl Above {
    /// For the log: `reason=…`.
    pub fn word(self) -> &'static str {
        match self {
            Above::Elevated => "elevated",
            Above::Denied => "denied",
        }
    }
}

/// Whether a window's program runs above wingspan, given wingspan's own
/// integrity level (`None` if it cannot read it: taken as [`MEDIUM`]) and
/// the program's (`None` if Windows does not let wingspan look). Such a
/// window is left alone, as if its app were excluded (PRD section 13: a
/// window running as administrator is left alone). While wingspan runs
/// elevated, windows at its own level are windows like any other.
pub fn above(own: Option<u32>, other: Option<u32>) -> Option<Above> {
    match other {
        None => Some(Above::Denied),
        Some(other) if other > own.unwrap_or(MEDIUM) => Some(Above::Elevated),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_is_judged_by_when_the_events_happened() {
        let ms = Duration::from_millis;
        let seen = Instant::now();
        // Maximized 300 ms after it was first seen: opening, however late
        // its turn came (the turn is not an input at all).
        assert_eq!(opening_at(seen, seen + ms(300)), Some(ms(300)));
        assert_eq!(opening_at(seen, seen + ms(999)), Some(ms(999)));
        // A second or more after: a maximize by hand.
        assert_eq!(opening_at(seen, seen + ms(1000)), None);
        assert_eq!(opening_at(seen, seen + ms(1300)), None);
        // Stamped a tick before the first sight: at it.
        assert_eq!(opening_at(seen + ms(16), seen), Some(ms(0)));
    }

    #[test]
    fn ticks_ago_counts_across_the_wrap() {
        let ms = Duration::from_millis;
        assert_eq!(ticks_ago(1_000, 1_000), ms(0));
        assert_eq!(ticks_ago(1_600, 1_000), ms(600));
        // The tick count wrapped between the event and now.
        assert_eq!(ticks_ago(100, u32::MAX - 99), ms(200));
        assert_eq!(ticks_ago(0, u32::MAX), ms(1));
    }

    /// A maximize the user just performed on an ordinary window.
    const MAXIMIZE: Facts = Facts {
        enabled: true,
        excluded: false,
        tracked: false,
        gone: false,
        displaced: false,
        was_maximized: false,
        maximized: true,
        minimized: false,
        fullscreen: false,
        foreground: true,
    };
    /// A tracked window sitting maximized on its own desktop.
    const TRACKED: Facts = Facts {
        tracked: true,
        was_maximized: true,
        ..MAXIMIZE
    };

    #[test]
    fn maximize_by_hand_enters() {
        assert_eq!(decide(MAXIMIZE), Action::Enter);
    }

    #[test]
    fn enter_is_blocked_by() {
        for f in [
            Facts {
                enabled: false,
                ..MAXIMIZE
            }, // paused
            Facts {
                excluded: true,
                ..MAXIMIZE
            }, // exclusion list
            Facts {
                foreground: false,
                ..MAXIMIZE
            }, // background window maximized itself
            Facts {
                was_maximized: true,
                ..MAXIMIZE
            }, // opened already maximized
            Facts {
                maximized: false,
                ..MAXIMIZE
            }, // not maximized
            Facts {
                gone: true,
                ..MAXIMIZE
            }, // hidden or destroyed
            Facts {
                minimized: true,
                ..MAXIMIZE
            }, // minimized
            Facts {
                fullscreen: true,
                ..MAXIMIZE
            }, // went fullscreen (Windows may also report it maximized)
            Facts {
                fullscreen: true,
                maximized: false,
                ..MAXIMIZE
            }, // went fullscreen, not maximized
        ] {
            assert_eq!(decide(f), Action::Nothing, "{f:?}");
        }
    }

    #[test]
    fn tracked_window_stays_put_while() {
        for f in [
            TRACKED, // still maximized
            Facts {
                maximized: false,
                minimized: true,
                ..TRACKED
            }, // rule 4
            Facts {
                maximized: false,
                fullscreen: true,
                ..TRACKED
            }, // rule 5
        ] {
            assert_eq!(decide(f), Action::Nothing, "{f:?}");
        }
    }

    #[test]
    fn restore_or_close_leaves() {
        for f in [
            Facts {
                maximized: false,
                ..TRACKED
            }, // rule 2
            Facts {
                gone: true,
                ..TRACKED
            }, // rule 3
            Facts {
                maximized: false,
                enabled: false,
                ..TRACKED
            }, // paused after tracking
            Facts {
                maximized: false,
                excluded: true,
                ..TRACKED
            }, // excluded after tracking
            Facts {
                maximized: false,
                foreground: false,
                ..TRACKED
            }, // restored from the background
            Facts {
                gone: true,
                maximized: false,
                minimized: true,
                ..TRACKED
            }, // rule 3 beats rule 4: closed while minimized
            Facts {
                gone: true,
                maximized: false,
                fullscreen: true,
                ..TRACKED
            }, // rule 3 beats rule 5: closed while fullscreen
        ] {
            assert_eq!(decide(f), Action::Leave, "{f:?}");
        }
    }

    #[test]
    fn displaced_window_is_forgotten() {
        for f in [
            Facts {
                displaced: true,
                ..TRACKED
            },
            Facts {
                displaced: true,
                gone: true,
                ..TRACKED
            },
            Facts {
                displaced: true,
                maximized: false,
                ..TRACKED
            },
            Facts {
                displaced: true,
                maximized: false,
                minimized: true,
                ..TRACKED
            }, // rule 6 beats rule 4
        ] {
            assert_eq!(decide(f), Action::Forget, "{f:?}");
        }
    }

    #[test]
    fn was_maximized_follows_the_window_while_it_is_plain() {
        for before in [false, true] {
            assert!(was_maximized_after(before, true, false, false));
            assert!(!was_maximized_after(before, false, false, false));
        }
    }

    #[test]
    fn was_maximized_is_kept_while_minimized() {
        for before in [false, true] {
            for maximized in [false, true] {
                for fullscreen in [false, true] {
                    assert_eq!(
                        was_maximized_after(before, maximized, true, fullscreen),
                        before,
                        "{before} {maximized} {fullscreen}"
                    );
                }
            }
        }
    }

    #[test]
    fn was_maximized_is_kept_or_set_while_fullscreen() {
        // A maximized window that goes fullscreen without staying maximized
        // (a browser after F11) is still the maximized window it was.
        assert!(was_maximized_after(true, false, false, true));
        assert!(!was_maximized_after(false, false, false, true));
        // A captionless window maximized in the background can cover the
        // whole monitor: it is recorded as maximized all the same, so it
        // does not look maximized by hand once it stops counting as
        // fullscreen (say, the taskbar shows again).
        assert!(was_maximized_after(false, true, false, true));
        assert!(was_maximized_after(true, true, false, true));
    }

    const MONITOR: Bounds = Bounds {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 768,
    };

    #[test]
    fn exactly_the_monitor_without_a_title_bar_is_fullscreen() {
        // A borderless video window, or a browser after F11 (zoomed or not).
        assert!(is_fullscreen(MONITOR, MONITOR, false));
        // On a second monitor.
        let right = Bounds {
            left: 1024,
            top: 0,
            right: 2944,
            bottom: 1080,
        };
        assert!(is_fullscreen(right, right, false));
    }

    #[test]
    fn a_window_with_a_title_bar_is_never_fullscreen() {
        // A restored window the user sized to fill a monitor that has no
        // taskbar: just a big window.
        assert!(!is_fullscreen(MONITOR, MONITOR, true));
        // A maximized one there: with the taskbar hidden, the frame
        // reaches past every edge.
        let frame = Bounds {
            left: -8,
            top: -8,
            right: 1032,
            bottom: 776,
        };
        assert!(!is_fullscreen(frame, MONITOR, true));
    }

    #[test]
    fn more_than_the_monitor_is_not_fullscreen() {
        // A captionless maximized window with a sizing frame, taskbar
        // hidden: the frame reaches past the edges. That is maximized.
        let frame = Bounds {
            left: -8,
            top: -8,
            right: 1032,
            bottom: 776,
        };
        assert!(!is_fullscreen(frame, MONITOR, false));
    }

    #[test]
    fn a_window_short_of_any_edge_is_not_fullscreen() {
        let edges: [fn(&mut Bounds); 4] = [
            |b| b.left += 1,
            |b| b.top += 1,
            |b| b.right -= 1,
            |b| b.bottom -= 1,
        ];
        for shrink in edges {
            let mut window = MONITOR;
            shrink(&mut window);
            assert!(!is_fullscreen(window, MONITOR, false), "{window:?}");
        }
        // A captionless maximized window above the taskbar: the work area.
        let work_area = Bounds {
            bottom: 720,
            ..MONITOR
        };
        assert!(!is_fullscreen(work_area, MONITOR, false));
    }

    #[test]
    fn a_new_window_is_left_alone_for_a_second() {
        let ms = Duration::from_millis;
        assert_eq!(OPEN_GRACE, ms(1000));
        assert!(opening(ms(0)));
        assert!(opening(ms(999)));
        assert!(!opening(ms(1000)));
        assert!(!opening(ms(60_000)));
    }

    #[test]
    fn focus_is_asked_for_only_right_after_the_switch() {
        let ms = Duration::from_millis;
        assert!(may_request_focus(0, ms(0)));
        assert!(may_request_focus(2, ms(59)));
        assert!(
            !may_request_focus(0, ms(60)),
            "too late, even for a first request"
        );
        assert!(!may_request_focus(0, ms(500)));
        assert!(!may_request_focus(3, ms(0)), "three requests are the most");
        assert_eq!(FOCUS_REQUESTS, 3);
        assert_eq!(FOCUS_BUDGET, ms(60));
    }

    /// `order` after `moves`, each to its index as `move_desktop` does.
    fn moved<T: Copy + PartialEq>(order: &[T], moves: &[(T, u32)]) -> Vec<T> {
        let mut now = order.to_vec();
        for &(desktop, to) in moves {
            let from = now.iter().position(|&d| d == desktop).unwrap();
            now.remove(from);
            now.insert(to as usize, desktop);
        }
        now
    }

    #[test]
    fn nothing_moves_when_every_own_desktop_is_right_of_home() {
        assert!(reorder_moves(&["h", "a"], &[("h", "a")]).is_empty());
        assert!(reorder_moves(&["x", "h", "b", "a", "y"], &[("h", "a"), ("h", "b")]).is_empty());
        assert!(reorder_moves::<&str>(&["h", "x"], &[]).is_empty());
    }

    #[test]
    fn an_own_desktop_at_the_end_moves_right_of_home() {
        // Home was not the last desktop: Windows put the new one at the end.
        assert_eq!(reorder_moves(&["h", "x", "a"], &[("h", "a")]), [("a", 1)]);
        assert_eq!(
            reorder_moves(&["x", "h", "y", "z", "a"], &[("h", "a")]),
            [("a", 2)]
        );
    }

    #[test]
    fn two_windows_from_one_home_end_newest_first() {
        // A, then B, entered from h: one move, B's desktop next to home.
        let order = ["h", "a", "b"];
        let pairs = [("h", "a"), ("h", "b")];
        let moves = reorder_moves(&order, &pairs);
        assert_eq!(moves, [("b", 1)]);
        assert_eq!(moved(&order, &moves), ["h", "b", "a"]);
        // A third, C: still one move.
        let order = ["h", "b", "a", "c"];
        let pairs = [("h", "a"), ("h", "b"), ("h", "c")];
        assert_eq!(reorder_moves(&order, &pairs), [("c", 1)]);
        // An earlier pass placed p (not handed in again); then B and C
        // entered before the next pass: newest first, then p.
        let order = ["h", "p", "x", "b", "c"];
        let moves = reorder_moves(&order, &[("h", "b"), ("h", "c")]);
        assert_eq!(moved(&order, &moves), ["h", "c", "b", "p", "x"]);
    }

    #[test]
    fn a_desktop_placed_by_an_earlier_pass_is_left_alone() {
        // 1. A is maximized from h; its pass puts A's desktop right of h.
        let order = ["h", "x", "a"];
        let first = moved(&order, &reorder_moves(&order, &[("h", "a")]));
        assert_eq!(first, ["h", "a", "x"]);
        // 2. Later the user moves A's desktop away: to the end of the row
        //    (the same order as putting x between h and it), or left of h.
        for (by_user, placed) in [
            (["h", "x", "a"], ["h", "b", "x", "a"]),
            (["a", "h", "x"], ["a", "h", "b", "x"]),
        ] {
            // 3. B is maximized from h; Windows makes its desktop at the
            //    end, and B's pass is handed B only.
            let mut order = by_user.to_vec();
            order.push("b");
            let moves = reorder_moves(&order, &[("h", "b")]);
            assert!(moves.iter().all(|&(d, _)| d != "a"), "{order:?}: {moves:?}");
            assert_eq!(moved(&order, &moves), placed, "{order:?}: {moves:?}");
            // Handed A again, the pass would take A's desktop back.
            let again = reorder_moves(&order, &[("h", "a"), ("h", "b")]);
            assert!(again.iter().any(|&(d, _)| d == "a"), "{order:?}: {again:?}");
        }
    }

    #[test]
    fn each_home_keeps_its_own_desktops() {
        let order = ["h1", "h2", "a", "b"];
        let pairs = [("h1", "a"), ("h2", "b")];
        let moves = reorder_moves(&order, &pairs);
        assert_eq!(moves, [("a", 1)]);
        assert_eq!(moved(&order, &moves), ["h1", "a", "h2", "b"]);
    }

    #[test]
    fn an_own_desktop_left_of_home_moves_right_of_it() {
        let order = ["a", "h", "x"];
        let moves = reorder_moves(&order, &[("h", "a")]);
        assert_eq!(moves, [("a", 1)]);
        assert_eq!(moved(&order, &moves), ["h", "a", "x"]);
    }

    #[test]
    fn a_window_maximized_on_another_ones_desktop_follows_it() {
        // B was maximized while on A's own desktop: B's home is A's desktop.
        let order = ["h", "x", "a", "b"];
        let pairs = [("h", "a"), ("a", "b")];
        let moves = reorder_moves(&order, &pairs);
        assert_eq!(moved(&order, &moves), ["h", "a", "b", "x"]);
    }

    #[test]
    fn pairs_whose_desktops_are_gone_are_left_alone() {
        assert!(reorder_moves(&["h", "x", "a"], &[("gone", "a")]).is_empty());
        assert!(reorder_moves(&["h", "x"], &[("h", "gone")]).is_empty());
        // The pair that is still whole is still put in place.
        assert_eq!(
            reorder_moves(&["h", "x", "a"], &[("h", "gone"), ("h", "a")]),
            [("a", 1)]
        );
    }

    #[test]
    fn every_order_ends_in_place_and_stays_there() {
        // Every order of home, another desktop and three own desktops of
        // home (entered a, b, c): afterwards home is followed by c, b, a,
        // the other desktop keeps its side of home, and a second look
        // finds nothing to move.
        let pairs = [("h", "a"), ("h", "b"), ("h", "c")];
        let mut orders = vec![vec![]];
        for d in ["h", "x", "a", "b", "c"] {
            orders = orders
                .into_iter()
                .flat_map(|o: Vec<&str>| {
                    (0..=o.len()).map(move |i| {
                        let mut o = o.clone();
                        o.insert(i, d);
                        o
                    })
                })
                .collect();
        }
        assert_eq!(orders.len(), 120);
        for order in orders {
            let moves = reorder_moves(&order, &pairs);
            let after = moved(&order, &moves);
            let h = after.iter().position(|&d| d == "h").unwrap();
            assert_eq!(after[h + 1..h + 4], ["c", "b", "a"], "{order:?}: {moves:?}");
            let x_left =
                |o: &[&str]| o.iter().position(|&d| d == "x") < o.iter().position(|&d| d == "h");
            assert_eq!(x_left(&after), x_left(&order), "{order:?}: {moves:?}");
            assert!(moves.len() <= 3, "{order:?}: {moves:?}");
            assert!(reorder_moves(&after, &pairs).is_empty(), "{order:?}");
        }
    }

    #[test]
    fn own_name_ends_with_marker() {
        let name = own_desktop_name("Notepad");
        assert!(name.starts_with("Notepad"), "{name:?}");
        assert!(name.ends_with(MARKER), "{name:?}");
    }

    #[test]
    fn own_name_is_recognised() {
        assert!(is_own_desktop_name(&own_desktop_name("x")));
    }

    #[test]
    fn plain_names_are_not_ours() {
        for name in ["", "Notepad", "Desktop 2", "wingspan"] {
            assert!(!is_own_desktop_name(name), "{name:?}");
        }
    }

    /// Rule 7 run to the end on `desktops` (name, marked): the desktops
    /// left, and for each desktop where what was on it ended.
    fn sweep(
        desktops: &[(&'static str, bool)],
    ) -> (Vec<&'static str>, Vec<(&'static str, &'static str)>) {
        let mut now = desktops.to_vec();
        let mut lands: Vec<(&str, &str)> = desktops.iter().map(|&(d, _)| (d, d)).collect();
        while let Some((gone, to)) = next_leftover(&now) {
            assert!(now.len() > 1);
            now.retain(|&(d, _)| d != gone);
            for (_, at) in &mut lands {
                if *at == gone {
                    *at = to;
                }
            }
        }
        (now.into_iter().map(|(d, _)| d).collect(), lands)
    }

    #[test]
    fn nothing_marked_nothing_removed() {
        assert_eq!(next_leftover(&[("h", false), ("x", false)]), None);
        assert_eq!(next_leftover::<&str>(&[]), None);
        // The last desktop stays, marked or not.
        assert_eq!(next_leftover(&[("m", true)]), None);
    }

    #[test]
    fn a_leftover_falls_back_left_or_right_if_first() {
        assert_eq!(
            next_leftover(&[("h", false), ("m", true)]),
            Some(("m", "h"))
        );
        assert_eq!(
            next_leftover(&[("m", true), ("h", false)]),
            Some(("m", "h"))
        );
        assert_eq!(
            next_leftover(&[("a", false), ("m", true), ("b", false), ("n", true)]),
            Some(("m", "a"))
        );
    }

    #[test]
    fn every_marking_sweeps_to_the_plain_desktops() {
        let names = ["a", "b", "c", "d", "e"];
        for n in 1..=names.len() {
            for bits in 0u32..(1 << n) {
                let desktops: Vec<(&str, bool)> =
                    (0..n).map(|i| (names[i], bits & (1 << i) != 0)).collect();
                let plain: Vec<&str> = desktops.iter().filter(|d| !d.1).map(|d| d.0).collect();
                let (left, lands) = sweep(&desktops);
                if plain.is_empty() {
                    assert_eq!(left.len(), 1, "{desktops:?}: one desktop always stays");
                    continue;
                }
                assert_eq!(left, plain, "{desktops:?}");
                for (i, &(from, to)) in lands.iter().enumerate() {
                    // The nearest plain desktop to the left, else to the right.
                    let left_of = desktops[..=i].iter().rev().find(|d| !d.1);
                    let right_of = desktops[i..].iter().find(|d| !d.1);
                    let want = left_of.or(right_of).map(|d| d.0);
                    assert_eq!(Some(to), want, "{desktops:?}: what was on {from}");
                }
            }
        }
    }

    #[test]
    fn explorer_starting_codes() {
        assert!(shell_starting(0x8000_4001_u32 as i32), "E_NOTIMPL");
        assert!(shell_starting(0x8001_0108_u32 as i32), "RPC_E_DISCONNECTED");
        for other in [
            0,
            0x8007_0005_u32 as i32,
            0x8002_802B_u32 as i32,
            0x8000_4005_u32 as i32,
        ] {
            assert!(!shell_starting(other), "{other:#x}");
        }
    }

    #[test]
    fn a_program_above_wingspan_is_left_alone() {
        const HIGH: u32 = 0x3000;
        const SYSTEM: u32 = 0x4000;
        for (own, other, want) in [
            (Some(MEDIUM), Some(HIGH), Some(Above::Elevated)),
            (Some(MEDIUM), Some(SYSTEM), Some(Above::Elevated)),
            (Some(HIGH), Some(SYSTEM), Some(Above::Elevated)),
            (Some(MEDIUM), None, Some(Above::Denied)),
            (Some(HIGH), None, Some(Above::Denied)),
            (None, None, Some(Above::Denied)),
            // wingspan cannot read its own level: taken as Medium.
            (None, Some(HIGH), Some(Above::Elevated)),
            (None, Some(MEDIUM), None),
        ] {
            assert_eq!(above(own, other), want, "own {own:x?} other {other:x?}");
        }
    }

    #[test]
    fn a_program_at_or_below_wingspan_is_handled() {
        const LOW: u32 = 0x1000;
        const HIGH: u32 = 0x3000;
        for (own, other) in [
            (MEDIUM, MEDIUM),
            (MEDIUM, LOW),
            (MEDIUM, 0),
            // wingspan elevated: elevated windows are windows like any other.
            (HIGH, HIGH),
            (HIGH, MEDIUM),
        ] {
            assert_eq!(
                above(Some(own), Some(other)),
                None,
                "own {own:#x} other {other:#x}"
            );
        }
    }

    #[test]
    fn above_words_for_the_log() {
        assert_eq!(Above::Elevated.word(), "elevated");
        assert_eq!(Above::Denied.word(), "denied");
    }

    #[test]
    fn empty_app_still_marked() {
        let name = own_desktop_name("");
        assert!(name.ends_with(MARKER), "{name:?}");
        assert!(is_own_desktop_name(&name), "{name:?}");
    }

    #[test]
    fn app_label_prefers_the_description() {
        assert_eq!(
            app_label(Some(" Notepad "), Some(r"C:\Windows\notepad.exe")),
            "Notepad"
        );
    }

    #[test]
    fn app_label_falls_back_to_the_file_stem() {
        for (description, path, want) in [
            (None, r"C:\Windows\notepad.exe", "notepad"),
            (Some("  "), r"C:\Program Files\My App\my.app.exe", "my.app"),
            (None, r"C:\tools\runner", "runner"),
            (None, "/usr/bin/tool.exe", "tool"),
        ] {
            assert_eq!(app_label(description, Some(path)), want, "{path}");
        }
    }

    #[test]
    fn app_label_has_a_last_resort() {
        for path in [None, Some(""), Some(r"C:\dir\"), Some(r"C:\dir\.exe")] {
            assert_eq!(app_label(None, path), "Window", "{path:?}");
        }
    }

    #[test]
    fn invariants_hold_for_every_input() {
        for bits in 0u16..1024 {
            let b = |i: u16| bits & (1 << i) != 0;
            let f = Facts {
                enabled: b(0),
                excluded: b(1),
                tracked: b(2),
                gone: b(3),
                displaced: b(4),
                was_maximized: b(5),
                maximized: b(6),
                minimized: b(7),
                fullscreen: b(8),
                foreground: b(9),
            };
            match decide(f) {
                Action::Enter => assert!(
                    !f.tracked
                        && f.enabled
                        && !f.excluded
                        && f.foreground
                        && f.maximized
                        && !f.minimized
                        && !f.fullscreen
                        && !f.was_maximized
                        && !f.gone,
                    "{f:?}"
                ),
                Action::Leave | Action::Forget => assert!(f.tracked, "{f:?}"),
                Action::Nothing => {}
            }
        }
    }
}
