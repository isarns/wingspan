//! How wingspan switches desktops with Windows' own slide (PRD section 5,
//! "Windows slide, how": `animation = slide`): which way the target lies
//! and the plan for the keys pressed for the user. Also the late reorder's
//! delay, and when to look for changes of the current desktop wingspan
//! did not make ([`OnScreen`]). Pure, no Windows imports.

use std::time::{Duration, Instant};

/// How long after the last enter the late reorder moves the new own
/// desktops right of home. Windows always creates a desktop at the end of
/// the row; moving it right after creating it is the leading suspect for
/// an Explorer crash seen in M1 (inside its virtual-desktop code, about
/// once in 85 two-window runs, never in 100 runs without the move), so it
/// is moved a moment later, from a timer.
pub const REORDER_DELAY: Duration = Duration::from_millis(1000);

/// Which way a desktop lies from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

/// Which way `target` lies from `current` in `order` (the desktops, left
/// to right), if it is right next to it: Windows' slide shortcut only
/// moves one desktop at a time.
pub fn neighbour<T: PartialEq>(order: &[T], current: &T, target: &T) -> Option<Direction> {
    let from = order.iter().position(|d| d == current)?;
    let to = order.iter().position(|d| d == target)?;
    if to == from + 1 {
        Some(Direction::Right)
    } else if to + 1 == from {
        Some(Direction::Left)
    } else {
        None
    }
}

/// A key the slide presses or finds held down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    LeftWin,
    RightWin,
    LeftCtrl,
    RightCtrl,
    LeftShift,
    RightShift,
    LeftAlt,
    RightAlt,
    LeftArrow,
    RightArrow,
    /// A key code no keyboard has and Windows assigns to nothing: pressed
    /// between an Alt going down and up, it keeps Windows from taking that
    /// as a lone Alt press (which opens the window's menu).
    Unassigned,
}

impl Key {
    /// The modifier keys whose state the slide looks at.
    pub const MODIFIERS: [Key; 8] = [
        Key::LeftWin,
        Key::RightWin,
        Key::LeftCtrl,
        Key::RightCtrl,
        Key::LeftShift,
        Key::RightShift,
        Key::LeftAlt,
        Key::RightAlt,
    ];
}

/// A key going down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Down,
    Up,
}

/// The key events for Windows' slide one desktop in `direction`, given the
/// modifier keys the user is holding down (`held`).
///
/// The shortcut is `Win+Ctrl+arrow`. A Win or Ctrl the user already holds
/// is used as it is (pressing or letting go of it would fight their hand;
/// in particular a Win still held after `Win+↑` stays down, and letting go
/// of it later opens no Start menu, because keys were pressed meanwhile).
/// A held Shift or Alt would turn it into another shortcut, so it is let
/// go first and pressed again afterwards, as the user still holds it.
/// Around a held Alt the unassigned key is pressed, before it is let go
/// and after it is pressed again, so neither our release nor the user's
/// own later release counts as a lone Alt press.
pub fn slide_keys(direction: Direction, held: &[Key]) -> Vec<(Key, Press)> {
    let arrow = match direction {
        Direction::Left => Key::LeftArrow,
        Direction::Right => Key::RightArrow,
    };
    let held_any = |keys: [Key; 2]| keys.iter().any(|k| held.contains(k));
    let win_held = held_any([Key::LeftWin, Key::RightWin]);
    let ctrl_held = held_any([Key::LeftCtrl, Key::RightCtrl]);
    let in_the_way: Vec<Key> = [Key::LeftShift, Key::RightShift, Key::LeftAlt, Key::RightAlt]
        .into_iter()
        .filter(|k| held.contains(k))
        .collect();
    let alt_in_the_way = held_any([Key::LeftAlt, Key::RightAlt]);
    let tap = [(Key::Unassigned, Press::Down), (Key::Unassigned, Press::Up)];

    let mut keys = Vec::new();
    if alt_in_the_way {
        keys.extend(tap);
    }
    keys.extend(in_the_way.iter().map(|&k| (k, Press::Up)));
    if !win_held {
        keys.push((Key::LeftWin, Press::Down));
    }
    if !ctrl_held {
        keys.push((Key::LeftCtrl, Press::Down));
    }
    keys.extend([(arrow, Press::Down), (arrow, Press::Up)]);
    if !ctrl_held {
        keys.push((Key::LeftCtrl, Press::Up));
    }
    if !win_held {
        keys.push((Key::LeftWin, Press::Up));
    }
    keys.extend(in_the_way.iter().map(|&k| (k, Press::Down)));
    if alt_in_the_way {
        keys.extend(tap);
    }
    keys
}

/// The key events that put every key back as it was before `plan` (from
/// [`slide_keys`] for the modifiers in `held`), when Windows took only its
/// first `sent` events: each key the plan pressed and did not let go of is
/// let go, latest first, and each held key it let go of is pressed again.
/// Empty when the plan was sent whole, or not at all.
///
/// Like the plan, it never makes a lone Win or Alt press: before a Win the
/// plan pressed is let go, the unassigned key is tapped (else the release
/// could open the Start menu); after the plan let go of a held Alt, it is
/// tapped at the end, once the Alt is down again (else the user's own
/// release of it would open the window's menu).
pub fn undo_keys(plan: &[(Key, Press)], sent: usize, held: &[Key]) -> Vec<(Key, Press)> {
    if sent == 0 || sent >= plan.len() {
        return Vec::new();
    }
    let sent = &plan[..sent];
    // What is down now: what was held, changed by the events Windows took.
    let mut down: Vec<Key> = held.to_vec();
    for &(key, press) in sent {
        match press {
            Press::Down if !down.contains(&key) => down.push(key),
            Press::Down => {}
            Press::Up => down.retain(|&k| k != key),
        }
    }
    let is_win = |k: &Key| matches!(k, Key::LeftWin | Key::RightWin);
    let is_alt = |k: &Key| matches!(k, Key::LeftAlt | Key::RightAlt);
    let mut let_go: Vec<Key> = down
        .iter()
        .rev()
        .copied()
        .filter(|k| !held.contains(k))
        .collect();
    let press_again: Vec<Key> = held.iter().copied().filter(|k| !down.contains(k)).collect();
    let tap = [(Key::Unassigned, Press::Down), (Key::Unassigned, Press::Up)];

    let mut keys = Vec::new();
    if let_go.iter().any(is_win) {
        keys.extend(tap);
        // The tap lets go of it, if it was down.
        let_go.retain(|&k| k != Key::Unassigned);
    }
    keys.extend(let_go.iter().map(|&k| (k, Press::Up)));
    keys.extend(press_again.iter().map(|&k| (k, Press::Down)));
    if sent.iter().any(|&(k, p)| is_alt(&k) && p == Press::Up) {
        keys.extend(tap);
    }
    keys
}

/// How long after an enter wingspan watches for changes of the current
/// desktop it did not make (see [`OnScreen`]). On the owner's PC the jumps
/// back to the first desktop came 0.1 to 3 s after an enter.
pub const WATCH_AFTER_ENTER: Duration = Duration::from_secs(5);

/// How many times at most wingspan reads the current desktop during one
/// watch after an enter (see [`OnScreen`]): the cost stays bounded even if
/// the moments it looks at come thick and fast. A desktop switch cloaks or
/// uncloaks every window of both desktops, each a moment to look at, so a
/// jump away and back on a busy desktop takes a few dozen; each read is
/// one short call into Explorer.
pub const LOOKS_PER_WATCH: u32 = 100;

/// What wingspan knows of the desktop on screen, to log the changes it
/// did not make (by Windows, or by the user): the desktop it last put on
/// screen itself or last read there, and the watch after the last enter.
/// It never reads on its own: the caller asks at moments it handles anyway
/// ([`OnScreen::look`]), then hands it what it read ([`OnScreen::read`]).
#[derive(Debug, Clone, Copy)]
pub struct OnScreen<T> {
    known: Option<T>,
    /// When the watch after the last enter began.
    since: Option<Instant>,
    /// Reads during that watch.
    looks: u32,
}

impl<T> Default for OnScreen<T> {
    fn default() -> Self {
        OnScreen {
            known: None,
            since: None,
            looks: 0,
        }
    }
}

impl<T: Copy + PartialEq> OnScreen<T> {
    /// wingspan put `desktop` on screen itself (its own switch).
    pub fn put(&mut self, desktop: T) {
        self.known = Some(desktop);
    }

    /// An enter is over, `now`: the watch begins again, for
    /// [`WATCH_AFTER_ENTER`] and [`LOOKS_PER_WATCH`] reads.
    pub fn watch(&mut self, now: Instant) {
        self.since = Some(now);
        self.looks = 0;
    }

    /// Whether to read the current desktop `now`: within the watch after
    /// the last enter and its reads (this one is counted). Returns how long
    /// after the enter it is.
    pub fn look(&mut self, now: Instant) -> Option<Duration> {
        let after = now.saturating_duration_since(self.since?);
        if after >= WATCH_AFTER_ENTER || self.looks >= LOOKS_PER_WATCH {
            return None;
        }
        self.looks += 1;
        Some(after)
    }

    /// The desktop read on screen: `(from, to)` if it is not the one
    /// wingspan knew, a change it did not make. It is known from here on,
    /// so the same change is told once, and a change back is told again.
    pub fn read(&mut self, current: T) -> Option<(T, T)> {
        let before = self.known.replace(current)?;
        (before != current).then_some((before, current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;
    use Press::*;

    #[test]
    fn the_late_reorder_waits_a_second() {
        assert_eq!(REORDER_DELAY, Duration::from_millis(1000));
    }

    #[test]
    fn nothing_is_read_outside_the_watch_after_an_enter() {
        let start = Instant::now();
        let mut seen = OnScreen::<&str>::default();
        assert_eq!(seen.look(start), None, "no enter yet");
        seen.watch(start);
        let soon = start + Duration::from_millis(100);
        assert_eq!(seen.look(soon), Some(Duration::from_millis(100)));
        let last = start + WATCH_AFTER_ENTER - Duration::from_millis(1);
        assert!(seen.look(last).is_some());
        assert_eq!(seen.look(start + WATCH_AFTER_ENTER), None, "watch over");
        // The next enter watches again.
        let later = start + Duration::from_secs(60);
        seen.watch(later);
        assert!(seen.look(later + Duration::from_secs(1)).is_some());
    }

    #[test]
    fn a_watch_reads_at_most_so_often() {
        let start = Instant::now();
        let mut seen = OnScreen::<&str>::default();
        seen.watch(start);
        for _ in 0..LOOKS_PER_WATCH {
            assert!(seen.look(start).is_some());
        }
        assert_eq!(seen.look(start), None);
        // A new enter gives a new allowance.
        seen.watch(start);
        assert!(seen.look(start).is_some());
    }

    #[test]
    fn wingspans_own_switch_is_not_told_another_is_once() {
        let mut seen = OnScreen::default();
        // Nothing known yet: the first read only learns.
        assert_eq!(seen.read("home"), None);
        seen.put("own");
        assert_eq!(seen.read("own"), None, "wingspan's own switch");
        // Windows (or the user) goes home: told once.
        assert_eq!(seen.read("home"), Some(("own", "home")));
        assert_eq!(seen.read("home"), None);
        // And back: told again.
        assert_eq!(seen.read("own"), Some(("home", "own")));
        // wingspan's own leave home is not told.
        seen.put("home");
        assert_eq!(seen.read("home"), None);
    }

    #[test]
    fn only_a_next_desktop_is_a_neighbour() {
        let order = ['a', 'b', 'c', 'd'];
        assert_eq!(neighbour(&order, &'b', &'c'), Some(Direction::Right));
        assert_eq!(neighbour(&order, &'b', &'a'), Some(Direction::Left));
        assert_eq!(neighbour(&order, &'a', &'c'), None, "two away");
        assert_eq!(neighbour(&order, &'d', &'a'), None, "no wrapping");
        assert_eq!(neighbour(&order, &'b', &'b'), None, "already there");
        assert_eq!(neighbour(&order, &'x', &'a'), None, "current unknown");
        assert_eq!(neighbour(&order, &'a', &'x'), None, "target unknown");
    }

    #[test]
    fn slide_with_nothing_held_presses_the_whole_shortcut() {
        assert_eq!(
            slide_keys(Direction::Right, &[]),
            [
                (LeftWin, Down),
                (LeftCtrl, Down),
                (RightArrow, Down),
                (RightArrow, Up),
                (LeftCtrl, Up),
                (LeftWin, Up),
            ]
        );
        assert_eq!(slide_keys(Direction::Left, &[])[2], (LeftArrow, Down));
    }

    #[test]
    fn a_held_win_or_ctrl_is_used_not_pressed() {
        // Win still down after Win+Up: no Win event at all.
        assert_eq!(
            slide_keys(Direction::Right, &[LeftWin]),
            [
                (LeftCtrl, Down),
                (RightArrow, Down),
                (RightArrow, Up),
                (LeftCtrl, Up),
            ]
        );
        assert_eq!(
            slide_keys(Direction::Left, &[RightCtrl, RightWin]),
            [(LeftArrow, Down), (LeftArrow, Up)]
        );
    }

    #[test]
    fn a_held_shift_is_let_go_and_pressed_again() {
        assert_eq!(
            slide_keys(Direction::Right, &[RightShift]),
            [
                (RightShift, Up),
                (LeftWin, Down),
                (LeftCtrl, Down),
                (RightArrow, Down),
                (RightArrow, Up),
                (LeftCtrl, Up),
                (LeftWin, Up),
                (RightShift, Down),
            ]
        );
    }

    #[test]
    fn a_held_alt_is_never_a_lone_alt_press() {
        let keys = slide_keys(Direction::Right, &[LeftAlt, LeftWin]);
        assert_eq!(
            keys,
            [
                (Unassigned, Down),
                (Unassigned, Up),
                (LeftAlt, Up),
                (LeftCtrl, Down),
                (RightArrow, Down),
                (RightArrow, Up),
                (LeftCtrl, Up),
                (LeftAlt, Down),
                (Unassigned, Down),
                (Unassigned, Up),
            ]
        );
    }

    #[test]
    fn every_key_pressed_is_let_go_and_held_keys_end_down() {
        // For any combination of held modifiers: each key the plan presses
        // and did not find held ends up again, each held key ends down, and
        // the shortcut's arrow is pressed exactly once with Win and Ctrl down.
        for bits in 0u16..256 {
            let held: Vec<Key> = Key::MODIFIERS
                .iter()
                .enumerate()
                .filter(|(i, _)| bits & (1 << i) != 0)
                .map(|(_, &k)| k)
                .collect();
            let keys = slide_keys(Direction::Right, &held);
            let mut down: Vec<Key> = held.clone();
            let mut arrow_presses = 0;
            for &(key, press) in &keys {
                match press {
                    Down => {
                        if key == RightArrow {
                            arrow_presses += 1;
                            let win = down.contains(&LeftWin) || down.contains(&RightWin);
                            let ctrl = down.contains(&LeftCtrl) || down.contains(&RightCtrl);
                            let extra = [LeftShift, RightShift, LeftAlt, RightAlt]
                                .iter()
                                .any(|k| down.contains(k));
                            assert!(win && ctrl && !extra, "{held:?}: {keys:?}");
                        }
                        down.push(key);
                    }
                    Up => down.retain(|&k| k != key),
                }
            }
            assert_eq!(arrow_presses, 1, "{held:?}");
            let mut end = down.clone();
            end.sort_by_key(|k| format!("{k:?}"));
            let mut want = held.clone();
            want.sort_by_key(|k| format!("{k:?}"));
            assert_eq!(end, want, "{held:?}: {keys:?}");
        }
    }

    /// Every combination of the eight modifiers being held.
    fn all_held() -> impl Iterator<Item = Vec<Key>> {
        (0u16..256).map(|bits| {
            Key::MODIFIERS
                .iter()
                .enumerate()
                .filter(|(i, _)| bits & (1 << i) != 0)
                .map(|(_, &k)| k)
                .collect()
        })
    }

    /// Replays `events` on top of the keys in `held`. Fails on a Win or Alt
    /// let go with no other key event since it went down (a lone press,
    /// which opens the Start menu or the window's menu); for a held key,
    /// "since it went down" counts from the start, as nothing is known
    /// about what came before. Returns the keys down at the end, sorted,
    /// and whether each Alt that went down again had another key event
    /// after it (so the user's own release of it is no lone press either).
    fn replay(held: &[Key], events: &[(Key, Press)]) -> (Vec<Key>, bool) {
        let lone_matters = |k: Key| matches!(k, LeftWin | RightWin | LeftAlt | RightAlt);
        // Each key that is down, and how many other key events came since.
        let mut down: Vec<(Key, usize)> = held.iter().map(|&k| (k, 0)).collect();
        let mut alt_pressed_again = Vec::new();
        for &(key, press) in events {
            if press == Up
                && lone_matters(key)
                && let Some(&(_, others)) = down.iter().find(|(k, _)| *k == key)
            {
                assert!(
                    others > 0,
                    "lone {key:?} press in {events:?} (held {held:?})"
                );
            }
            for (k, others) in &mut down {
                if *k != key {
                    *others += 1;
                }
            }
            match press {
                Down => {
                    if !down.iter().any(|(k, _)| *k == key) {
                        down.push((key, 0));
                    }
                    if matches!(key, LeftAlt | RightAlt) {
                        alt_pressed_again.push(key);
                    }
                }
                Up => down.retain(|(k, _)| *k != key),
            }
        }
        let alt_followed = alt_pressed_again
            .iter()
            .all(|alt| down.iter().any(|(k, others)| k == alt && *others > 0));
        let mut keys: Vec<Key> = down.into_iter().map(|(k, _)| k).collect();
        keys.sort_by_key(|k| format!("{k:?}"));
        (keys, alt_followed)
    }

    #[test]
    fn a_slide_cut_short_is_put_back() {
        // Windows took only Win down: Win is let go again, after a tap.
        let plan = slide_keys(Direction::Right, &[]);
        assert_eq!(
            undo_keys(&plan, 1, &[]),
            [(Unassigned, Down), (Unassigned, Up), (LeftWin, Up)]
        );
        // It took Win, Ctrl and the arrow down: all three let go, latest first.
        assert_eq!(
            undo_keys(&plan, 3, &[]),
            [
                (Unassigned, Down),
                (Unassigned, Up),
                (RightArrow, Up),
                (LeftCtrl, Up),
                (LeftWin, Up),
            ]
        );
        // A held Shift that was let go is pressed again.
        let plan = slide_keys(Direction::Right, &[LeftShift]);
        assert_eq!(undo_keys(&plan, 1, &[LeftShift]), [(LeftShift, Down)]);
        // Nothing sent, or all of it: nothing to put back.
        assert!(undo_keys(&plan, 0, &[LeftShift]).is_empty());
        assert!(undo_keys(&plan, plan.len(), &[LeftShift]).is_empty());
    }

    #[test]
    fn every_cut_short_slide_ends_as_it_began() {
        // For any held modifiers and any point where Windows stops taking
        // the plan: the plan's part plus the undo leave exactly the held
        // keys down, with no lone Win or Alt press, and any Alt that went
        // down again is followed by another key.
        for held in all_held() {
            for direction in [Direction::Left, Direction::Right] {
                let plan = slide_keys(direction, &held);
                // The plan itself passes the same checks.
                let (end, alt_followed) = replay(&held, &plan);
                let mut want = held.clone();
                want.sort_by_key(|k| format!("{k:?}"));
                assert_eq!(end, want, "{held:?}: {plan:?}");
                assert!(alt_followed, "{held:?}: {plan:?}");
                for sent in 1..plan.len() {
                    let mut events = plan[..sent].to_vec();
                    events.extend(undo_keys(&plan, sent, &held));
                    let (end, alt_followed) = replay(&held, &events);
                    assert_eq!(end, want, "{held:?}, {sent} sent: {events:?}");
                    assert!(alt_followed, "{held:?}, {sent} sent: {events:?}");
                }
            }
        }
    }
}
