//! The core decision: what to do with one top-level window, given what is
//! known about it right now. Pure, no Windows imports (PRD section 8).

/// Everything [`decide`] needs to know about one top-level window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// wingspan is enabled (not paused from the tray).
    pub enabled: bool,
    /// The window's program is on the exclusion list.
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
    /// fullscreen. Un-minimizing an untracked maximized window, or an
    /// untracked maximized window leaving fullscreen, must not look like a
    /// maximize done by hand. On first sight of a window the caller sets
    /// this to `maximized`, so a window that opens already maximized never
    /// counts as maximized by hand.
    pub was_maximized: bool,
    /// The window is maximized now.
    pub maximized: bool,
    /// The window is minimized now.
    pub minimized: bool,
    /// The window covers its whole monitor.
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
///    the notes "By hand only", "Foreground only" and "Paused"); otherwise
///    [`Action::Nothing`].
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
        let by_hand = enabled
            && !excluded
            && !gone
            && foreground
            && maximized
            && !minimized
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

#[cfg(test)]
mod tests {
    use super::*;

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
