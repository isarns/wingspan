//! Message and timer ids that share a window: a repeated one does not compile.

/// No id twice.
pub const fn distinct(ids: &[usize]) -> bool {
    let mut i = 0;
    while i < ids.len() {
        let mut j = i + 1;
        while j < ids.len() {
            if ids[i] == ids[j] {
                return false;
            }
            j += 1;
        }
        i += 1;
    }
    true
}

/// The messages wingspan's window gets; a new one goes in here too.
#[cfg(windows)]
const _: () = assert!(distinct(&[
    crate::anim::WM_ANIM as usize,
    crate::arrival::WM_ARRIVAL as usize,
    crate::ask::WM_FOLD as usize,
    crate::autostart::WM_AUTOSTART_DONE as usize,
    crate::autostart::WM_FIRST_RUN as usize,
    crate::fill::WM_FILL_DRAG as usize,
    crate::keeper::WM_KEEPER_ENDED as usize,
    crate::keys::WM_ASKED as usize,
    crate::keys::WM_HANDED as usize,
    crate::keys::WM_KEYS as usize,
    crate::keys::WM_ROUTED as usize,
    crate::overview::WM_OVERVIEW as usize,
    crate::touchpad::WM_SWIPE as usize,
    crate::tray::WM_TRAY as usize,
    crate::update::WM_UPDATE as usize,
    crate::zones::WM_ZONE as usize,
]));

/// The timers on wingspan's window; a new one goes in here too.
#[cfg(windows)]
const _: () = assert!(distinct(&[
    crate::anim::SLIDE_TIMER,
    crate::keeper::RESPAWN_TIMER,
    crate::settings::RELOAD_TIMER,
    crate::spaces::DESKTOP_TIMER,
    crate::spaces::DISPLAY_TIMER,
    crate::spaces::EXPECTED_TIMER,
    crate::spaces::RETRY_TIMER,
    crate::spaces::SHELL_TIMER,
    crate::spaces::WAKE_TIMER,
    crate::taskbar::REMARK_TIMER,
    crate::taskbar::REVEAL_TIMER,
    crate::taskview::TIMER,
    crate::titlebar::SETTLE_TIMER,
    crate::titlebar::TITLEBAR_TIMER,
    crate::update::UPDATE_TIMER,
    crate::watch::HIT_TIMER,
    crate::watch::LAND_TIMER,
    crate::watch::PROBE_TIMER,
    crate::watch::WATCHDOG_TIMER,
]));

#[cfg(test)]
mod tests {
    use super::distinct;

    #[test]
    fn a_repeated_id_is_found() {
        assert!(distinct(&[]));
        assert!(distinct(&[1, 2, 3]));
        assert!(!distinct(&[1, 2, 1]));
        assert!(!distinct(&[1, 2, 2]));
    }
}
