//! Where a new window goes when its screen shows a full-screen space; the decision is pure.

use crate::layout::{Kind, Space, SpaceId};

/// What is known about a window that just appeared on a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrival {
    pub enabled: bool,
    /// On the exclusion list, or a program running above wingspan.
    pub excluded: bool,
    pub fullscreen_shown: bool,
    /// By a real owner: a hidden or empty one counts as none.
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

/// A main window of another app leaves the full-screen space; the full-screen app's gets its own, a fixed-size one stays.
pub fn place(a: Arrival) -> Placement {
    let main = !a.owned && !a.tool && !a.dialog && (a.caption || a.resizable);
    let fixed = a.same_app && !a.resizable;
    if !(a.enabled && !a.excluded && a.fullscreen_shown && main) || fixed {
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

/// The nearest normal space left of the one shown, else the first normal one.
pub fn normal_space(spaces: &[Space], shown: SpaceId) -> Option<SpaceId> {
    let at = spaces.iter().position(|x| x.id == shown).unwrap_or(0);
    let left = spaces.get(..at).unwrap_or_default().iter().rev();
    left.chain(spaces)
        .find(|x| x.kind == Kind::Normal)
        .map(|x| x.id)
}

/// Where `move_space` puts `new` so it lands right after `origin`; `None` if it is there already or either is gone.
pub fn beside(order: &[SpaceId], origin: SpaceId, new: SpaceId) -> Option<usize> {
    let at = order.iter().position(|&x| x == origin)?;
    let from = order.iter().position(|&x| x == new)?;
    if from == at || from == at + 1 {
        return None;
    }
    // `move_space` counts after `new` is taken out: an origin past it moves one left.
    Some(if from < at { at } else { at + 1 })
}

#[cfg(windows)]
pub(crate) use self::glue::entering;
#[cfg(windows)]
pub use self::glue::{WM_ARRIVAL, handle, set_window, wire};

/// The `spaces` hook, and the message that enters once the window is on its space.
#[cfg(windows)]
mod glue {
    use std::cell::{Cell, RefCell};

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetWindowLongPtrW, PostMessageW, WM_APP,
        WS_CAPTION, WS_EX_DLGMODALFRAME, WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_THICKFRAME,
    };

    use super::{Arrival, Placement, beside, is_dialog, normal_space, place, same_app};
    use crate::layout::{self, Hwnd, Kind, ScreenId, SpaceId, SpacesError};
    use crate::spaces::{self, How};
    use crate::{anim, desktops, log, watch};

    /// `wParam` [`ENTER`], `lParam` the window; M9 owns `WM_APP + 30..39`.
    pub const WM_ARRIVAL: u32 = WM_APP + 30;
    /// It goes full screen on its own space, right after the one shown.
    const ENTER: usize = 2;

    thread_local! {
        /// wingspan's window, which gets [`WM_ARRIVAL`].
        static WINDOW: Cell<isize> = const { Cell::new(0) };
        /// Sent to their own full screen, till the posted [`ENTER`] is handled; with the full-screen space they arrived on.
        static ENTERING: RefCell<Vec<(Hwnd, Option<SpaceId>)>> = const { RefCell::new(Vec::new()) };
    }

    /// Its own full screen is on its way: M7's open-big fill yields to it (M9-R10).
    pub(crate) fn entering(hwnd: HWND) -> bool {
        ENTERING.with_borrow(|e| e.iter().any(|&(h, _)| h == hwnd.0 as Hwnd))
    }

    /// Registers the hook; `main.rs` calls it before anything can raise one.
    pub fn wire() {
        spaces::on_new_window(on_new_window);
    }

    /// Before `watch` starts: until then nothing arrives.
    pub fn set_window(window: HWND) {
        WINDOW.set(window.0 as isize);
    }

    fn id(h: Hwnd) -> String {
        format!("hwnd={:#x}", h as usize)
    }

    /// First sight on a screen that shows a full-screen space: it stays, or goes to the normal space (shown first if in front, or entered).
    fn on_new_window(h: Hwnd, screen: &ScreenId) -> layout::Arrival {
        let Some(full) = spaces::fullscreen_shown(screen) else {
            return layout::Arrival::Join;
        };
        let hwnd = HWND(h as *mut _);
        let (enabled, excluded) = watch::enabled_and_excluded(hwnd);
        // SAFETY: plain queries; a stale handle reads as zero.
        let (style, ex) = unsafe {
            (
                GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
                GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
            )
        };
        let has = |bits: u32| style & bits == bits;
        let app = desktops::exe_path(hwnd);
        let placement = place(Arrival {
            enabled,
            excluded,
            fullscreen_shown: true,
            owned: spaces::real_owners(hwnd).next().is_some(),
            tool: ex & WS_EX_TOOLWINDOW.0 != 0,
            dialog: is_dialog(&anim::class_of(hwnd), ex & WS_EX_DLGMODALFRAME.0 != 0),
            caption: has(WS_CAPTION.0),
            resizable: has(WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0),
            same_app: same_app(
                app.as_deref(),
                desktops::exe_path(HWND(full as *mut _)).as_deref(),
            ),
        });
        // SAFETY: plain query.
        let front = unsafe { GetForegroundWindow() } == hwnd;
        let (to, enter) = match placement {
            Placement::Stay => return layout::Arrival::Join,
            Placement::ToNormal => ("normal", false),
            Placement::OwnFullScreen => ("fullscreen", true),
        };
        let normal = spaces::shown(screen).and_then(|x| normal_space(&spaces::list(screen), x));
        let Some(normal) = normal else {
            log!(
                "arrival failed {} screen={}: no normal space; it stays",
                id(h),
                screen.0
            );
            return layout::Arrival::Join;
        };
        if enter && !post(h) {
            log!(
                "arrival failed {}: wingspan's window takes no message; it stays",
                id(h)
            );
            return layout::Arrival::Join;
        }
        if enter {
            let origin = spaces::shown(screen);
            ENTERING.with_borrow_mut(|e| e.push((h, origin)));
        }
        log!(
            "arrival {} app={} screen={} to={to}",
            id(h),
            desktops::app_name(hwnd),
            screen.0
        );
        if enter || !front {
            return layout::Arrival::To(screen.clone(), normal);
        }
        // Shown before it joins, it keeps the focus, so A never takes it. ponytail: an in-front arrival switches instantly; M8's `spaces::hold_focus` is the upgrade to a slide.
        if let Err(e) = spaces::show(screen, normal, How::Instant) {
            log!("arrival failed {}: show: {e:?}; it stays", id(h));
        }
        layout::Arrival::Join
    }

    fn post(h: Hwnd) -> bool {
        let window = HWND(WINDOW.get() as *mut _);
        // SAFETY: plain call; a window of this thread.
        !window.is_invalid()
            && unsafe { PostMessageW(window, WM_ARRIVAL, WPARAM(ENTER), LPARAM(h)) }.is_ok()
    }

    /// True for [`WM_ARRIVAL`]; a window gone meanwhile is skipped, and a failed enter shows its normal space.
    pub fn handle(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        if msg != WM_ARRIVAL || window.0 as isize != WINDOW.get() || wparam.0 != ENTER {
            return false;
        }
        let h = lparam.0 as Hwnd;
        let origin = ENTERING.with_borrow_mut(|e| {
            let origin = e.iter().find(|&&(x, _)| x == h).and_then(|&(_, o)| o);
            e.retain(|&(x, _)| x != h);
            origin
        });
        let Some((screen, space)) = spaces::space_of(h) else {
            return true;
        };
        match spaces::enter_full_screen(h, How::Slide) {
            Ok(new) => beside_origin(h, &screen, origin, new),
            Err(e) => {
                // Never left cloaked on a hidden space: its normal space is shown.
                log!("arrival failed {}: enter: {e:?}; its space is shown", id(h));
                if let Err(e) = show_normal(&screen, space) {
                    log!("arrival failed {}: {e:?}; it stays where it is", id(h));
                }
            }
        }
        true
    }

    /// Next to the app's space, as the Mac does: M8's follow may have shown the normal space before the enter.
    fn beside_origin(h: Hwnd, screen: &ScreenId, origin: Option<SpaceId>, new: SpaceId) {
        let Some(origin) = origin else {
            return;
        };
        let order: Vec<SpaceId> = spaces::list(screen).iter().map(|x| x.id).collect();
        let Some(to) = beside(&order, origin, new) else {
            return;
        };
        match spaces::move_space(screen, new, to) {
            Ok(()) => log!(
                "arrival {} space={} moved after space={}",
                id(h),
                new.0,
                origin.0
            ),
            Err(e) => log!("arrival failed {}: move space: {e:?}; it stays", id(h)),
        }
    }

    /// Only while it is still on a normal space that is hidden.
    fn show_normal(screen: &ScreenId, space: SpaceId) -> Result<(), SpacesError> {
        let normal = spaces::list(screen)
            .iter()
            .any(|x| x.id == space && x.kind == Kind::Normal);
        if !normal || spaces::shown(screen) == Some(space) {
            return Ok(());
        }
        spaces::show(screen, space, How::Slide)
    }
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
        for caption in [true, false] {
            assert_eq!(
                place(Arrival {
                    same_app: true,
                    caption,
                    ..MAIN
                }),
                Placement::OwnFullScreen
            );
        }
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
            Arrival {
                resizable: false,
                same_app: true,
                ..MAIN
            }, // the full-screen app's About or login window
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

    fn space(id: u64, full: bool) -> Space {
        Space {
            id: SpaceId(id),
            kind: if full {
                Kind::FullScreen(9)
            } else {
                Kind::Normal
            },
            windows: Vec::new(),
        }
    }

    #[test]
    fn the_normal_space_is_the_nearest_on_the_left() {
        let list = [
            space(1, false),
            space(2, true),
            space(3, false),
            space(4, true),
            space(5, true),
        ];
        assert_eq!(normal_space(&list, SpaceId(2)), Some(SpaceId(1)));
        assert_eq!(normal_space(&list, SpaceId(4)), Some(SpaceId(3)));
        // Past full-screen spaces too.
        assert_eq!(normal_space(&list, SpaceId(5)), Some(SpaceId(3)));
    }

    #[test]
    fn else_the_first_normal_space() {
        let list = [space(1, false), space(2, true)];
        // Not listed (a stale id): the first normal one.
        assert_eq!(normal_space(&list, SpaceId(7)), Some(SpaceId(1)));
        // Nothing normal on its left (never so: the first is always normal).
        let odd = [space(2, true), space(3, false)];
        assert_eq!(normal_space(&odd, SpaceId(2)), Some(SpaceId(3)));
        assert_eq!(normal_space(&[space(2, true)], SpaceId(2)), None);
    }

    #[test]
    fn the_new_space_goes_right_after_its_origin() {
        let ids = |v: &[u64]| v.iter().map(|&x| SpaceId(x)).collect::<Vec<_>>();
        // V4: the follow showed 2 first, so the enter put 4 before the app's 3.
        let order = ids(&[2, 4, 3]);
        assert_eq!(beside(&order, SpaceId(3), SpaceId(4)), Some(2));
        // Further right of it: back next to it.
        let order = ids(&[2, 3, 5, 4]);
        assert_eq!(beside(&order, SpaceId(3), SpaceId(4)), Some(2));
        // Further left of it.
        let order = ids(&[1, 4, 2, 3]);
        assert_eq!(beside(&order, SpaceId(3), SpaceId(4)), Some(3));
    }

    #[test]
    fn a_new_space_in_place_or_without_its_origin_stays() {
        let order = [SpaceId(2), SpaceId(3), SpaceId(4)];
        assert_eq!(beside(&order, SpaceId(3), SpaceId(4)), None);
        // The app's space ended meanwhile.
        assert_eq!(beside(&order, SpaceId(9), SpaceId(4)), None);
        // The new one is gone.
        assert_eq!(beside(&order, SpaceId(3), SpaceId(9)), None);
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
