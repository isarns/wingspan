//! Where a new window goes when its screen shows a full-screen space; pure.

/// What is known about a window that just appeared on a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrival {
    pub enabled: bool,
    /// On the exclusion list, or a program running above wingspan.
    pub excluded: bool,
    pub fullscreen_shown: bool,
    pub owned: bool,
    pub tool: bool,
    pub dialog: bool,
    pub caption: bool,
    /// `WS_THICKFRAME | WS_MAXIMIZEBOX`.
    pub resizable: bool,
    pub same_app: bool,
}

/// Where the window goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Stay,
    ToNormal,
    OwnFullScreen,
}

/// A main window of another app leaves the full-screen space; the full-screen app's gets its own.
pub fn place(a: Arrival) -> Placement {
    let main = !a.owned && !a.tool && !a.dialog && (a.caption || a.resizable);
    if !(a.enabled && !a.excluded && a.fullscreen_shown && main) {
        Placement::Stay
    } else if a.same_app {
        Placement::OwnFullScreen
    } else {
        Placement::ToNormal
    }
}

/// A dialog by its class (`#32770`) or its modal frame.
pub fn is_dialog(class: &str, modal_frame: bool) -> bool {
    class == "#32770" || modal_frame
}

/// Both known and the same exe path, ignoring case.
pub fn same_app(a: Option<&str>, b: Option<&str>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Arrival = Arrival {
        enabled: true,
        excluded: false,
        fullscreen_shown: true,
        owned: false,
        tool: false,
        dialog: false,
        caption: true,
        resizable: true,
        same_app: false,
    };

    #[test]
    fn another_apps_main_window_goes_to_normal() {
        assert_eq!(place(MAIN), Placement::ToNormal);
        assert_eq!(
            place(Arrival {
                caption: false,
                ..MAIN
            }),
            Placement::ToNormal
        ); // draws its own title bar
        assert_eq!(
            place(Arrival {
                resizable: false,
                ..MAIN
            }),
            Placement::ToNormal
        ); // fixed size, captioned
    }

    #[test]
    fn the_full_screen_apps_new_main_window_gets_its_own_space() {
        assert_eq!(
            place(Arrival {
                same_app: true,
                ..MAIN
            }),
            Placement::OwnFullScreen
        );
    }

    #[test]
    fn these_stay() {
        for a in [
            Arrival {
                fullscreen_shown: false,
                ..MAIN
            },
            Arrival {
                enabled: false,
                ..MAIN
            },
            Arrival {
                excluded: true,
                ..MAIN
            },
            Arrival {
                excluded: true,
                same_app: true,
                ..MAIN
            },
            Arrival {
                owned: true,
                ..MAIN
            },
            Arrival {
                owned: true,
                same_app: true,
                ..MAIN
            },
            Arrival { tool: true, ..MAIN },
            Arrival {
                dialog: true,
                ..MAIN
            },
            Arrival {
                dialog: true,
                same_app: true,
                ..MAIN
            },
            Arrival {
                caption: false,
                resizable: false,
                ..MAIN
            }, // a popup
        ] {
            assert_eq!(place(a), Placement::Stay, "{a:?}");
        }
    }

    #[test]
    fn dialogs_by_class_or_frame() {
        assert!(is_dialog("#32770", false));
        assert!(is_dialog("AnyClass", true));
        assert!(!is_dialog("Notepad", false));
    }

    #[test]
    fn same_app_is_the_same_exe() {
        assert!(same_app(
            Some(r"C:\Windows\notepad.exe"),
            Some(r"c:\windows\NOTEPAD.EXE")
        ));
        assert!(!same_app(Some(r"C:\a\app.exe"), Some(r"C:\b\app.exe")));
        // Two Store apps resolve to their own exes, never to ApplicationFrameHost.exe.
        assert!(!same_app(
            Some(r"C:\Program Files\WindowsApps\Calc\CalculatorApp.exe"),
            Some(r"C:\Windows\ImmersiveControlPanel\SystemSettings.exe")
        ));
        assert!(!same_app(None, None));
        assert!(!same_app(Some(r"C:\Windows\notepad.exe"), None));
    }
}
