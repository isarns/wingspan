//! The run-time switches M1 compares (PRD section 11), read once at start
//! from environment variables until they become settings, and the plan
//! for the keys of Windows' own desktop slide. Pure, no Windows imports.

/// How wingspan goes from one desktop to another (`WINGSPAN_SWITCH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// At once, through the desktop API (`instant`, the default).
    Instant,
    /// Windows' own slide, by pressing `Win+Ctrl+→` or `Win+Ctrl+←` for
    /// the user, when the target is next to the current desktop (`slide`).
    Slide,
}

/// How a window's own desktop is taken away by rules 2 and 3
/// (`WINGSPAN_LEAVE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// Move the window home, go home, then remove the own desktop (`steps`).
    Steps,
    /// Only remove the own desktop with home as the fallback, and let
    /// Windows move the window and go home (`remove`).
    Remove,
}

/// Both switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    pub switch: Switch,
    pub leave: Leave,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            switch: Switch::Instant,
            leave: Leave::Steps,
        }
    }
}

impl Switches {
    /// Reads `WINGSPAN_SWITCH` and `WINGSPAN_LEAVE` through `var` (the
    /// environment, in the program). A variable that is not set keeps the
    /// default; one with an unknown value keeps it too, and the second
    /// value returned says so, one message per variable, for the log.
    pub fn read(var: impl Fn(&str) -> Option<String>) -> (Switches, Vec<String>) {
        let mut switches = Switches::default();
        let mut ignored = Vec::new();
        if let Some(value) = var("WINGSPAN_SWITCH") {
            match value.trim().to_ascii_lowercase().as_str() {
                "instant" => switches.switch = Switch::Instant,
                "slide" => switches.switch = Switch::Slide,
                _ => ignored.push(format!(
                    "ignored WINGSPAN_SWITCH={value:?}: want instant or slide"
                )),
            }
        }
        if let Some(value) = var("WINGSPAN_LEAVE") {
            match value.trim().to_ascii_lowercase().as_str() {
                "steps" => switches.leave = Leave::Steps,
                "remove" => switches.leave = Leave::Remove,
                _ => ignored.push(format!(
                    "ignored WINGSPAN_LEAVE={value:?}: want steps or remove"
                )),
            }
        }
        (switches, ignored)
    }

    /// For the log: `switch=instant leave=steps`.
    pub fn describe(&self) -> String {
        let switch = match self.switch {
            Switch::Instant => "instant",
            Switch::Slide => "slide",
        };
        let leave = match self.leave {
            Leave::Steps => "steps",
            Leave::Remove => "remove",
        };
        format!("switch={switch} leave={leave}")
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;
    use Press::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn switches_default_to_instant_steps() {
        let (switches, ignored) = Switches::read(env(&[]));
        assert_eq!(switches, Switches::default());
        assert_eq!(switches.switch, Switch::Instant);
        assert_eq!(switches.leave, Leave::Steps);
        assert!(ignored.is_empty());
        assert_eq!(switches.describe(), "switch=instant leave=steps");
    }

    #[test]
    fn switches_are_read_from_their_variables() {
        let (switches, ignored) = Switches::read(env(&[
            ("WINGSPAN_SWITCH", "slide"),
            ("WINGSPAN_LEAVE", "remove"),
        ]));
        assert_eq!(switches.switch, Switch::Slide);
        assert_eq!(switches.leave, Leave::Remove);
        assert!(ignored.is_empty());
        assert_eq!(switches.describe(), "switch=slide leave=remove");

        let (switches, _) = Switches::read(env(&[("WINGSPAN_SWITCH", " Slide ")]));
        assert_eq!(
            switches.switch,
            Switch::Slide,
            "case and spaces do not matter"
        );
    }

    #[test]
    fn unknown_switch_values_keep_the_default_and_say_so() {
        let (switches, ignored) =
            Switches::read(env(&[("WINGSPAN_SWITCH", "fade"), ("WINGSPAN_LEAVE", "")]));
        assert_eq!(switches, Switches::default());
        assert_eq!(
            ignored,
            [
                "ignored WINGSPAN_SWITCH=\"fade\": want instant or slide",
                "ignored WINGSPAN_LEAVE=\"\": want steps or remove",
            ]
        );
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
}
