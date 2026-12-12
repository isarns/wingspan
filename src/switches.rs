//! The slide's key plan (PRD section 5), the late reorder's delay and [`OnScreen`]; pure, no Windows imports.

use std::time::{Duration, Instant};

/// Moving a desktop right after creating it is the suspect for an Explorer crash, so a timer does it later.
pub const REORDER_DELAY: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

/// Only if right next to it: Windows' slide shortcut moves one desktop at a time.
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
    /// A code Windows assigns to nothing: pressed inside an Alt press, it stops a lone Alt opening the menu.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Down,
    Up,
}

/// `Win+Ctrl+arrow`: held Win or Ctrl used as is, held Shift or Alt let go and re-pressed; no lone Win/Alt.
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

/// Puts keys back after Windows took only `sent` of `plan`'s events, never making a lone Win or Alt press.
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

/// On the owner's PC the jumps back to the first desktop came 0.1 to 3 s after an enter.
pub const WATCH_AFTER_ENTER: Duration = Duration::from_secs(5);

/// Bounds the cost: a switch cloaks every window of both desktops, so a jump away and back takes a few dozen.
pub const LOOKS_PER_WATCH: u32 = 100;

/// The desktop on screen as wingspan knows it; it never reads on its own, the caller hands it reads.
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

    pub fn watch(&mut self, now: Instant) {
        self.since = Some(now);
        self.looks = 0;
    }

    /// Within the watch and its reads (this one counts); returns how long after the enter it is.
    pub fn look(&mut self, now: Instant) -> Option<Duration> {
        let after = now.saturating_duration_since(self.since?);
        if after >= WATCH_AFTER_ENTER || self.looks >= LOOKS_PER_WATCH {
            return None;
        }
        self.looks += 1;
        Some(after)
    }

    /// `(from, to)` for a change wingspan did not make; known from then on, so each change is told once.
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
        // Any held modifiers: pressed keys end up, held ones down, one arrow press with Win and Ctrl down.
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

    /// Fails on a lone Win or Alt; returns the keys left down, sorted, and if each re-pressed Alt was followed.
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
        // Any held modifiers and cut-off: plan part plus undo leave the held keys down, no lone Win or Alt.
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
