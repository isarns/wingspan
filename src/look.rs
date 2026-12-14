//! What the tray icon says and shows for wingspan's state; no Windows calls, so tested anywhere.

/// What the tooltip says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Running,
    /// `Enabled` is unticked.
    Paused,
    /// The desktop API is unreachable: wingspan is idle (PRD section 4).
    Unavailable,
}

impl TrayState {
    pub fn tooltip(self) -> &'static str {
        match self {
            TrayState::Running => "wingspan",
            TrayState::Paused => "wingspan (paused)",
            TrayState::Unavailable => "wingspan: virtual desktops unavailable, see log",
        }
    }
}

/// The icon's picture, one of the exe's icon resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// The logo.
    Working,
    Paused,
    Problem,
    Update,
}

impl Picture {
    /// Its icon resource id (`assets/wingspan.rc`).
    pub fn resource(self) -> u16 {
        match self {
            Picture::Working => 1,
            Picture::Paused => 2,
            Picture::Problem => 3,
            Picture::Update => 4,
        }
    }

    /// For the log: `tray: icon <word>`.
    pub fn word(self) -> &'static str {
        match self {
            Picture::Working => "working",
            Picture::Paused => "paused",
            Picture::Problem => "problem",
            Picture::Update => "update",
        }
    }
}

/// A problem shows first, then a pause, then an update on offer.
pub fn picture(state: TrayState, update_offered: bool) -> Picture {
    match state {
        TrayState::Unavailable => Picture::Problem,
        TrayState::Paused => Picture::Paused,
        TrayState::Running if update_offered => Picture::Update,
        TrayState::Running => Picture::Working,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_follows_priority() {
        use TrayState::*;
        assert_eq!(picture(Unavailable, true), Picture::Problem);
        assert_eq!(picture(Unavailable, false), Picture::Problem);
        assert_eq!(picture(Paused, true), Picture::Paused);
        assert_eq!(picture(Paused, false), Picture::Paused);
        assert_eq!(picture(Running, true), Picture::Update);
        assert_eq!(picture(Running, false), Picture::Working);
        assert_eq!(
            [
                Picture::Working,
                Picture::Paused,
                Picture::Problem,
                Picture::Update
            ]
            .map(Picture::resource),
            [1, 2, 3, 4]
        );
    }
}
