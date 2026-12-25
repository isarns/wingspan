//! E2e driver (`USAGE`): scenarios wait on outcomes, check with `ensure!` and end with `finish`.
//! Do not start it hidden (`Start-Process -WindowStyle Hidden`): Windows then hides its first test window too.

/// Fails the scenario with a formatted reason unless `cond` holds.
#[cfg(windows)]
macro_rules! ensure {
    ($cond:expr, $($reason:tt)+) => {
        if !$cond {
            return Err(format!($($reason)+));
        }
    };
}

#[cfg(windows)]
fn main() {
    use ::windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // SAFETY: plain call with a constant, before any window; the same real pixels wingspan sees.
    if let Err(e) =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
    {
        println!("e2e: not per-monitor DPI aware: {e}");
    }
    std::process::exit(driver::main());
}

#[cfg(not(windows))]
fn main() {
    println!("e2e: Windows only; nothing to run here");
}

#[cfg(windows)]
mod checks;
#[cfg(windows)]
mod frames;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod probe_taskbar;
#[cfg(windows)]
mod scenarios_anim;
#[cfg(windows)]
mod scenarios_apps;
#[cfg(windows)]
mod scenarios_arrival;
#[cfg(windows)]
mod scenarios_autostart;
#[cfg(windows)]
mod scenarios_core;
#[cfg(windows)]
mod scenarios_drag;
#[cfg(windows)]
mod scenarios_gates;
#[cfg(windows)]
mod scenarios_life;
#[cfg(windows)]
mod scenarios_overview;
#[cfg(windows)]
mod scenarios_rules;
#[cfg(windows)]
mod scenarios_scaling;
#[cfg(windows)]
mod scenarios_screens;
#[cfg(windows)]
mod scenarios_spaces;
#[cfg(windows)]
mod scenarios_taskbar;
#[cfg(windows)]
mod scenarios_titlebar;
#[cfg(windows)]
mod scenarios_tray;
#[cfg(windows)]
mod scenarios_update;
#[cfg(windows)]
mod taskbar;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
mod driver {
    use std::fs;
    use std::os::windows::io::AsRawHandle;
    use std::panic::{self, AssertUnwindSafe};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_TIMEOUT, WPARAM};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, PostMessageW, WM_CLOSE, WM_COMMAND,
    };
    use windows::core::{PCWSTR, w};
    use wingspan::settings::{Animation, Settings};

    use crate::checks::*;
    use crate::input::*;
    use crate::scenarios_anim::*;
    use crate::scenarios_apps::*;
    use crate::scenarios_arrival::*;
    use crate::scenarios_autostart::*;
    use crate::scenarios_core::*;
    use crate::scenarios_drag::*;
    use crate::scenarios_gates::*;
    use crate::scenarios_life::*;
    use crate::scenarios_overview::*;
    use crate::scenarios_rules::*;
    use crate::scenarios_scaling::*;
    use crate::scenarios_screens::*;
    use crate::scenarios_spaces::*;
    use crate::scenarios_taskbar::*;
    use crate::scenarios_titlebar::*;
    use crate::scenarios_tray::*;
    use crate::scenarios_update::*;
    use crate::windows::*;

    const USAGE: &str = "usage: e2e --app <path-to-wingspan.exe> [--only <substring>]... [--repeat <n>] [--animation off|slide|mac] [--fresh-explorer] [--patience <n>] [--poll-ms <ms>] [--pause-in-task-view <secs>] [--fixtures <dir>] [--shoot <dir>] [--diag] [--list]\n       e2e --only gate_ [--repeat <n>]   (the gates test Windows, not wingspan: run only when named)\n       e2e --app <path-to-wingspan.exe> --hold-menu <secs> [--submenu animation|excluded|updates] | --hold-flyout <secs> [--press excluded|start-at-login] | --theme-switch <secs> | --high-contrast <secs> | --hover-icon <secs> | --show-exe <secs> | --fixtures <dir> --hold-update-menu <secs> | --fixtures <dir> --hold-update-flyout <secs>\n       e2e --attach maximize|answer-yes|start-at-login\n       e2e --window <title> [--owned-by <hwnd>] [--no-activate] [--popup] [--kind dialog|tool|popup] [--owned-after-ms <ms>] [--second-window-after-ms <ms> [--second-maximized]] [--resize-after-ms <ms>] [--maximize-again-after-ms <ms>] [--busy-in restore|leave|unminimize] [--empty] [--undo-cover <times>] [--max-size <px>] [--scroll-bars left|right] [--dpi unaware|system] [--self-activate [--self-close-after-ms <ms>]] | --cloak-hold <hwnd> | --late-call <hwnd>|drop\n       e2e --task-view-facts\n       e2e --probe-taskbar [only <gate,gate> | glue | mark|unmark <hwnd> | hide-and-exit <hwnd> <device>]";

    pub struct Ctx {
        /// The wingspan.exe under test.
        pub app: PathBuf,
        /// `--pause-in-task-view`: how long to hold Task View open.
        pub task_view: Option<Duration>,
        /// `--fixtures`: the update scenarios' folder (see `scenarios_update`).
        pub fixtures: Option<PathBuf>,
    }

    type Scenario = fn(&Ctx) -> Result<(), String>;

    pub const SCENARIOS: &[(&str, Scenario)] = &[
        ("starts_and_quits", starts_and_quits),
        ("second_copy_exits", second_copy_exits),
        ("marker_round_trip", marker_round_trip),
        ("driver_controls_windows", driver_controls_windows),
        ("driver_reads_taskbars", driver_reads_taskbars),
        ("maximize_by_api_enters", maximize_by_api_enters),
        ("maximize_by_win_up", maximize_by_win_up),
        ("fill_by_title_double_click", fill_by_title_double_click),
        ("maximize_by_button_click", maximize_by_button_click),
        ("fill_by_drag_to_top", fill_by_drag_to_top),
        ("fill_toggles_back", fill_toggles_back),
        ("fill_by_drag_toggles_back", fill_by_drag_toggles_back),
        (
            "fill_by_drag_borderless_toggles_back",
            fill_by_drag_borderless_toggles_back,
        ),
        (
            "fill_by_drag_borderless_stepped_toggles_back",
            fill_by_drag_borderless_stepped_toggles_back,
        ),
        (
            "fill_borderless_filled_window_toggles_back",
            fill_borderless_filled_window_toggles_back,
        ),
        (
            "fill_borderless_filled_window_goes_back_at_once",
            fill_borderless_filled_window_goes_back_at_once,
        ),
        ("fill_slow_app", fill_slow_app),
        ("fill_too_slow_is_full_screen", fill_too_slow_is_full_screen),
        ("fill_late_hit_test", fill_late_hit_test),
        (
            "fill_hung_hit_test_does_not_hold_the_hook",
            fill_hung_hit_test_does_not_hold_the_hook,
        ),
        ("fill_on_left_screen", fill_on_left_screen),
        (
            "fill_by_drag_to_top_on_left_screen",
            fill_by_drag_to_top_on_left_screen,
        ),
        ("fill_with_left_appbar", fill_with_left_appbar),
        ("fill_with_top_appbar", fill_with_top_appbar),
        ("moved_then_filled_goes_back", moved_then_filled_goes_back),
        (
            "snapped_moved_then_filled_goes_back",
            snapped_moved_then_filled_goes_back,
        ),
        (
            "snapped_window_fills_at_the_first_double_click",
            snapped_window_fills_at_the_first_double_click,
        ),
        (
            "full_screen_with_an_appbar_on_the_primary",
            full_screen_with_an_appbar_on_the_primary,
        ),
        ("filled_then_button_enters", filled_then_button_enters),
        (
            "filled_then_quick_button_enters",
            filled_then_quick_button_enters,
        ),
        ("fill_fight_is_left_alone", fill_fight_is_left_alone),
        ("fill_busy_app_does_not_block", fill_busy_app_does_not_block),
        ("fill_paused_is_stock", fill_paused_is_stock),
        (
            "fill_explorer_by_title_double_click",
            fill_explorer_by_title_double_click,
        ),
        ("fill_explorer_by_drag_to_top", fill_explorer_by_drag_to_top),
        ("fill_console_by_drag_to_top", fill_console_by_drag_to_top),
        (
            "fill_windows_forms_by_drag_to_top",
            fill_windows_forms_by_drag_to_top,
        ),
        (
            "fill_busy_explorer_by_title_double_click",
            fill_busy_explorer_by_title_double_click,
        ),
        (
            "fill_explorer_drag_sized_when_let_go",
            fill_explorer_drag_sized_when_let_go,
        ),
        (
            "fill_chrome_by_title_double_click",
            fill_chrome_by_title_double_click,
        ),
        (
            "filled_chrome_full_screen_gets_a_space",
            filled_chrome_full_screen_gets_a_space,
        ),
        (
            "fill_drag_away_gives_back_its_size",
            fill_drag_away_gives_back_its_size,
        ),
        (
            "fill_drag_away_keeps_pointer_fraction",
            fill_drag_away_keeps_pointer_fraction,
        ),
        (
            "fill_click_on_title_keeps_it_filled",
            fill_click_on_title_keeps_it_filled,
        ),
        (
            "fill_drag_away_after_drag_to_top",
            fill_drag_away_after_drag_to_top,
        ),
        ("fill_drag_away_custom_frame", fill_drag_away_custom_frame),
        (
            "fill_drag_away_then_top_fills_again",
            fill_drag_away_then_top_fills_again,
        ),
        (
            "fill_drag_away_unknown_size_moves_as_before",
            fill_drag_away_unknown_size_moves_as_before,
        ),
        ("fill_drag_away_second_screen", fill_drag_away_second_screen),
        (
            "fill_drag_away_held_press_sized_when_let_go",
            fill_drag_away_held_press_sized_when_let_go,
        ),
        (
            "fill_drag_cancelled_stays_filled",
            fill_drag_cancelled_stays_filled,
        ),
        (
            "fill_drag_away_late_first_move",
            fill_drag_away_late_first_move,
        ),
        ("fill_drag_away_slow_start", fill_drag_away_slow_start),
        (
            "fill_click_with_tiny_move_keeps_it_filled",
            fill_click_with_tiny_move_keeps_it_filled,
        ),
        ("console_full_screen_and_back", console_full_screen_and_back),
        (
            "windows_forms_full_screen_and_back",
            windows_forms_full_screen_and_back,
        ),
        (
            "file_explorer_leave_comes_home",
            file_explorer_leave_comes_home,
        ),
        ("hook_failure_falls_back", hook_failure_falls_back),
        ("hook_lost_is_set_again", hook_lost_is_set_again),
        ("hook_reset_is_retried", hook_reset_is_retried),
        (
            "unseen_moves_set_the_hook_again_once",
            unseen_moves_set_the_hook_again_once,
        ),
        ("leave_by_button_returns_home", leave_by_button_returns_home),
        ("leave_by_title_double_click", leave_by_title_double_click),
        ("close_returns_home", close_returns_home),
        ("hide_returns_home", hide_returns_home),
        (
            "full_screen_space_is_right_of_shown",
            full_screen_space_is_right_of_shown,
        ),
        ("two_screens_switch_alone", two_screens_switch_alone),
        ("full_screen_on_left_screen", full_screen_on_left_screen),
        (
            "resolution_change_fits_full_screens",
            resolution_change_fits_full_screens,
        ),
        (
            "resolution_there_and_back_while_held_up",
            resolution_there_and_back_while_held_up,
        ),
        (
            "minimized_full_screen_fits_a_changed_screen",
            minimized_full_screen_fits_a_changed_screen,
        ),
        (
            "unplugged_screen_hands_its_windows_over",
            unplugged_screen_hands_its_windows_over,
        ),
        (
            "unplugged_screen_leaves_a_minimized_full_screen_minimized",
            unplugged_screen_leaves_a_minimized_full_screen_minimized,
        ),
        (
            "keys_take_a_window_held_over_another_screen_along",
            keys_take_a_window_held_over_another_screen_along,
        ),
        (
            "window_sent_beside_a_full_screen_is_listed_there",
            window_sent_beside_a_full_screen_is_listed_there,
        ),
        (
            "background_maximize_is_ignored",
            background_maximize_is_ignored,
        ),
        (
            "already_tracked_is_not_entered_twice",
            already_tracked_is_not_entered_twice,
        ),
        ("quick_toggle_settles_home", quick_toggle_settles_home),
        (
            "close_during_enter_leaves_nothing",
            close_during_enter_leaves_nothing,
        ),
        ("two_windows_either_order", two_windows_either_order),
        (
            "background_leave_does_not_pull_user",
            background_leave_does_not_pull_user,
        ),
        (
            "late_click_is_never_overridden",
            late_click_is_never_overridden,
        ),
        ("log_tells_the_story", log_tells_the_story),
        ("driver_sees_start_menu", driver_sees_start_menu),
        ("win_tab_is_taken", win_tab_is_taken),
        ("win_ctrl_up_down_are_taken", win_ctrl_up_down_are_taken),
        ("win_tab_repeat_toggles_once", win_tab_repeat_toggles_once),
        ("win_tab_paused_is_stock", win_tab_paused_is_stock),
        ("alt_tab_untouched", alt_tab_untouched),
        ("keys_hook_failure_falls_back", keys_hook_failure_falls_back),
        ("keys_hook_lost_is_set_again", keys_hook_lost_is_set_again),
        (
            "keys_given_back_while_wingspan_hangs",
            keys_given_back_while_wingspan_hangs,
        ),
        ("task_view_is_replaced", task_view_is_replaced),
        (
            "win_tab_without_hook_is_replaced",
            win_tab_without_hook_is_replaced,
        ),
        (
            "task_view_over_elevated_window_is_replaced",
            task_view_over_elevated_window_is_replaced,
        ),
        ("alt_tab_is_not_replaced", alt_tab_is_not_replaced),
        ("task_view_paused_stays", task_view_paused_stays),
        (
            "task_view_after_desktop_click_only_dismissed",
            task_view_after_desktop_click_only_dismissed,
        ),
        (
            "overview_opens_on_every_screen",
            overview_opens_on_every_screen,
        ),
        ("overview_closes_every_way", overview_closes_every_way),
        (
            "overview_keys_do_not_reach_the_app_behind",
            overview_keys_do_not_reach_the_app_behind,
        ),
        ("overview_skips_minimized", overview_skips_minimized),
        (
            "overview_shows_windows_of_unseen_owners",
            overview_shows_windows_of_unseen_owners,
        ),
        (
            "overview_hung_app_still_closes",
            overview_hung_app_still_closes,
        ),
        ("show_all_closes_overview", show_all_closes_overview),
        ("quit_while_overview_open", quit_while_overview_open),
        ("killed_while_overview_open", killed_while_overview_open),
        ("bar_collapsed_then_expanded", bar_collapsed_then_expanded),
        (
            "bar_is_per_screen_and_lists_fullscreen_by_app",
            bar_is_per_screen_and_lists_fullscreen_by_app,
        ),
        (
            "bar_names_a_store_app_as_start_does",
            bar_names_a_store_app_as_start_does,
        ),
        ("taskbar_preview_gets_no_card", taskbar_preview_gets_no_card),
        ("bar_plus_adds_desktop", bar_plus_adds_desktop),
        (
            "bar_click_shows_space_and_closes",
            bar_click_shows_space_and_closes,
        ),
        ("bar_close_desktop", bar_close_desktop),
        ("bar_alt_shows_close_buttons", bar_alt_shows_close_buttons),
        ("bar_drag_reorders", bar_drag_reorders),
        ("bar_exit_fullscreen_button", bar_exit_fullscreen_button),
        ("bar_plus_gone_at_sixteen", bar_plus_gone_at_sixteen),
        ("bar_preview_follows_drag", bar_preview_follows_drag),
        ("card_hover_shows_title", card_hover_shows_title),
        ("card_click_activates", card_click_activates),
        ("card_drag_to_desktop", card_drag_to_desktop),
        ("card_drag_to_other_screen", card_drag_to_other_screen),
        ("card_drag_to_plus", card_drag_to_plus),
        (
            "card_drag_to_fullscreen_refused",
            card_drag_to_fullscreen_refused,
        ),
        ("card_drag_esc_cancels", card_drag_esc_cancels),
        ("card_space_enlarges", card_space_enlarges),
        ("overview_flies_in_and_out", overview_flies_in_and_out),
        (
            "overview_click_slides_to_the_space",
            overview_click_slides_to_the_space,
        ),
        (
            "overview_moves_only_the_windows",
            overview_moves_only_the_windows,
        ),
        (
            "overview_instant_when_animation_off",
            overview_instant_when_animation_off,
        ),
        (
            "overview_follows_a_closing_window",
            overview_follows_a_closing_window,
        ),
        (
            "overview_follows_a_new_window",
            overview_follows_a_new_window,
        ),
        ("app_windows_shows_one_app", app_windows_shows_one_app),
        ("app_windows_keys", app_windows_keys),
        ("app_windows_tab_next_app", app_windows_tab_next_app),
        ("app_windows_minimized_row", app_windows_minimized_row),
        (
            "keys_take_a_held_window_along",
            keys_take_a_held_window_along,
        ),
        (
            "keys_take_a_held_dialogs_owner_along",
            keys_take_a_held_dialogs_owner_along,
        ),
        (
            "app_windows_switch_with_mission",
            app_windows_switch_with_mission,
        ),
        (
            "app_windows_none_for_an_app_without_windows",
            app_windows_none_for_an_app_without_windows,
        ),
        (
            "app_windows_right_after_a_close",
            app_windows_right_after_a_close,
        ),
        (
            "overview_real_fullscreen_space",
            overview_real_fullscreen_space,
        ),
        (
            "overview_covers_a_full_screen_space",
            overview_covers_a_full_screen_space,
        ),
        (
            "bar_click_switches_real_space",
            bar_click_switches_real_space,
        ),
        ("bar_plus_then_close_real", bar_plus_then_close_real),
        ("bar_exit_fullscreen_real", bar_exit_fullscreen_real),
        (
            "win_ctrl_arrow_inside_overview",
            win_ctrl_arrow_inside_overview,
        ),
        (
            "keys_inside_overview_to_a_minimized_full_screen",
            keys_inside_overview_to_a_minimized_full_screen,
        ),
        ("touchpad_swipes", touchpad_swipes),
        ("overview_is_said", overview_is_said),
        ("overview_sees_spaces_changed", overview_sees_spaces_changed),
        (
            "dialog_over_overview_shows_its_owner",
            dialog_over_overview_shows_its_owner,
        ),
        (
            "popup_dialog_over_overview_shows_its_owner",
            popup_dialog_over_overview_shows_its_owner,
        ),
        ("card_drag_to_desktop_real", card_drag_to_desktop_real),
        (
            "alt_tab_inside_overview_goes_to_hidden_space",
            alt_tab_inside_overview_goes_to_hidden_space,
        ),
        ("alt_tab_held_inside_overview", alt_tab_held_inside_overview),
        (
            "win_key_shortcuts_reach_windows_inside_overview",
            win_key_shortcuts_reach_windows_inside_overview,
        ),
        (
            "card_drag_to_other_screen_real",
            card_drag_to_other_screen_real,
        ),
        (
            "card_drag_cut_to_other_screen",
            card_drag_cut_to_other_screen,
        ),
        ("card_drag_to_plus_real", card_drag_to_plus_real),
        (
            "owned_card_drag_takes_its_owner",
            owned_card_drag_takes_its_owner,
        ),
        (
            "owned_card_drag_to_plus_takes_its_owner",
            owned_card_drag_to_plus_takes_its_owner,
        ),
        ("app_windows_other_space_real", app_windows_other_space_real),
        (
            "quit_after_moves_shows_everything_real",
            quit_after_moves_shows_everything_real,
        ),
        ("win_held_while_entering", win_held_while_entering),
        ("mouse_moving_while_entering", mouse_moving_while_entering),
        ("drag_ends_full_screen", drag_ends_full_screen),
        (
            "full_screen_from_fill_is_not_dragged_away",
            full_screen_from_fill_is_not_dragged_away,
        ),
        (
            "other_window_on_full_screen_space_goes_home",
            other_window_on_full_screen_space_goes_home,
        ),
        ("new_window_joins_shown_space", new_window_joins_shown_space),
        ("dialog_follows_owner", dialog_follows_owner),
        (
            "activating_dialog_shows_its_owner",
            activating_dialog_shows_its_owner,
        ),
        (
            "activating_popup_dialog_shows_its_owner",
            activating_popup_dialog_shows_its_owner,
        ),
        (
            "busy_in_restore_stays_full_screen",
            busy_in_restore_stays_full_screen,
        ),
        (
            "owned_busy_window_stays_full_screen",
            owned_busy_window_stays_full_screen,
        ),
        (
            "busy_in_leave_goes_to_its_old_place",
            busy_in_leave_goes_to_its_old_place,
        ),
        ("empty_owner_is_no_owner", empty_owner_is_no_owner),
        ("undone_cover_is_placed_again", undone_cover_is_placed_again),
        (
            "undone_cover_of_an_owned_window_is_placed_again",
            undone_cover_of_an_owned_window_is_placed_again,
        ),
        (
            "cover_undone_twice_stays_full_screen",
            cover_undone_twice_stays_full_screen,
        ),
        (
            "cover_undone_every_time_ends_full_screen",
            cover_undone_every_time_ends_full_screen,
        ),
        (
            "scaled_windows_beside_another_scaling",
            scaled_windows_beside_another_scaling,
        ),
        (
            "own_resize_right_after_enter_stands",
            own_resize_right_after_enter_stands,
        ),
        (
            "own_resize_during_mac_enter_stands",
            own_resize_during_mac_enter_stands,
        ),
        (
            "window_that_never_covers_is_let_go",
            window_that_never_covers_is_let_go,
        ),
        (
            "owned_window_full_screen_on_its_own_screen",
            owned_window_full_screen_on_its_own_screen,
        ),
        (
            "owned_full_screen_stays_visible",
            owned_full_screen_stays_visible,
        ),
        (
            "owned_popup_full_screen_stays_visible",
            owned_popup_full_screen_stays_visible,
        ),
        (
            "dialog_of_owned_full_screen_stays",
            dialog_of_owned_full_screen_stays,
        ),
        (
            "owner_of_full_screen_goes_home_and_back",
            owner_of_full_screen_goes_home_and_back,
        ),
        (
            "owner_moved_beside_its_full_screen_keeps_it",
            owner_moved_beside_its_full_screen_keeps_it,
        ),
        (
            "second_window_goes_with_its_main_window",
            second_window_goes_with_its_main_window,
        ),
        ("hidden_app_reopened_is_shown", hidden_app_reopened_is_shown),
        (
            "hidden_full_screen_reopened_is_shown",
            hidden_full_screen_reopened_is_shown,
        ),
        (
            "closed_hidden_window_leaves_the_journal",
            closed_hidden_window_leaves_the_journal,
        ),
        (
            "keys_switch_screen_under_pointer",
            keys_switch_screen_under_pointer,
        ),
        ("keys_pass_through_at_end", keys_pass_through_at_end),
        ("keys_while_paused_switch", keys_while_paused_switch),
        ("leave_by_win_down", leave_by_win_down),
        (
            "win_up_on_full_screen_does_nothing",
            win_up_on_full_screen_does_nothing,
        ),
        ("follow_taskbar_click", follow_taskbar_click),
        ("follow_taskbar_group_click", follow_taskbar_group_click),
        ("follow_alt_tab", follow_alt_tab),
        ("follow_mission_control", follow_mission_control),
        ("follow_activation", follow_activation),
        (
            "picked_window_brings_its_space_beside",
            picked_window_brings_its_space_beside,
        ),
        (
            "second_full_screen_goes_right_of_shown",
            second_full_screen_goes_right_of_shown,
        ),
        ("focus_moves_off_before_cloak", focus_moves_off_before_cloak),
        (
            "window_shown_late_is_hidden_again",
            window_shown_late_is_hidden_again,
        ),
        ("keys_there_and_back_at_once", keys_there_and_back_at_once),
        (
            "keys_there_and_back_as_windows_come_forward",
            keys_there_and_back_as_windows_come_forward,
        ),
        (
            "hidden_helper_told_late_moves_nothing",
            hidden_helper_told_late_moves_nothing,
        ),
        ("windows_desktop_away", windows_desktop_away),
        (
            "window_moved_to_other_desktop_is_shown",
            window_moved_to_other_desktop_is_shown,
        ),
        (
            "keys_work_while_the_overlay_shows",
            keys_work_while_the_overlay_shows,
        ),
        ("keys_work_during_the_slide", keys_work_during_the_slide),
        ("minimize_keeps_tracking", minimize_keeps_tracking),
        (
            "way_home_passes_a_minimized_full_screen",
            way_home_passes_a_minimized_full_screen,
        ),
        (
            "window_picked_beside_a_minimized_full_screen_brings_it_back",
            window_picked_beside_a_minimized_full_screen_brings_it_back,
        ),
        (
            "slow_full_screen_comes_back_behind_the_window_picked",
            slow_full_screen_comes_back_behind_the_window_picked,
        ),
        (
            "pinned_window_takes_no_focus_at_a_switch",
            pinned_window_takes_no_focus_at_a_switch,
        ),
        (
            "minimized_while_away_shows_home_on_return",
            minimized_while_away_shows_home_on_return,
        ),
        (
            "minimize_and_foreground_order",
            minimize_and_foreground_order,
        ),
        (
            "hung_minimized_full_screen_is_left_again",
            hung_minimized_full_screen_is_left_again,
        ),
        ("fullscreen_keeps_tracking", fullscreen_keeps_tracking),
        (
            "transient_resize_keeps_full_screen",
            transient_resize_keeps_full_screen,
        ),
        (
            "own_full_screen_gets_a_space_while_it_lasts",
            own_full_screen_gets_a_space_while_it_lasts,
        ),
        (
            "filled_window_full_screen_by_itself_gets_a_space",
            filled_window_full_screen_by_itself_gets_a_space,
        ),
        (
            "filled_window_full_screen_by_maximizing_gets_a_space",
            filled_window_full_screen_by_maximizing_gets_a_space,
        ),
        (
            "full_screen_by_maximizing_without_a_taskbar_gets_a_space",
            full_screen_by_maximizing_without_a_taskbar_gets_a_space,
        ),
        (
            "captionless_app_without_a_taskbar_enters_and_leaves",
            captionless_app_without_a_taskbar_enters_and_leaves,
        ),
        (
            "captionless_app_beside_a_taskbar_enters_and_leaves",
            captionless_app_beside_a_taskbar_enters_and_leaves,
        ),
        (
            "full_screen_while_opening_is_not_filled",
            full_screen_while_opening_is_not_filled,
        ),
        (
            "full_screen_while_opening_without_a_taskbar_is_not_filled",
            full_screen_while_opening_without_a_taskbar_is_not_filled,
        ),
        (
            "full_screen_from_an_opening_fill_gets_a_space_later",
            full_screen_from_an_opening_fill_gets_a_space_later,
        ),
        (
            "borderless_window_opened_full_screen_gets_a_space",
            borderless_window_opened_full_screen_gets_a_space,
        ),
        (
            "show_all_leaves_an_own_full_screen_as_it_is",
            show_all_leaves_an_own_full_screen_as_it_is,
        ),
        (
            "moved_to_other_screen_ends_full_screen",
            moved_to_other_screen_ends_full_screen,
        ),
        ("opens_maximized_fills", opens_maximized_fills),
        (
            "opens_maximized_then_borderless",
            opens_maximized_then_borderless,
        ),
        (
            "opens_maximized_then_borderless_without_a_taskbar",
            opens_maximized_then_borderless_without_a_taskbar,
        ),
        ("maximized_at_start_is_filled", maximized_at_start_is_filled),
        (
            "opens_maximized_excluded_stays",
            opens_maximized_excluded_stays,
        ),
        (
            "maximize_right_after_open_fills",
            maximize_right_after_open_fills,
        ),
        ("maximize_later_enters", maximize_later_enters),
        (
            "existing_window_can_be_entered_at_once",
            existing_window_can_be_entered_at_once,
        ),
        ("paused_does_not_enter", paused_does_not_enter),
        ("paused_still_leaves", paused_still_leaves),
        ("excluded_app_is_left_alone", excluded_app_is_left_alone),
        (
            "excluded_window_hides_with_its_space",
            excluded_window_hides_with_its_space,
        ),
        ("store_app_is_itself", store_app_is_itself),
        (
            "store_app_opens_maximized_excluded_stays",
            store_app_opens_maximized_excluded_stays,
        ),
        (
            "keeper_leaves_a_closed_store_app_closed",
            keeper_leaves_a_closed_store_app_closed,
        ),
        (
            "exclusion_applies_without_restart",
            exclusion_applies_without_restart,
        ),
        (
            "settings_torn_write_is_survived",
            settings_torn_write_is_survived,
        ),
        (
            "startup_asks_and_quit_keeps_desktops",
            startup_asks_and_quit_keeps_desktops,
        ),
        (
            "startup_asks_and_continue_folds",
            startup_asks_and_continue_folds,
        ),
        (
            "startup_migrates_marked_desktops",
            startup_migrates_marked_desktops,
        ),
        (
            "startup_migrates_your_desktops",
            startup_migrates_your_desktops,
        ),
        (
            "start_fills_windows_on_other_desktops",
            start_fills_windows_on_other_desktops,
        ),
        (
            "existing_maximized_is_not_entered",
            existing_maximized_is_not_entered,
        ),
        ("quit_shows_every_window", quit_shows_every_window),
        ("quit_from_full_screen_space", quit_from_full_screen_space),
        (
            "kill_then_restart_shows_every_window",
            kill_then_restart_shows_every_window,
        ),
        ("journal_written_before_cloak", journal_written_before_cloak),
        (
            "keeper_shows_windows_after_kill",
            keeper_shows_windows_after_kill,
        ),
        (
            "quit_leaves_a_minimized_full_screen_minimized",
            quit_leaves_a_minimized_full_screen_minimized,
        ),
        (
            "keeper_leaves_a_minimized_full_screen_minimized",
            keeper_leaves_a_minimized_full_screen_minimized,
        ),
        ("keeper_is_started_again", keeper_is_started_again),
        (
            "keeper_ends_with_a_clean_quit",
            keeper_ends_with_a_clean_quit,
        ),
        (
            "explorer_restart_shows_every_window",
            explorer_restart_shows_every_window,
        ),
        (
            "taskbar_created_alone_keeps_spaces",
            taskbar_created_alone_keeps_spaces,
        ),
        (
            "explorer_down_leave_finishes_later",
            explorer_down_leave_finishes_later,
        ),
        (
            "session_end_shows_every_window",
            session_end_shows_every_window,
        ),
        ("menu_show_all_windows", menu_show_all_windows),
        (
            "elevated_window_is_left_alone",
            elevated_window_is_left_alone,
        ),
        (
            "starts_while_explorer_is_down",
            starts_while_explorer_is_down,
        ),
        ("quit_while_idle_is_clean", quit_while_idle_is_clean),
        ("starts_while_explorer_hangs", starts_while_explorer_hangs),
        ("works_while_explorer_hangs", works_while_explorer_hangs),
        ("late_hide_is_undone", late_hide_is_undone),
        (
            "late_hide_after_a_kill_is_undone",
            late_hide_after_a_kill_is_undone,
        ),
        (
            "late_hide_after_a_quit_is_undone",
            late_hide_after_a_quit_is_undone,
        ),
        (
            "late_hide_after_a_new_start_is_undone",
            late_hide_after_a_new_start_is_undone,
        ),
        ("slow_answer_is_no_silence", slow_answer_is_no_silence),
        ("tray_icon_is_registered", tray_icon_is_registered),
        ("keyboard_select_opens_menu", keyboard_select_opens_menu),
        (
            "menu_open_engine_keeps_working",
            menu_open_engine_keeps_working,
        ),
        ("menu_toggles_enabled", menu_toggles_enabled),
        ("menu_sets_animation", menu_sets_animation),
        ("menu_excludes_recent_app", menu_excludes_recent_app),
        ("menu_open_log_and_edit_list", menu_open_log_and_edit_list),
        ("settings_survive_restart", settings_survive_restart),
        (
            "settings_file_deleted_is_recreated",
            settings_file_deleted_is_recreated,
        ),
        ("menu_quit_runs_rule_8", menu_quit_runs_rule_8),
        ("menu_quit_from_open_menu", menu_quit_from_open_menu),
        ("flyout_opens_and_esc_closes", flyout_opens_and_esc_closes),
        ("flyout_keys_reach_commands", flyout_keys_reach_commands),
        ("flyout_clicks_reach_commands", flyout_clicks_reach_commands),
        (
            "flyout_keys_reach_updates_and_log",
            flyout_keys_reach_updates_and_log,
        ),
        (
            "flyout_shows_all_and_opens_settings",
            flyout_shows_all_and_opens_settings,
        ),
        ("flyout_click_toggles", flyout_click_toggles),
        ("flyout_real_double_click", flyout_real_double_click),
        ("flyout_quit_runs_rule_8", flyout_quit_runs_rule_8),
        ("flyout_open_at_quit", flyout_open_at_quit),
        ("right_click_still_opens_menu", right_click_still_opens_menu),
        (
            "tray_returns_after_explorer_restart",
            tray_returns_after_explorer_restart,
        ),
        ("tray_picture_follows_pause", tray_picture_follows_pause),
        (
            "tray_picture_survives_explorer_restart",
            tray_picture_survives_explorer_restart,
        ),
        ("exe_has_icon_and_version", exe_has_icon_and_version),
        ("first_run_asks_once", first_run_asks_once),
        ("first_run_yes_enables", first_run_yes_enables),
        (
            "first_run_yes_hands_over_after_quit",
            first_run_yes_hands_over_after_quit,
        ),
        ("first_run_no_is_remembered", first_run_no_is_remembered),
        (
            "first_run_does_not_block_core",
            first_run_does_not_block_core,
        ),
        ("first_run_quit_while_asking", first_run_quit_while_asking),
        ("menu_toggles_start_at_login", menu_toggles_start_at_login),
        (
            "menu_start_at_login_failure_is_told",
            menu_start_at_login_failure_is_told,
        ),
        (
            "first_run_yes_failure_is_told",
            first_run_yes_failure_is_told,
        ),
        (
            "first_run_yes_failure_over_an_older_one_is_told",
            first_run_yes_failure_over_an_older_one_is_told,
        ),
        (
            "hand_edit_of_start_at_login_moves_run_value",
            hand_edit_of_start_at_login_moves_run_value,
        ),
        (
            "settings_encoding_and_start_at_login",
            settings_encoding_and_start_at_login,
        ),
        (
            "autostart_points_at_installed_copy",
            autostart_points_at_installed_copy,
        ),
        (
            "registry_follows_file_at_start",
            registry_follows_file_at_start,
        ),
        (
            "second_copy_still_exits_quietly",
            second_copy_still_exits_quietly,
        ),
        (
            "handover_replaces_older_installed_copy",
            handover_replaces_older_installed_copy,
        ),
        (
            "login_start_does_not_enter_opening_windows",
            login_start_does_not_enter_opening_windows,
        ),
        (
            "animated_enter_matches_instant",
            animated_enter_matches_instant,
        ),
        (
            "animated_leave_matches_instant",
            animated_leave_matches_instant,
        ),
        (
            "overlay_survives_a_close_message",
            overlay_survives_a_close_message,
        ),
        ("cut_leave_shows_no_black", cut_leave_shows_no_black),
        ("mac_animations_start_at_once", mac_animations_start_at_once),
        (
            "overlay_is_click_through_and_not_in_alt_tab",
            overlay_is_click_through_and_not_in_alt_tab,
        ),
        ("overlay_gone_after_kill", overlay_gone_after_kill),
        (
            "kill_during_animation_leaves_no_overlay",
            kill_during_animation_leaves_no_overlay,
        ),
        (
            "thumbnail_failure_goes_instant",
            thumbnail_failure_goes_instant,
        ),
        ("close_during_animation", close_during_animation),
        ("leave_during_animation", leave_during_animation),
        ("minimize_during_animation", minimize_during_animation),
        (
            "enter_then_leave_back_to_back",
            enter_then_leave_back_to_back,
        ),
        ("no_start_rect_goes_instant", no_start_rect_goes_instant),
        ("chrome_draws_while_it_grows", chrome_draws_while_it_grows),
        ("chromium_window_grows", chromium_window_grows),
        (
            "windows_animations_off_goes_instant",
            windows_animations_off_goes_instant,
        ),
        ("watchdog_is_armed_every_time", watchdog_is_armed_every_time),
        (
            "late_animations_run_their_course",
            late_animations_run_their_course,
        ),
        (
            "animation_up_too_late_is_instant",
            animation_up_too_late_is_instant,
        ),
        (
            "given_up_on_as_it_comes_up_shows_nothing",
            given_up_on_as_it_comes_up_shows_nothing,
        ),
        (
            "hung_animation_comes_down_by_itself",
            hung_animation_comes_down_by_itself,
        ),
        (
            "next_animation_after_a_hang_keeps_its_backdrop",
            next_animation_after_a_hang_keeps_its_backdrop,
        ),
        (
            "animation_survives_explorer_restart",
            animation_survives_explorer_restart,
        ),
        ("quit_during_animation", quit_during_animation),
        (
            "open_maximized_during_animation_fills",
            open_maximized_during_animation_fills,
        ),
        ("slide_by_keys_ends_on_target", slide_by_keys_ends_on_target),
        (
            "slide_not_for_a_minimized_full_screen",
            slide_not_for_a_minimized_full_screen,
        ),
        ("slide_covers_one_screen_only", slide_covers_one_screen_only),
        ("two_screens_slide_at_once", two_screens_slide_at_once),
        (
            "kill_during_slide_leaves_nothing",
            kill_during_slide_leaves_nothing,
        ),
        (
            "own_full_screen_ended_mid_slide",
            own_full_screen_ended_mid_slide,
        ),
        (
            "slide_setting_slides_one_screen",
            slide_setting_slides_one_screen,
        ),
        ("mac_enter_slides_home_away", mac_enter_slides_home_away),
        ("mac_leave_slides_home_back", mac_leave_slides_home_back),
        ("enter_shows_no_desktop", enter_shows_no_desktop),
        (
            "notepad_enter_shows_no_desktop",
            notepad_enter_shows_no_desktop,
        ),
        (
            "last_act_during_an_enter_counts",
            last_act_during_an_enter_counts,
        ),
        (
            "opens_maximized_while_held_up",
            opens_maximized_while_held_up,
        ),
        ("hand_maximize_while_held_up", hand_maximize_while_held_up),
        ("check_finds_newer", check_finds_newer),
        ("check_up_to_date", check_up_to_date),
        ("check_no_releases", check_no_releases),
        ("offline_check_is_quiet", offline_check_is_quiet),
        ("auto_check_respects_setting", auto_check_respects_setting),
        ("prerelease_is_not_offered", prerelease_is_not_offered),
        ("update_installs_and_restarts", update_installs_and_restarts),
        ("update_keeps_start_at_login", update_keeps_start_at_login),
        (
            "handover_keeps_newer_installed_rc",
            handover_keeps_newer_installed_rc,
        ),
        (
            "handover_rc_replaces_older_installed_copy",
            handover_rc_replaces_older_installed_copy,
        ),
        ("declining_changes_nothing", declining_changes_nothing),
        ("failed_start_rolls_back", failed_start_rolls_back),
        ("crash_after_start_rolls_back", crash_after_start_rolls_back),
        (
            "quit_during_update_waits_for_it",
            quit_during_update_waits_for_it,
        ),
        (
            "quit_during_download_quits_at_once",
            quit_during_download_quits_at_once,
        ),
        (
            "start_at_login_waits_for_the_swap",
            start_at_login_waits_for_the_swap,
        ),
        (
            "read_only_folder_changes_nothing",
            read_only_folder_changes_nothing,
        ),
        (
            "update_during_full_screen_shows_every_window",
            update_during_full_screen_shows_every_window,
        ),
        ("power_loss_repair", power_loss_repair),
        ("kill_mid_swap_leaves_an_exe", kill_mid_swap_leaves_an_exe),
        (
            "elevated_wingspan_does_not_update",
            elevated_wingspan_does_not_update,
        ),
        ("second_update_after_first", second_update_after_first),
        ("planted_dll_is_ignored", planted_dll_is_ignored),
        ("bad_signature_is_refused", bad_signature_is_refused),
        ("wrong_file_is_refused", wrong_file_is_refused),
        ("downgrade_is_refused", downgrade_is_refused),
        (
            "truncated_download_is_refused",
            truncated_download_is_refused,
        ),
        (
            "oversized_download_is_refused",
            oversized_download_is_refused,
        ),
        (
            "redirect_to_other_host_is_refused",
            redirect_to_other_host_is_refused,
        ),
        (
            "taskbar_hides_on_fullscreen_screen",
            taskbar_hides_on_fullscreen_screen,
        ),
        (
            "taskbar_hides_on_left_screen_only",
            taskbar_hides_on_left_screen_only,
        ),
        (
            "taskbar_both_screens_fullscreen",
            taskbar_both_screens_fullscreen,
        ),
        (
            "taskbar_returns_on_normal_space",
            taskbar_returns_on_normal_space,
        ),
        (
            "taskbar_returns_when_fullscreen_ends",
            taskbar_returns_when_fullscreen_ends,
        ),
        (
            "taskbar_hides_after_a_called_off_sign_out",
            taskbar_hides_after_a_called_off_sign_out,
        ),
        (
            "taskbar_returns_when_fullscreen_window_closes",
            taskbar_returns_when_fullscreen_window_closes,
        ),
        (
            "taskbar_stays_hidden_with_focus_elsewhere",
            taskbar_stays_hidden_with_focus_elsewhere,
        ),
        (
            "taskbar_reveal_at_bottom_edge",
            taskbar_reveal_at_bottom_edge,
        ),
        (
            "taskbar_reveal_on_left_screen",
            taskbar_reveal_on_left_screen,
        ),
        (
            "taskbar_reveal_over_hidden_title_bar",
            taskbar_reveal_over_hidden_title_bar,
        ),
        (
            "taskbar_reveal_over_own_title_bar",
            taskbar_reveal_over_own_title_bar,
        ),
        (
            "taskbar_reveal_undone_when_fullscreen_goes",
            taskbar_reveal_undone_when_fullscreen_goes,
        ),
        (
            "taskbar_edge_quiet_under_mission_control",
            taskbar_edge_quiet_under_mission_control,
        ),
        (
            "taskbar_back_after_desktop_click_in_mission_control",
            taskbar_back_after_desktop_click_in_mission_control,
        ),
        ("taskbar_reveal_needs_dwell", taskbar_reveal_needs_dwell),
        (
            "taskbar_that_hides_itself_is_left_alone",
            taskbar_that_hides_itself_is_left_alone,
        ),
        (
            "taskbar_reveal_keeps_for_start",
            taskbar_reveal_keeps_for_start,
        ),
        ("taskbar_back_after_quit", taskbar_back_after_quit),
        ("taskbar_back_after_crash", taskbar_back_after_crash),
        (
            "taskbar_back_after_crash_and_restart",
            taskbar_back_after_crash_and_restart,
        ),
        (
            "taskbar_shown_after_explorer_restart",
            taskbar_shown_after_explorer_restart,
        ),
        ("taskbar_hides_under_notepad", taskbar_hides_under_notepad),
        (
            "taskbar_hides_under_file_explorer",
            taskbar_hides_under_file_explorer,
        ),
        (
            "taskbar_hides_under_calculator",
            taskbar_hides_under_calculator,
        ),
        ("taskbar_hides_under_chrome", taskbar_hides_under_chrome),
        (
            "taskbar_gives_notepad_its_property_back",
            taskbar_gives_notepad_its_property_back,
        ),
        (
            "taskbar_leaves_the_apps_last_property",
            taskbar_leaves_the_apps_last_property,
        ),
        (
            "taskbar_file_explorer_f11_leaves_nothing",
            taskbar_file_explorer_f11_leaves_nothing,
        ),
        (
            "arrival_other_app_goes_to_normal",
            arrival_other_app_goes_to_normal,
        ),
        (
            "arrival_other_app_on_left_screen",
            arrival_other_app_on_left_screen,
        ),
        (
            "arrival_dialogs_tools_popups_stay",
            arrival_dialogs_tools_popups_stay,
        ),
        ("arrival_owned_window_stays", arrival_owned_window_stays),
        (
            "arrival_window_of_an_unseen_owner_goes_to_normal",
            arrival_window_of_an_unseen_owner_goes_to_normal,
        ),
        (
            "arrival_same_app_gets_own_fullscreen",
            arrival_same_app_gets_own_fullscreen,
        ),
        (
            "arrival_in_front_a_moment_later_is_shown",
            arrival_in_front_a_moment_later_is_shown,
        ),
        (
            "arrival_same_app_fixed_size_stays",
            arrival_same_app_fixed_size_stays,
        ),
        (
            "arrival_same_app_opened_maximized_gets_own_fullscreen",
            arrival_same_app_opened_maximized_gets_own_fullscreen,
        ),
        (
            "arrival_beside_a_normal_screen_stays",
            arrival_beside_a_normal_screen_stays,
        ),
        ("arrival_excluded_stays", arrival_excluded_stays),
        (
            "arrival_opened_maximized_fills_on_normal",
            arrival_opened_maximized_fills_on_normal,
        ),
        (
            "arrival_background_waits_for_focus",
            arrival_background_waits_for_focus,
        ),
        ("gate_elevated_cloaks", gate_elevated_cloaks),
        ("gate_store_cloaks", gate_store_cloaks),
        ("gate_winui_cloaks", gate_winui_cloaks),
        ("gate_follow_taskbar", gate_follow_taskbar),
        ("gate_follow_alt_tab", gate_follow_alt_tab),
        ("gate_follow_task_view", gate_follow_task_view),
        ("gate_other_process_uncloaks", gate_other_process_uncloaks),
        ("gate_explorer_restart", gate_explorer_restart),
        ("gate_owned_window_cloaks", gate_owned_window_cloaks),
        (
            "gate_double_click_on_a_snapped_window",
            gate_double_click_on_a_snapped_window,
        ),
        ("gate_cancelled_hide", gate_cancelled_hide),
        ("gate_late_calls_in_order", gate_late_calls_in_order),
        (
            "titlebar_conceals_system_caption",
            titlebar_conceals_system_caption,
        ),
        (
            "titlebar_conceals_menu_bar_too",
            titlebar_conceals_menu_bar_too,
        ),
        ("titlebar_own_title_bar_stays", titlebar_own_title_bar_stays),
        (
            "titlebar_fullscreen_hides_caption",
            titlebar_fullscreen_hides_caption,
        ),
        (
            "titlebar_fullscreen_chrome_keeps_strip",
            titlebar_fullscreen_chrome_keeps_strip,
        ),
        (
            "titlebar_wpf_window_fills_its_screen",
            titlebar_wpf_window_fills_its_screen,
        ),
        (
            "titlebar_scroll_bars_stay_on_screen",
            titlebar_scroll_bars_stay_on_screen,
        ),
        (
            "titlebar_fullscreen_left_screen",
            titlebar_fullscreen_left_screen,
        ),
        (
            "titlebar_leave_while_hidden_is_back_exactly",
            titlebar_leave_while_hidden_is_back_exactly,
        ),
        (
            "titlebar_fullscreen_leave_is_back_exactly",
            titlebar_fullscreen_leave_is_back_exactly,
        ),
        (
            "titlebar_fight_leaves_caption_visible",
            titlebar_fight_leaves_caption_visible,
        ),
        ("titlebar_snap_lets_go", titlebar_snap_lets_go),
        (
            "titlebar_hidden_window_comes_back_with_caption",
            titlebar_hidden_window_comes_back_with_caption,
        ),
        ("titlebar_no_hook_refuses", titlebar_no_hook_refuses),
        (
            "titlebar_minimized_and_back_at_once_stays_hidden",
            titlebar_minimized_and_back_at_once_stays_hidden,
        ),
        (
            "titlebar_minimized_then_hidden_stays_hidden",
            titlebar_minimized_then_hidden_stays_hidden,
        ),
        (
            "titlebar_move_to_other_screen_lets_go",
            titlebar_move_to_other_screen_lets_go,
        ),
        (
            "titlebar_move_from_other_screen_lets_go",
            titlebar_move_from_other_screen_lets_go,
        ),
        (
            "titlebar_snap_then_unsnap_shows_caption",
            titlebar_snap_then_unsnap_shows_caption,
        ),
        (
            "titlebar_quick_snap_and_unsnap_keeps_full_screen",
            titlebar_quick_snap_and_unsnap_keeps_full_screen,
        ),
        (
            "titlebar_key_move_cancel_keeps_full_screen",
            titlebar_key_move_cancel_keeps_full_screen,
        ),
        (
            "titlebar_quit_uncovers_captions",
            titlebar_quit_uncovers_captions,
        ),
        (
            "titlebar_kill_then_restart_uncovers",
            titlebar_kill_then_restart_uncovers,
        ),
        (
            "titlebar_minimized_kill_then_restart_uncovers",
            titlebar_minimized_kill_then_restart_uncovers,
        ),
        (
            "titlebar_fullscreen_kill_watchdog_uncovers",
            titlebar_fullscreen_kill_watchdog_uncovers,
        ),
        (
            "titlebar_kill_with_busy_app_ends_maximized",
            titlebar_kill_with_busy_app_ends_maximized,
        ),
        (
            "titlebar_kill_without_hidden_windows_uncovers",
            titlebar_kill_without_hidden_windows_uncovers,
        ),
        (
            "titlebar_fullscreen_show_all_uncovers",
            titlebar_fullscreen_show_all_uncovers,
        ),
        (
            "titlebar_busy_app_quit_does_not_wait",
            titlebar_busy_app_quit_does_not_wait,
        ),
        (
            "titlebar_maximized_then_restored_shows_caption",
            titlebar_maximized_then_restored_shows_caption,
        ),
        (
            "titlebar_screen_above_uncovers",
            titlebar_screen_above_uncovers,
        ),
        (
            "titlebar_mode_flicker_hides_it_again",
            titlebar_mode_flicker_hides_it_again,
        ),
        ("titlebar_reveals_at_top_edge", titlebar_reveals_at_top_edge),
        (
            "titlebar_quick_touch_does_not_reveal",
            titlebar_quick_touch_does_not_reveal,
        ),
        (
            "titlebar_hides_when_pointer_leaves",
            titlebar_hides_when_pointer_leaves,
        ),
        (
            "titlebar_stays_while_pointer_on_caption",
            titlebar_stays_while_pointer_on_caption,
        ),
        ("titlebar_open_menu_keeps_it", titlebar_open_menu_keeps_it),
        ("titlebar_menu_key_reveals", titlebar_menu_key_reveals),
        (
            "titlebar_each_screen_reveals_its_own",
            titlebar_each_screen_reveals_its_own,
        ),
        (
            "titlebar_reveal_instant_when_animation_off",
            titlebar_reveal_instant_when_animation_off,
        ),
        (
            "titlebar_reveal_instant_when_windows_effects_off",
            titlebar_reveal_instant_when_windows_effects_off,
        ),
        (
            "titlebar_own_title_bar_ignores_top_edge",
            titlebar_own_title_bar_ignores_top_edge,
        ),
        (
            "titlebar_pointer_already_at_top_reveals",
            titlebar_pointer_already_at_top_reveals,
        ),
        ("titlebar_unseen_park_reveals", titlebar_unseen_park_reveals),
        (
            "titlebar_fullscreen_space_switch_conceals",
            titlebar_fullscreen_space_switch_conceals,
        ),
        ("titlebar_drag_lets_go", titlebar_drag_lets_go),
        (
            "titlebar_console_drag_lets_go",
            titlebar_console_drag_lets_go,
        ),
        (
            "titlebar_minimize_from_revealed_bar",
            titlebar_minimize_from_revealed_bar,
        ),
        (
            "titlebar_context_menu_stays_hidden",
            titlebar_context_menu_stays_hidden,
        ),
    ];

    /// Whether `--only` picks scenario `name`; a gate only when an `--only` names it (`gate_…`).
    fn picked(name: &str, only: &[String]) -> bool {
        if only.is_empty() {
            return !is_gate(name);
        }
        only.iter()
            .any(|o| name.contains(o.as_str()) && (!is_gate(name) || o.contains("gate_")))
    }

    /// The command line, parsed.
    #[derive(Default)]
    struct Options {
        app: Option<PathBuf>,
        /// `--only`, as often as wanted: scenarios whose name contains any of them.
        only: Vec<String>,
        task_view: Option<Duration>,
        window: Option<String>,
        helper: HelperFlags,
        /// `--post close|<command id>`: WM_CLOSE or WM_COMMAND to the wingspan that runs.
        post: Option<String>,
        list: bool,
        repeat: Option<u32>,
        poll: Option<Duration>,
        animation: Option<Animation>,
        /// `--fresh-explorer`: restart Explorer first and after any scenario showing the overlay.
        fresh_explorer: bool,
        /// `--patience`: how many times longer to wait for outcomes.
        patience: Option<u32>,
        /// `--hold-menu`, `--hold-flyout`, `--hover-icon` or `--show-exe`.
        show: Option<(Show, Duration)>,
        /// `--submenu`, with `--hold-menu`.
        submenu: Option<String>,
        /// `--press`, with `--hold-flyout`.
        press: Option<Press>,
        /// `--attach`: what to do with the wingspan that runs already.
        attach: Option<Attach>,
        /// `--cloak-hold <hwnd>`: hide that window with the shell's cloak, then wait to be killed.
        cloak_hold: Option<isize>,
        /// `--late-call <hwnd>|drop`: one call to the shell for the gates, then the end.
        late_call: Option<String>,
        /// `--task-view-facts`: the Task View gate's diagnostic (no wingspan runs).
        facts: bool,
        fixtures: Option<PathBuf>,
        /// `--shoot`: where scenarios save pictures of every screen.
        shoot: Option<PathBuf>,
        /// Anything else, such as the test-name filters `cargo test` passes on.
        other: Vec<String>,
    }

    /// A missing value, or another flag in its place, is an error.
    fn value(
        args: &mut impl Iterator<Item = String>,
        flag: &str,
        what: &str,
    ) -> Result<String, String> {
        args.next()
            .filter(|v| !v.starts_with("--"))
            .ok_or_else(|| format!("{flag} needs {what}"))
    }

    fn parse(args: Vec<String>) -> Result<Options, String> {
        let mut options = Options::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--app" => {
                    options.app = Some(PathBuf::from(value(
                        &mut args,
                        "--app",
                        "the path to wingspan.exe",
                    )?));
                }
                "--only" => options
                    .only
                    .push(value(&mut args, "--only", "a substring")?),
                "--fixtures" => {
                    options.fixtures = Some(PathBuf::from(value(
                        &mut args,
                        "--fixtures",
                        "the folder tests/update-fixtures.sh made",
                    )?));
                }
                "--shoot" => {
                    options.shoot = Some(PathBuf::from(value(
                        &mut args,
                        "--shoot",
                        "a folder for the pictures",
                    )?));
                }
                "--colour" => {
                    let rgb = value(&mut args, "--colour", "RRGGBB")?;
                    match u32::from_str_radix(&rgb, 16) {
                        Ok(rgb) if rgb <= 0xFF_FFFF => options.helper.colour = Some(rgb),
                        _ => return Err(format!("--colour needs RRGGBB in hex, not {rgb:?}")),
                    }
                }
                "--hang-after-ms" => {
                    let ms = value(&mut args, "--hang-after-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => options.helper.hang_after = Some(Duration::from_millis(ms)),
                        Err(_) => {
                            return Err(format!("--hang-after-ms needs milliseconds, not {ms:?}"));
                        }
                    }
                }
                "--pause-in-task-view" => {
                    let secs = value(&mut args, "--pause-in-task-view", "seconds")?;
                    let secs = secs.parse().map_err(|_| {
                        format!("--pause-in-task-view needs whole seconds, not {secs:?}")
                    })?;
                    options.task_view = Some(Duration::from_secs(secs));
                }
                "--window" => options.window = Some(value(&mut args, "--window", "a title")?),
                "--owned-by" => {
                    let hwnd = value(&mut args, "--owned-by", "a window handle")?;
                    options.helper.owned_by = Some(hwnd_value(&hwnd)?);
                }
                "--cloak-hold" => {
                    let hwnd = value(&mut args, "--cloak-hold", "a window handle")?;
                    options.cloak_hold = Some(hwnd_value(&hwnd)?);
                }
                "--late-call" => {
                    options.late_call =
                        Some(value(&mut args, "--late-call", "a window handle or drop")?);
                }
                "--post" => options.post = Some(value(&mut args, "--post", "close or an id")?),
                "--show-maximized" => options.helper.show_maximized = true,
                "--second-maximized" => options.helper.second_maximized = true,
                "--second-fixed" => options.helper.second_fixed = true,
                "--borderless" => options.helper.borderless = true,
                "--frame" => {
                    let text = value(&mut args, "--frame", "<x>,<y>,<w>,<h>")?;
                    options.helper.frame = Some(parse_frame(&text)?);
                }
                "--fullscreen-toggle" => options.helper.fullscreen_toggle = true,
                "--fullscreen-sized" => {
                    options.helper.fullscreen_toggle = true;
                    options.helper.fullscreen_sized = true;
                }
                "--self-activate" => options.helper.self_activate = true,
                "--self-close-after-ms" => {
                    let ms = value(&mut args, "--self-close-after-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => {
                            options.helper.self_close_after = Some(Duration::from_millis(ms));
                        }
                        Err(_) => {
                            return Err(format!(
                                "--self-close-after-ms needs milliseconds, not {ms:?}"
                            ));
                        }
                    }
                }
                "--menu" => options.helper.menu = true,
                "--own-caption" => options.helper.own_caption = true,
                "--scroll-bars" => {
                    let side = value(&mut args, "--scroll-bars", "left or right")?;
                    options.helper.scroll_bars = Some(match side.as_str() {
                        "left" => Side::Left,
                        "right" => Side::Right,
                        _ => {
                            return Err(format!("--scroll-bars needs left or right, not {side:?}"));
                        }
                    });
                }
                "--keep-on-screen" => options.helper.keep_on_screen = true,
                "--maximize-after-ms" => {
                    let ms = value(&mut args, "--maximize-after-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => {
                            options.helper.maximize_after = Some(Duration::from_millis(ms));
                        }
                        Err(_) => {
                            return Err(format!(
                                "--maximize-after-ms needs milliseconds, not {ms:?}"
                            ));
                        }
                    }
                }
                "--remaximize-ms" => {
                    let ms = value(&mut args, "--remaximize-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => options.helper.remaximize = Some(Duration::from_millis(ms)),
                        Err(_) => {
                            return Err(format!("--remaximize-ms needs milliseconds, not {ms:?}"));
                        }
                    }
                }
                "--slow-double-click-ms" => {
                    let ms = value(&mut args, "--slow-double-click-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => {
                            options.helper.slow_double_click = Some(Duration::from_millis(ms));
                        }
                        Err(_) => {
                            return Err(format!(
                                "--slow-double-click-ms needs milliseconds, not {ms:?}"
                            ));
                        }
                    }
                }
                "--custom-frame" => options.helper.custom_frame = true,
                "--size-step" => {
                    let px = value(&mut args, "--size-step", "pixels")?;
                    match px.parse() {
                        Ok(px) if px > 0 => options.helper.size_step = Some(px),
                        _ => return Err(format!("--size-step needs pixels above 0, not {px:?}")),
                    }
                }
                "--borderless-after-ms" => {
                    let ms = value(&mut args, "--borderless-after-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) => options.helper.borderless_after = Some(Duration::from_millis(ms)),
                        Err(_) => {
                            return Err(format!(
                                "--borderless-after-ms needs milliseconds, not {ms:?}"
                            ));
                        }
                    }
                }
                "--hit-test-ms" => {
                    let ms = value(&mut args, "--hit-test-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) if ms > 0 => {
                            options.helper.hit_test = Some(Duration::from_millis(ms));
                        }
                        _ => {
                            return Err(format!(
                                "--hit-test-ms needs milliseconds above 0, not {ms:?}"
                            ));
                        }
                    }
                }
                "--captionless" => options.helper.captionless = true,
                flag @ ("--resize-after-ms"
                | "--maximize-again-after-ms"
                | "--owned-after-ms"
                | "--second-window-after-ms") => {
                    let ms = value(&mut args, flag, "milliseconds")?;
                    let ms =
                        Some(Duration::from_millis(ms.parse().map_err(|_| {
                            format!("{flag} needs milliseconds, not {ms:?}")
                        })?));
                    match flag {
                        "--resize-after-ms" => options.helper.resize_after = ms,
                        "--maximize-again-after-ms" => options.helper.maximize_again_after = ms,
                        "--owned-after-ms" => options.helper.owned_after = ms,
                        _ => options.helper.second_after = ms,
                    }
                }
                "--busy-in" => {
                    let at = value(&mut args, "--busy-in", "restore, leave or unminimize")?;
                    options.helper.busy_in = match at.as_str() {
                        "restore" => Some(BusyIn::Restore),
                        "leave" => Some(BusyIn::Leave),
                        "unminimize" => Some(BusyIn::Unminimize),
                        _ => return Err(format!("--busy-in: not {at:?}")),
                    };
                }
                "--undo-cover" => {
                    let times = value(&mut args, "--undo-cover", "a number")?;
                    options.helper.undo_cover = times
                        .parse()
                        .map_err(|_| format!("--undo-cover needs a number, not {times:?}"))?;
                }
                "--max-work-area" => options.helper.max_work_area = true,
                "--max-size" => {
                    let px = value(&mut args, "--max-size", "pixels")?;
                    let px = px
                        .parse()
                        .map_err(|_| format!("--max-size needs pixels, not {px:?}"))?;
                    options.helper.max_size = Some(px);
                }
                "--kind" => {
                    let word = value(&mut args, "--kind", "dialog, tool or popup")?;
                    options.helper.kind = Some(Kind::parse(&word)?);
                }
                "--dpi" => {
                    let dpi = value(&mut args, "--dpi", "unaware or system")?;
                    options.helper.dpi = match dpi.as_str() {
                        "unaware" => Some(Dpi::Unaware),
                        "system" => Some(Dpi::System),
                        _ => return Err(format!("--dpi: not {dpi:?}")),
                    };
                }
                "--no-activate" => options.helper.no_activate = true,
                "--activate-after-ms" => {
                    let ms = value(&mut args, "--activate-after-ms", "milliseconds")?;
                    let ms = ms.parse().map_err(|_| {
                        format!("--activate-after-ms needs milliseconds, not {ms:?}")
                    })?;
                    options.helper.activate_after = Some(Duration::from_millis(ms));
                }
                "--popup" => options.helper.popup = true,
                "--empty" => options.helper.empty = true,
                "--list" => options.list = true,
                "--task-view-facts" => options.facts = true,
                "--fresh-explorer" => options.fresh_explorer = true,
                "--diag" => DIAG.store(true, Ordering::Relaxed),
                flag @ ("--hold-menu"
                | "--hold-flyout"
                | "--hover-icon"
                | "--show-exe"
                | "--hold-update-menu"
                | "--hold-update-flyout"
                | "--theme-switch"
                | "--high-contrast") => {
                    let what = match flag {
                        "--hold-menu" => Show::Menu,
                        "--hold-flyout" => Show::Flyout(None),
                        "--hover-icon" => Show::Tooltip,
                        "--hold-update-menu" => Show::UpdateMenu,
                        "--hold-update-flyout" => Show::UpdateFlyout,
                        "--theme-switch" => Show::ThemeSwitch,
                        "--high-contrast" => Show::HighContrast,
                        _ => Show::ExeIcon,
                    };
                    let secs = value(&mut args, flag, "seconds")?;
                    let secs = secs
                        .parse()
                        .map_err(|_| format!("{flag} needs whole seconds, not {secs:?}"))?;
                    options.show = Some((what, Duration::from_secs(secs)));
                }
                "--submenu" => {
                    let name = value(&mut args, "--submenu", "animation, excluded or updates")?;
                    if !matches!(name.as_str(), "animation" | "excluded" | "updates") {
                        return Err(format!(
                            "--submenu needs animation, excluded or updates, not {name:?}"
                        ));
                    }
                    options.submenu = Some(name);
                }
                "--press" => {
                    let name = value(&mut args, "--press", "excluded or start-at-login")?;
                    options.press = Some(match name.as_str() {
                        "excluded" => Press::Excluded,
                        "start-at-login" => Press::StartAtLogin,
                        _ => {
                            return Err(format!(
                                "--press needs excluded or start-at-login, not {name:?}"
                            ));
                        }
                    });
                }
                "--attach" => {
                    let action = value(
                        &mut args,
                        "--attach",
                        "maximize, answer-yes or start-at-login",
                    )?;
                    options.attach = Some(match action.as_str() {
                        "maximize" => Attach::Maximize,
                        "answer-yes" => Attach::AnswerYes,
                        "start-at-login" => Attach::StartAtLogin,
                        _ => {
                            return Err(format!(
                                "--attach needs maximize, answer-yes or start-at-login, not {action:?}"
                            ));
                        }
                    });
                }
                "--repeat" => {
                    let n = value(&mut args, "--repeat", "a count")?;
                    match n.parse() {
                        Ok(n) if n > 0 => options.repeat = Some(n),
                        _ => return Err(format!("--repeat needs a count above 0, not {n:?}")),
                    }
                }
                "--animation" => {
                    let word = value(&mut args, "--animation", "off, slide or mac")?;
                    options.animation = Some(match word.as_str() {
                        "off" => Animation::Off,
                        "slide" => Animation::Slide,
                        "mac" => Animation::Mac,
                        _ => {
                            return Err(format!(
                                "--animation needs off, slide or mac, not {word:?}"
                            ));
                        }
                    });
                }
                "--patience" => {
                    let n = value(&mut args, "--patience", "a factor")?;
                    match n.parse() {
                        Ok(n) if n > 0 => options.patience = Some(n),
                        _ => {
                            return Err(format!(
                                "--patience needs a whole number above 0, not {n:?}"
                            ));
                        }
                    }
                }
                "--poll-ms" => {
                    let ms = value(&mut args, "--poll-ms", "milliseconds")?;
                    match ms.parse() {
                        Ok(ms) if ms > 0 => options.poll = Some(Duration::from_millis(ms)),
                        _ => {
                            return Err(format!(
                                "--poll-ms needs milliseconds above 0, not {ms:?}"
                            ));
                        }
                    }
                }
                _ => options.other.push(arg),
            }
        }
        Ok(options)
    }

    pub fn main() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|a| a == "--probe-taskbar") {
            return crate::probe_taskbar::run(&args[1..]);
        }
        if args.is_empty() {
            println!("e2e: no --app given; nothing to run");
            println!("{USAGE}");
            return 0;
        }
        let options = match parse(args) {
            Ok(options) => options,
            Err(e) => {
                println!("e2e: {e}");
                println!("{USAGE}");
                return 1;
            }
        };
        if let Some(title) = &options.window {
            return host_window(title, &options.helper);
        }
        if let Some(hwnd) = options.cloak_hold {
            return cloak_hold(hwnd);
        }
        if let Some(what) = &options.late_call {
            return late_call(what);
        }
        if let Some(what) = &options.post {
            return post_to_wingspan(what);
        }
        if options.list {
            for (name, _) in SCENARIOS {
                println!("{name}");
            }
            return 0;
        }
        if let Some(action) = options.attach {
            record_panics();
            if let Some(poll) = options.poll {
                set_poll_interval(poll);
            }
            if let Some(patience) = options.patience {
                set_patience(patience);
            }
            // No reset: the wingspan, the user's folders and the `Run` value are the real ones.
            return match guarded(|| attach(action)) {
                Ok(()) => {
                    println!("e2e: attached: {action:?} done");
                    0
                }
                Err(e) => {
                    println!("e2e: attached: {action:?}: {e}");
                    1
                }
            };
        }
        if options.facts {
            record_panics();
            // It only logs what it sees; whatever happens, it passes.
            let outcome = guarded(|| {
                reset();
                task_view_facts();
                Ok(())
            });
            if let Err(e) = outcome.and(guarded(|| {
                reset();
                Ok(())
            })) {
                println!("e2e: facts: {e}");
            }
            println!("e2e: facts done");
            return 0;
        }
        // The gates test Windows, not wingspan: run by name, they need no wingspan.exe.
        let gates_only = !options.only.is_empty() && {
            let mut chosen = SCENARIOS
                .iter()
                .filter(|(name, _)| picked(name, &options.only))
                .peekable();
            chosen.peek().is_some() && chosen.all(|(name, _)| is_gate(name))
        };
        let app = match options.app {
            Some(app) => app,
            None if gates_only => PathBuf::new(),
            None => {
                if !options.only.is_empty()
                    || options.task_view.is_some()
                    || options.repeat.is_some()
                    || options.poll.is_some()
                    || options.animation.is_some()
                    || options.fresh_explorer
                    || options.patience.is_some()
                    || options.show.is_some()
                    || options.fixtures.is_some()
                    || options.shoot.is_some()
                {
                    println!("e2e: no --app given");
                    println!("{USAGE}");
                    return 1;
                }
                // Only arguments `cargo test` passed along: nothing was asked of us.
                println!("e2e: no --app given; nothing to run");
                return 0;
            }
        };
        if !options.other.is_empty() {
            println!("e2e: unknown arguments {:?}", options.other);
            println!("{USAGE}");
            return 1;
        }
        if !gates_only && !app.is_file() {
            println!("e2e: --app {}: no such file", app.display());
            return 1;
        }
        if let Some(fixtures) = &options.fixtures
            && !fixtures.is_dir()
        {
            println!("e2e: --fixtures {}: no such folder", fixtures.display());
            return 1;
        }
        let ctx = Ctx {
            app,
            task_view: options.task_view,
            fixtures: options.fixtures,
        };
        record_panics();
        set_shots(options.shoot);
        if let Some(poll) = options.poll {
            set_poll_interval(poll);
        }
        if let Some(patience) = options.patience {
            set_patience(patience);
            println!("e2e: patience {patience}: waits for outcomes are {patience} times as long");
        }
        if let Some(animation) = options.animation {
            *ANIMATION.lock().unwrap_or_else(PoisonError::into_inner) = animation;
            println!("e2e: animation = {animation:?} for scenarios with the driver's settings");
        }
        if let Err(e) = empty_scratch() {
            println!("e2e: {e}");
            return 1;
        }
        if let Some((what, hold)) = options.show {
            let what = match what {
                Show::Flyout(_) => Show::Flyout(options.press),
                other => other,
            };
            let outcome = guarded(|| {
                reset();
                show(&ctx, what, hold, options.submenu.as_deref())
            });
            let cleanup = guarded(after_scenario);
            return match outcome.and(cleanup) {
                Ok(()) => {
                    println!("e2e: shown");
                    0
                }
                Err(e) => {
                    println!("e2e: {e}");
                    1
                }
            };
        }
        let rounds = options.repeat.unwrap_or(1);

        let only = options.only;
        let chosen: Vec<_> = SCENARIOS
            .iter()
            .filter(|(name, _)| picked(name, &only))
            .collect();
        let gates_skipped = SCENARIOS
            .iter()
            .filter(|(name, _)| {
                is_gate(name) && (only.is_empty() || only.iter().any(|o| name.contains(o.as_str())))
            })
            .count()
            - chosen.iter().filter(|(name, _)| is_gate(name)).count();
        if gates_skipped > 0 {
            println!(
                "e2e: {gates_skipped} gate_ scenarios skipped (they test Windows; --only gate_ runs them)"
            );
        }
        if chosen.is_empty() {
            println!("e2e: no scenario name contains any of {only:?}");
            return 1;
        }
        let (mut passed, mut failed) = (0usize, 0usize);
        let total = rounds as usize * chosen.len();
        // `--fresh-explorer`: before the first scenario, then after any that showed the overlay.
        let mut restart = options.fresh_explorer;
        'rounds: for round in 1..=rounds {
            for &&(name, scenario) in &chosen {
                let name = if rounds > 1 {
                    format!("{name} [{round}/{rounds}]")
                } else {
                    name.to_owned()
                };
                if restart {
                    fresh_explorer();
                } else if options.fresh_explorer {
                    note("fresh Explorer: kept (no overlay shown since the last restart)");
                }
                let started = STARTED.load(Ordering::Relaxed);
                let ran = on_fresh_thread(|| run_one(&ctx, &name, scenario));
                restart = options.fresh_explorer && overlay_shown_since(started);
                match ran {
                    Ran::Passed => passed += 1,
                    Ran::Failed => failed += 1,
                    Ran::ShellRestarted => {
                        failed += 1;
                        // Later scenarios would only fail on the broken shell, hiding this one.
                        println!(
                            "e2e: stopping: explorer.exe restarted; {} scenarios not run",
                            total - passed - failed
                        );
                        break 'rounds;
                    }
                    Ran::Stopped => {
                        failed += 1;
                        // Later scenarios would only fail on that window, hiding this one.
                        println!(
                            "e2e: stopping: a window that is not a test window came to the front; {} scenarios not run",
                            total - passed - failed
                        );
                        break 'rounds;
                    }
                }
            }
        }
        if chosen.iter().any(|(name, _)| is_gate(name)) {
            sweep_gate_cloaks();
        }
        println!("e2e: {passed} passed, {failed} failed");
        failed as i32
    }

    /// A window handle as printed (`0x…`) or in decimal.
    pub fn hwnd_value(text: &str) -> Result<isize, String> {
        let parsed = match text.strip_prefix("0x") {
            Some(hex) => isize::from_str_radix(hex, 16),
            None => text.parse(),
        };
        parsed.map_err(|_| format!("not a window handle: {text:?}"))
    }

    /// An earlier run's folders would mix with this run's: the error names each file still in use.
    pub fn empty_scratch() -> Result<(), String> {
        let folder = scratch();
        let mut error = None;
        // A file only just let go of (an exe Windows still scans) can go a moment later.
        let emptied = wait_until(TIMEOUT, || match fs::remove_dir_all(&folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                error = Some(e);
                false
            }
            _ => true,
        });
        if emptied {
            return Ok(());
        }
        let mut in_use = Vec::new();
        delete_files(&folder, &mut in_use);
        Err(format!(
            "cannot empty the scratch folder {}: {}; files in use: [{}]",
            folder.display(),
            error.map_or_else(String::new, |e| e.to_string()),
            in_use.join(", ")
        ))
    }

    /// Deletes every file under `folder`; adds each one that stays, with why, to `left`.
    fn delete_files(folder: &Path, left: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                delete_files(&path, left);
            } else if let Err(e) = fs::remove_file(&path) {
                left.push(format!("{} ({e})", path.display()));
            }
        }
    }

    /// Also checks a log [`App::launch_here`] replaced in the same folders.
    fn overlay_shown_since(started: u32) -> bool {
        let replaced = OVERLAY_IN_REPLACED_LOG.swap(false, Ordering::Relaxed);
        replaced
            || (started + 1..=STARTED.load(Ordering::Relaxed)).any(|run| {
                let temp = scratch().join(format!("app-{run}")).join("temp");
                log_shows_overlay(&wingspan::log::path_in(&temp))
            })
    }

    /// `anim: asked` and `anim: slide` count too: an overlay can show before `shown`, or without it if killed; so does the overview's.
    fn log_shows_overlay(path: &Path) -> bool {
        fs::read_to_string(path).is_ok_and(|text| {
            text.lines().any(|line| {
                let line = line.trim_start();
                let msg = line.split_once(' ').map_or(line, |(_, msg)| msg);
                msg.starts_with("anim: shown ")
                    || msg.starts_with("anim: asked ")
                    || msg.starts_with("anim: slide ")
                    || msg.starts_with("overview: open ")
            })
        })
    }

    /// A log [`App::launch_here`] deleted said the overlay was shown.
    static OVERLAY_IN_REPLACED_LOG: AtomicBool = AtomicBool::new(false);
    /// `--diag`: every scenario notes wingspan's chord, open, close and hook lines, passed or not.
    static DIAG: AtomicBool = AtomicBool::new(false);

    /// In the GPU-less VM a shown overlay leaves Explorer burning CPU on each switch until restart.
    fn fresh_explorer() {
        let mut back = None;
        let restarted = guarded(|| {
            back = Some(restart_shell()?);
            Ok(())
        });
        match (restarted, back) {
            (Ok(()), Some(back)) => note(format!("fresh Explorer: {back}")),
            (Err(e), _) => note(format!("fresh Explorer: {e}")),
            (Ok(()), None) => {}
        }
    }

    /// How one scenario went.
    enum Ran {
        Passed,
        Failed,
        /// It failed, and Explorer restarted while it ran.
        ShellRestarted,
        /// It failed through [`stop_the_run`].
        Stopped,
    }

    /// Set by [`stop_the_run`] during a scenario.
    static STOP_THE_RUN: AtomicBool = AtomicBool::new(false);

    /// `reason`, and the run stops after this scenario: what it left would fail every later one.
    pub fn stop_the_run(reason: String) -> String {
        STOP_THE_RUN.store(true, Ordering::Relaxed);
        reason
    }

    /// Runs one scenario between two resets and prints its line.
    fn run_one(ctx: &Ctx, name: &str, scenario: Scenario) -> Ran {
        let shell = shell_at_start();
        SHELL_RESTART_EXPECTED.store(false, Ordering::Relaxed);
        STOP_THE_RUN.store(false, Ordering::Relaxed);
        // From here on the log is that of the wingspan this scenario starts.
        *FOLDERS.lock().unwrap_or_else(PoisonError::into_inner) = None;
        set_update_url(None);
        set_no_fill_hook(false);
        set_fill_hook_lost(false);
        set_fill_hook_fail_sets(0);
        set_die_after_cloak(None);
        set_no_answer(None);
        set_no_keeper(false);
        set_no_keys_hook(false);
        set_keys_hook_lost(false);
        set_no_task_view(false);
        set_scenario(name);
        let outcome = guarded(|| {
            reset();
            scenario(ctx)
        });
        let held = release_held_input();
        let restarted = shell_restarted(shell);
        let shell_restarted = restarted.is_some();
        if shell_restarted || outcome.is_err() {
            // What wingspan did last, for finding out what went wrong (or what Explorer choked on).
            for line in log_tail(20) {
                note(format!("log: {line}"));
            }
        }
        if DIAG.load(Ordering::Relaxed) {
            const SAID: [&str; 6] = [
                "overview: asked ",
                "overview: open ",
                "overview: close by=",
                "overview: close took ",
                "overview: swept ",
                "keys: ",
            ];
            for line in log_text()
                .lines()
                .filter(|l| SAID.iter().any(|w| l.contains(w)))
            {
                note(format!("diag: {line}"));
            }
        }
        let cleanup = guarded(after_scenario);

        let mut problems = Vec::new();
        if let Err(reason) = outcome {
            problems.push(reason);
        }
        if !held.is_empty() {
            problems.push(format!("left held down: {}", held.join(", ")));
        }
        if let Some(restarted) = restarted {
            problems.push(restarted);
        }
        if let Err(reason) = cleanup {
            problems.push(format!("cleanup: {reason}"));
        }
        if problems.is_empty() {
            println!("PASS {name}");
            Ran::Passed
        } else {
            println!("FAIL {name}: {}", problems.join("; "));
            if shell_restarted {
                Ran::ShellRestarted
            } else if STOP_THE_RUN.load(Ordering::Relaxed) {
                Ran::Stopped
            } else {
                Ran::Failed
            }
        }
    }

    /// `reset`, failing on what a passing scenario cannot have left behind.
    fn after_scenario() -> Result<(), String> {
        let left = reset();
        let mut problems = Vec::new();
        if left.wingspan {
            problems.push("had to stop a wingspan that was still running".to_owned());
        }
        if left.marked > 0 {
            problems.push(format!(
                "had to remove {} desktops carrying the wingspan marker",
                left.marked
            ));
        }
        if left.start_menu {
            problems.push("had to close the Start menu".to_owned());
        }
        if left.task_view {
            problems.push("had to close Task View".to_owned());
        }
        if let Some(value) = left.run_value {
            problems.push(format!("had to remove the `wingspan` Run value {value:?}"));
        }
        if let Some(what) = left.appbar {
            problems.push(format!("had to clear an appbar: {what}"));
        }
        if let Some(what) = left.taskbar {
            problems.push(format!("had to put the taskbar back: {what}"));
        }
        if left.cloaked > 0 {
            problems.push(format!(
                "had to show {} test windows the shell's cloak still hid",
                left.cloaked
            ));
        }
        if let Some(panic) = log_lines().into_iter().find(|l| l.starts_with("panic:")) {
            problems.push(format!("wingspan logged {panic:?}"));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// The shell's explorer.exe: the process that owns the taskbar.
    pub fn shell_pid() -> Option<u32> {
        // SAFETY: plain query with a static class name.
        unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }
            .ok()
            .map(window_pid)
    }

    /// After waiting a while for a shell that is just restarting.
    fn shell_at_start() -> Option<u32> {
        let mut shell = None;
        wait_until(READY_TIMEOUT, || {
            shell = shell_pid();
            shell.is_some()
        });
        shell
    }

    /// Set by a scenario that restarts Explorer on purpose.
    static SHELL_RESTART_EXPECTED: AtomicBool = AtomicBool::new(false);

    /// Tells the watchdog that this scenario restarts Explorer on purpose.
    pub fn expect_shell_restart() {
        SHELL_RESTART_EXPECTED.store(true, Ordering::Relaxed);
    }

    /// A complaint if explorer.exe changed since the scenario began (it crashed), or no taskbar.
    fn shell_restarted(at_start: Option<u32>) -> Option<String> {
        let now = shell_pid();
        (!SHELL_RESTART_EXPECTED.load(Ordering::Relaxed) && (now.is_none() || now != at_start))
            .then(|| {
                format!("explorer.exe restarted during this scenario (shell pid {at_start:?}, now {now:?})")
            })
    }

    static PANIC: Mutex<Option<String>> = Mutex::new(None);

    /// Keeps the last panic's message and place instead of printing it.
    pub fn record_panics() {
        panic::set_hook(Box::new(|info| {
            let message = info
                .payload()
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                .unwrap_or("(no message)");
            let at = info
                .location()
                .map(|l| format!(" (at {}:{})", l.file(), l.line()))
                .unwrap_or_default();
            *PANIC.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!("{message}{at}"));
        }));
    }

    /// Runs `f`, turning a panic into an error.
    pub fn guarded(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        panic::catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
            let message = PANIC.lock().unwrap_or_else(PoisonError::into_inner).take();
            Err(message.unwrap_or_else(|| "panicked".to_owned()))
        })
    }

    /// An indented line of extra detail under the scenario being run.
    pub fn note(text: impl AsRef<str>) {
        println!("  {}", text.as_ref());
    }

    /// Waits up to `timeout` for the process to end.
    pub fn wait_for_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle belongs to `child`, which outlives the call.
        unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), millis) };
        child.try_wait().ok().flatten()
    }

    /// Whether a process with this id still runs.
    pub fn process_alive(pid: u32) -> bool {
        // SAFETY: the handle is closed before returning.
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
                return false;
            };
            let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
            let _ = CloseHandle(process);
            alive
        }
    }

    /// From `tasklist`, minus ended processes (one stays listed while a handle to it is open).
    pub fn running_wingspans() -> Result<Vec<u32>, String> {
        let listed = Command::new("tasklist")
            .args(["/fi", "imagename eq wingspan.exe", "/fo", "csv", "/nh"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("tasklist: {e}"))?;
        ensure!(
            listed.status.success(),
            "tasklist: {}; {}",
            listed.status,
            String::from_utf8_lossy(&listed.stdout)
        );
        // After the list: a keeper started meanwhile has logged its pid by now.
        let keepers = keeper_pids();
        // `"wingspan.exe","1234","Console","1","10,000 K"` per process; one other line for none.
        Ok(String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split(',').map(|f| f.trim().trim_matches('"'));
                let name = fields.next()?;
                let pid = fields.next()?.parse().ok()?;
                name.eq_ignore_ascii_case("wingspan.exe").then_some(pid)
            })
            .filter(|&pid| process_alive(pid) && !keepers.contains(&pid))
            .collect())
    }

    /// Keepers the scenario's wingspans logged (`keeper: started (pid N)`), gathered before a log goes.
    static KEEPERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    /// Every keeper logged so far this scenario, the current log's included.
    pub fn keeper_pids() -> Vec<u32> {
        let mut known = KEEPERS.lock().unwrap_or_else(PoisonError::into_inner);
        for pid in log_lines()
            .iter()
            .filter_map(|l| l.strip_prefix("keeper: started (pid "))
            .filter_map(|rest| rest.strip_suffix(')')?.parse().ok())
        {
            if !known.contains(&pid) {
                known.push(pid);
            }
        }
        known.clone()
    }

    /// After `reset` ended them: the next scenario's pids are its own.
    pub fn forget_keepers() {
        KEEPERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Waits for a process to end, killing it if it has not after `timeout`.
    pub fn end_process(pid: u32, timeout: Duration) {
        let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the handle is closed before returning.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) {
                if WaitForSingleObject(process, millis) == WAIT_TIMEOUT {
                    let _ = TerminateProcess(process, 1);
                    WaitForSingleObject(process, millis);
                }
                let _ = CloseHandle(process);
            }
        }
    }

    /// For a wingspan run as administrator: only a copy of the driver run so can post to it.
    fn post_to_wingspan(what: &str) -> i32 {
        let (message, id) = match what {
            "close" => (WM_CLOSE, 0),
            id => match id.parse::<u16>() {
                Ok(id) => (WM_COMMAND, id),
                Err(_) => {
                    println!("e2e: --post needs close or a command id, not {what:?}");
                    return 1;
                }
            },
        };
        let Some(window) = app_window() else {
            println!("e2e: --post: no wingspan runs");
            return 1;
        };
        // SAFETY: posting to wingspan's window; no pointers.
        match unsafe { PostMessageW(window, message, WPARAM(usize::from(id)), LPARAM(0)) } {
            Ok(()) => 0,
            Err(e) => {
                println!("e2e: --post {what}: {e}");
                1
            }
        }
    }

    /// wingspan's hidden window (class and title `wingspan`), if one runs.
    pub fn app_window() -> Option<HWND> {
        // SAFETY: plain query with static strings.
        unsafe { FindWindowW(w!("wingspan"), w!("wingspan")) }.ok()
    }

    /// `%TEMP%\wingspan-e2e`: each wingspan's folders and renamed driver copies; emptied at start.
    pub fn scratch() -> PathBuf {
        std::env::temp_dir().join("wingspan-e2e")
    }

    /// The private folders of the wingspan the current scenario started.
    struct Folders {
        appdata: PathBuf,
        local: PathBuf,
        temp: PathBuf,
    }

    /// The current scenario's wingspan folders; none until it starts one.
    static FOLDERS: Mutex<Option<Folders>> = Mutex::new(None);

    /// Wingspans started so far, for their folder names (`app-<n>`).
    static STARTED: AtomicU32 = AtomicU32::new(0);

    /// The log of the wingspan the current scenario started, if any.
    pub fn app_log() -> Option<PathBuf> {
        FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|f| wingspan::log::path_in(&f.temp))
    }

    /// The `LOCALAPPDATA` (home of the installed copy) of the scenario's wingspan, if any.
    pub fn app_local() -> Option<PathBuf> {
        FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|f| f.local.clone())
    }

    /// Writes the settings file first if `settings` is given (none: a first run); returns its path.
    pub fn fresh_folders(settings: Option<&str>) -> PathBuf {
        let run = STARTED.fetch_add(1, Ordering::Relaxed) + 1;
        let root = scratch().join(format!("app-{run}"));
        let (appdata, local, temp) = (
            root.join("appdata"),
            root.join("localappdata"),
            root.join("temp"),
        );
        for folder in [&appdata, &local, &temp] {
            fs::create_dir_all(folder)
                .unwrap_or_else(|e| panic!("create {}: {e}", folder.display()));
        }
        let settings_file = wingspan::settings::path_under(&appdata);
        if let Some(text) = settings {
            if let Some(folder) = settings_file.parent() {
                fs::create_dir_all(folder)
                    .unwrap_or_else(|e| panic!("create {}: {e}", folder.display()));
            }
            fs::write(&settings_file, text)
                .unwrap_or_else(|e| panic!("write {}: {e}", settings_file.display()));
        }
        *FOLDERS.lock().unwrap_or_else(PoisonError::into_inner) = Some(Folders {
            appdata,
            local,
            temp,
        });
        settings_file
    }

    /// For `--attach`: the user's real folders, as the wingspan started at sign-in has them.
    pub fn real_folders() {
        let var = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or_else(|| panic!("{name} is not set"))
        };
        *FOLDERS.lock().unwrap_or_else(PoisonError::into_inner) = Some(Folders {
            appdata: var("APPDATA"),
            local: var("LOCALAPPDATA"),
            temp: var("TEMP"),
        });
    }

    /// The animation of the driver's settings (`--animation`).
    static ANIMATION: Mutex<Animation> = Mutex::new(Animation::Off);

    /// `check_for_updates = false`: a newer release's toast would stay up for later scenarios.
    pub fn defaults() -> Settings {
        Settings {
            animation: *ANIMATION.lock().unwrap_or_else(PoisonError::into_inner),
            check_for_updates: false,
            ..Settings::default()
        }
    }

    /// [`defaults`] as wingspan writes them, for a scenario that writes no settings of its own.
    pub fn default_settings() -> String {
        wingspan::settings::render(&defaults())
    }

    /// [`defaults`] with `animation = off`, for a scenario built on the instant switch.
    pub fn instant_settings() -> String {
        wingspan::settings::render(&Settings {
            animation: Animation::Off,
            ..defaults()
        })
    }

    /// [`defaults`] with `animation = slide`: the title bar slides, and M8's enter draws no overlay.
    pub fn slide_settings() -> String {
        wingspan::settings::render(&Settings {
            animation: Animation::Slide,
            ..defaults()
        })
    }

    /// Given as `WINGSPAN_UPDATE_URL` to the wingspans the scenario starts ([`set_update_url`]).
    static UPDATE_URL: Mutex<Option<String>> = Mutex::new(None);

    /// Until the scenario ends; only a test build reads it (see `scenarios_update`).
    pub fn set_update_url(url: Option<String>) {
        *UPDATE_URL.lock().unwrap_or_else(PoisonError::into_inner) = url;
    }

    /// Gives `WINGSPAN_TEST_NO_FILL_HOOK=1` to the wingspans the scenario starts ([`set_no_fill_hook`]).
    static NO_FILL_HOOK: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: wingspan starts as if its mouse hook could not be set.
    pub fn set_no_fill_hook(on: bool) {
        NO_FILL_HOOK.store(on, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_FILL_HOOK_LOST=1` to the wingspans the scenario starts.
    static FILL_HOOK_LOST: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: Windows removes wingspan's mouse hook right after it is set.
    pub fn set_fill_hook_lost(on: bool) {
        FILL_HOOK_LOST.store(on, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_FILL_HOOK_FAIL_SETS=N` to the wingspans the scenario starts (0: none).
    static FILL_HOOK_FAIL_SETS: AtomicU32 = AtomicU32::new(0);

    /// Until the scenario ends: the first `n` re-sets of wingspan's mouse hook fail.
    pub fn set_fill_hook_fail_sets(n: u32) {
        FILL_HOOK_FAIL_SETS.store(n, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_DIE_AFTER_CLOAK=<n>` to the wingspans the scenario starts (0: none).
    static DIE_AFTER_CLOAK: AtomicU32 = AtomicU32::new(0);

    /// Until the scenario ends: wingspan aborts right after its `n`-th hide by the shell's cloak.
    pub fn set_die_after_cloak(n: Option<u32>) {
        DIE_AFTER_CLOAK.store(n.unwrap_or(0), Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_NO_ANSWER=<n>` to the wingspans the scenario starts (0: none).
    static NO_ANSWER_AT: AtomicU32 = AtomicU32::new(0);

    /// Until the scenario ends: wingspan's `n`-th hide is not made, and counts as not answered by Explorer.
    pub fn set_no_answer(n: Option<u32>) {
        NO_ANSWER_AT.store(n.unwrap_or(0), Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_NO_KEEPER=1` to the wingspans the scenario starts ([`set_no_keeper`]).
    static NO_KEEPER: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: wingspan starts no keeper (the journal's own scenarios).
    pub fn set_no_keeper(on: bool) {
        NO_KEEPER.store(on, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_NO_KEYS_HOOK=1` to the wingspans the scenario starts ([`set_no_keys_hook`]).
    static NO_KEYS_HOOK: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: wingspan starts as if its keyboard hook could not be set.
    pub fn set_no_keys_hook(on: bool) {
        NO_KEYS_HOOK.store(on, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_NO_TASK_VIEW=1` to the wingspans the scenario starts ([`set_no_task_view`]).
    static NO_TASK_VIEW: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: wingspan leaves native Task View alone.
    pub fn set_no_task_view(on: bool) {
        NO_TASK_VIEW.store(on, Ordering::Relaxed);
    }

    /// Gives `WINGSPAN_TEST_KEYS_HOOK_LOST=1` to the wingspans the scenario starts.
    static KEYS_HOOK_LOST: AtomicBool = AtomicBool::new(false);

    /// Until the scenario ends: Windows removes wingspan's keyboard hook right after it is set.
    pub fn set_keys_hook_lost(on: bool) {
        KEYS_HOOK_LOST.store(on, Ordering::Relaxed);
    }

    /// No console handles: a copy outliving the driver would hold the VM job's output open.
    pub fn launch(path: &Path) -> std::io::Result<Child> {
        launch_args(path, &[])
    }

    /// [`launch`], passing `args`.
    pub fn launch_args(path: &Path, args: &[&str]) -> std::io::Result<Child> {
        let mut command = Command::new(path);
        command.args(args);
        if let Some(f) = FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            // TMP as well, so Windows' own temp folder agrees with TEMP.
            command
                .env("APPDATA", &f.appdata)
                .env("LOCALAPPDATA", &f.local)
                .env("TEMP", &f.temp)
                .env("TMP", &f.temp);
        }
        match UPDATE_URL
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
        {
            Some(url) => command.env("WINGSPAN_UPDATE_URL", url),
            None => command.env_remove("WINGSPAN_UPDATE_URL"),
        };
        if NO_FILL_HOOK.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_NO_FILL_HOOK", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_NO_FILL_HOOK");
        }
        if FILL_HOOK_LOST.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_FILL_HOOK_LOST", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_FILL_HOOK_LOST");
        }
        match FILL_HOOK_FAIL_SETS.load(Ordering::Relaxed) {
            0 => command.env_remove("WINGSPAN_TEST_FILL_HOOK_FAIL_SETS"),
            n => command.env("WINGSPAN_TEST_FILL_HOOK_FAIL_SETS", n.to_string()),
        };
        match DIE_AFTER_CLOAK.load(Ordering::Relaxed) {
            0 => command.env_remove("WINGSPAN_TEST_DIE_AFTER_CLOAK"),
            n => command.env("WINGSPAN_TEST_DIE_AFTER_CLOAK", n.to_string()),
        };
        match NO_ANSWER_AT.load(Ordering::Relaxed) {
            0 => command.env_remove("WINGSPAN_TEST_NO_ANSWER"),
            n => command.env("WINGSPAN_TEST_NO_ANSWER", n.to_string()),
        };
        if NO_KEEPER.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_NO_KEEPER", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_NO_KEEPER");
        }
        if NO_KEYS_HOOK.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_NO_KEYS_HOOK", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_NO_KEYS_HOOK");
        }
        if KEYS_HOOK_LOST.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_KEYS_HOOK_LOST", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_KEYS_HOOK_LOST");
        }
        if NO_TASK_VIEW.load(Ordering::Relaxed) {
            command.env("WINGSPAN_TEST_NO_TASK_VIEW", "1");
        } else {
            command.env_remove("WINGSPAN_TEST_NO_TASK_VIEW");
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    /// wingspan reads a written file 2 to 4 s later (`wingspan::settings::Reload`), plus emulation.
    pub const RELOAD_TIMEOUT: Duration = Duration::from_secs(8);

    /// Copying the exe can wait for Windows to scan the new file (13 s under load in the VM).
    pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(30);

    /// Download, swap, `RUNS_WITHIN`, rule 8, `READY_WITHIN` or roll-back, then a 10 to 20 s exit.
    pub const UPDATE_HANDOVER_TIMEOUT: Duration = Duration::from_secs(150);

    /// The copy a started wingspan handed over to ([`App::follow_handover`]); killed on drop.
    struct Adopted {
        pid: u32,
        process: HANDLE,
    }

    impl Adopted {
        fn ended_within(&self, timeout: Duration) -> bool {
            let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: a process handle this owns.
            unsafe { WaitForSingleObject(self.process, millis) != WAIT_TIMEOUT }
        }
    }

    impl Drop for Adopted {
        fn drop(&mut self) {
            // SAFETY: a process handle this owns, closed last.
            unsafe {
                if WaitForSingleObject(self.process, 0) == WAIT_TIMEOUT {
                    let _ = TerminateProcess(self.process, 1);
                    WaitForSingleObject(self.process, 5000);
                }
                let _ = CloseHandle(self.process);
            }
        }
    }

    /// A running wingspan.exe. Killed on drop unless it already ended.
    pub struct App {
        child: Child,
        settings: PathBuf,
        /// The copy it handed over to, once followed: from then on, the wingspan this stands for.
        adopted: Option<Adopted>,
    }

    impl App {
        /// Fresh private folders and the default settings file; waits for `ready:`.
        pub fn start(path: &Path) -> App {
            App::start_with(path, Some(&default_settings()))
        }

        /// Fresh `APPDATA`, `LOCALAPPDATA` and `TEMP`; settings only if given (`None`: first run).
        pub fn start_with(path: &Path, settings: Option<&str>) -> App {
            fresh_folders(settings);
            let mut app = App::launch_here(path, &[]);
            app.ready();
            app
        }

        /// For a scenario in which the desktop API cannot answer: waits for `idle:` instead.
        pub fn start_idle(path: &Path) -> App {
            fresh_folders(Some(&default_settings()));
            let mut app = App::launch_here(path, &[]);
            let lines = app.settled();
            if let Some(ready) = lines.iter().find(|l| l.starts_with("ready:")) {
                panic!("wingspan started ready, not idle: {ready}");
            }
            app
        }

        /// In the last wingspan's folders (settings kept, log cleared); waits for `ready:`.
        pub fn start_again(path: &Path) -> App {
            App::start_again_args(path, &[])
        }

        /// [`App::start_again`], passing `args`.
        pub fn start_again_args(path: &Path, args: &[&str]) -> App {
            if app_log().is_none() {
                panic!("start again: no wingspan was started before");
            }
            let mut app = App::launch_here(path, args);
            app.ready();
            app
        }

        /// Deletes an earlier log there, so its `ready:` is never taken for the new one's; no wait.
        pub fn launch_here(path: &Path, args: &[&str]) -> App {
            let appdata = FOLDERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|f| f.appdata.clone())
                .unwrap_or_else(|| panic!("start: no folders made for wingspan"));
            if let Some(log) = app_log() {
                // Its keepers stay known after the log goes: `reset` ends any still running.
                keeper_pids();
                if log_shows_overlay(&log) {
                    OVERLAY_IN_REPLACED_LOG.store(true, Ordering::Relaxed);
                }
                match fs::remove_file(&log) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        panic!("start: delete the old log {}: {e}", log.display())
                    }
                    _ => {}
                }
            }
            let child =
                launch_args(path, args).unwrap_or_else(|e| panic!("start {}: {e}", path.display()));
            App {
                child,
                settings: wingspan::settings::path_under(&appdata),
                adopted: None,
            }
        }

        /// Waits for `ready:` and the tray's line; panics if it says `idle:`, ends, or is late; returns the log then.
        pub fn ready(&mut self) -> Vec<String> {
            let lines = self.settled();
            if let Some(idle) = lines.iter().find(|l| l.starts_with("idle:")) {
                panic!("wingspan started idle: {idle}");
            }
            // A busy Explorer takes seconds over the icon, and many scenarios use it.
            let tray = |l: &String| {
                l.starts_with("tray: installed") || l.starts_with("tray: not installed")
            };
            if !wait_until(READY_TIMEOUT, || log_lines().iter().any(tray)) {
                panic!(
                    "ready, but no tray line within {:?}; log: {:?}",
                    patient(READY_TIMEOUT),
                    log_lines()
                );
            }
            log_lines()
        }

        /// Waits for `ready:` or `idle:`; panics if it ended or logged neither in time. Asked about old desktops, it continues.
        fn settled(&mut self) -> Vec<String> {
            let settled = wait_until(READY_TIMEOUT, || {
                crate::scenarios_life::continue_if_asked(self.pid());
                !self.is_running()
                    || log_lines()
                        .iter()
                        .any(|l| l.starts_with("ready:") || l.starts_with("idle:"))
            });
            let lines = log_lines();
            if !self.is_running() {
                panic!("wingspan exited before it was ready; log: {lines:?}");
            }
            if !settled {
                panic!(
                    "no ready line within {:?}; log: {lines:?}",
                    patient(READY_TIMEOUT)
                );
            }
            lines
        }

        /// [`App::follow`] for the copy the log names, which must run from the installed place.
        pub fn follow_handover(&mut self) -> Result<Vec<String>, String> {
            let installed = app_local()
                .map(|local| wingspan::autostart::installed_under(&local))
                .ok_or("no wingspan was started")?;
            self.follow("hand-over: started ", &installed, HANDOVER_TIMEOUT)?;
            Ok(log_lines()
                .into_iter()
                .filter(|l| l.starts_with("hand-over:"))
                .collect())
        }

        /// Exits 0 after starting the copy its log names (which says `ready:`); then stands for it.
        pub fn follow(
            &mut self,
            started: &str,
            exe: &Path,
            timeout: Duration,
        ) -> Result<u32, String> {
            let old = self.pid();
            ensure!(
                self.ended_within(patient(timeout)),
                "the wingspan started (pid {old}) still runs {:?} later; log: {:?}",
                patient(timeout),
                log_lines()
            );
            let code = self.exit_code();
            ensure!(
                code == Some(0),
                "the wingspan that ended (pid {old}) ended with {code:?}; log: {:?}",
                log_lines()
            );
            let lines = log_lines();
            let at = lines
                .iter()
                .rposition(|l| l.starts_with(started))
                .ok_or_else(|| format!("no `{started}` line: {lines:?}"))?;
            let pid: u32 = lines[at]
                .rsplit_once("(pid ")
                .and_then(|(_, rest)| rest.split_once(')'))
                .and_then(|(pid, _)| pid.parse().ok())
                .ok_or_else(|| format!("no pid in {:?}", lines[at]))?;
            // SAFETY: plain call; the handle is closed when `Adopted` drops.
            let process = unsafe {
                OpenProcess(
                    PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                    false,
                    pid,
                )
            }
            .map_err(|e| format!("the wingspan started (pid {pid}): {e}"))?;
            self.adopted = Some(Adopted { pid, process });
            wait_for(READY_TIMEOUT, || {
                let lines = log_lines();
                ensure!(
                    self.adopted
                        .as_ref()
                        .is_some_and(|a| !a.ended_within(Duration::ZERO)),
                    "the wingspan started (pid {pid}) ended; log: {lines:?}"
                );
                ensure!(
                    lines[at.min(lines.len())..]
                        .iter()
                        .any(|l| l.starts_with("ready:")),
                    "the wingspan started (pid {pid}) is not ready; log: {lines:?}"
                );
                Ok(())
            })?;
            ensure!(
                !process_alive(old),
                "the wingspan that ended (pid {old}) still exists"
            );
            let running = running_wingspans()?;
            ensure!(
                running == [pid],
                "wingspans running: {running:?}, want only the one started (pid {pid})"
            );
            let path = exe_path(pid);
            ensure!(
                wingspan::autostart::same_path(&path, &exe.to_string_lossy()),
                "the wingspan started (pid {pid}) runs from {path:?}, not {}",
                exe.display()
            );
            Ok(pid)
        }

        /// The exit code of the wingspan this stands for, once it ended.
        fn exit_code(&mut self) -> Option<i32> {
            match &self.adopted {
                Some(adopted) => {
                    let mut code = 0u32;
                    // SAFETY: a handle `Adopted` owns, with query rights; `code` outlives the call.
                    unsafe { GetExitCodeProcess(adopted.process, &mut code) }
                        .ok()
                        .map(|()| code as i32)
                }
                None => self.child.try_wait().ok().flatten().and_then(|s| s.code()),
            }
        }

        pub fn pid(&self) -> u32 {
            self.adopted.as_ref().map_or(self.child.id(), |a| a.pid)
        }

        /// Its hidden window.
        pub fn window(&self) -> Result<HWND, String> {
            app_window()
                .filter(|&w| window_pid(w) == self.pid())
                .ok_or_else(|| "wingspan's window not found".to_owned())
        }

        pub fn settings_file(&self) -> &Path {
            &self.settings
        }

        /// As an editor that truncates then writes; returns the next `settings reloaded` line.
        pub fn write_settings(&self, text: &str) -> Result<String, String> {
            self.write_settings_bytes(text.as_bytes())
        }

        /// [`App::write_settings`] with any bytes.
        pub fn write_settings_bytes(&self, bytes: &[u8]) -> Result<String, String> {
            let reloaded = || {
                log_lines()
                    .into_iter()
                    .filter(|l| l.starts_with("settings reloaded"))
                    .collect::<Vec<_>>()
            };
            let before = reloaded().len();
            if let Some(folder) = self.settings.parent() {
                fs::create_dir_all(folder)
                    .unwrap_or_else(|e| panic!("create {}: {e}", folder.display()));
            }
            fs::write(&self.settings, bytes)
                .unwrap_or_else(|e| panic!("write {}: {e}", self.settings.display()));
            wait_for(RELOAD_TIMEOUT, || {
                reloaded().get(before).cloned().ok_or_else(|| {
                    format!(
                        "no `settings reloaded` line after writing {:?}",
                        String::from_utf8_lossy(bytes)
                    )
                })
            })
        }

        pub fn is_running(&mut self) -> bool {
            match &self.adopted {
                Some(adopted) => !adopted.ended_within(Duration::ZERO),
                None => matches!(self.child.try_wait(), Ok(None)),
            }
        }

        fn ended_within(&mut self, timeout: Duration) -> bool {
            match &self.adopted {
                Some(adopted) => adopted.ended_within(timeout),
                None => wait_for_exit(&mut self.child, timeout).is_some(),
            }
        }

        /// `WM_CLOSE` to its window; returns how long the process took to end.
        pub fn quit(mut self) -> Duration {
            let window = app_window()
                .filter(|&w| window_pid(w) == self.pid())
                .unwrap_or_else(|| panic!("quit: wingspan's window not found"));
            let asked = Instant::now();
            // SAFETY: posting to a window that exists.
            unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }
                .unwrap_or_else(|e| panic!("quit: post WM_CLOSE: {e}"));
            let ended = self.ended_within(patient(TIMEOUT));
            let took = asked.elapsed();
            if !ended {
                panic!("quit: still running {took:?} after WM_CLOSE");
            }
            took
        }

        /// As `taskkill /f` (no clean-up at all, as a crash); waits for the process to be gone.
        pub fn kill(mut self) {
            let pid = self.pid().to_string();
            let killed = Command::new("taskkill")
                .args(["/f", "/pid", &pid])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap_or_else(|e| panic!("taskkill: {e}"));
            if !killed.success() {
                panic!("taskkill /f /pid {pid}: {killed}");
            }
            if !self.ended_within(patient(TIMEOUT)) {
                panic!("still running {:?} after taskkill /f", patient(TIMEOUT));
            }
        }

        /// As [`App::kill`], but at once (`TerminateProcess`, no `taskkill`), for a timed kill.
        pub fn terminate(mut self) {
            if let Err(e) = self.child.kill() {
                panic!("terminate wingspan: {e}");
            }
            if !self.ended_within(patient(TIMEOUT)) {
                panic!(
                    "still running {:?} after TerminateProcess",
                    patient(TIMEOUT)
                );
            }
        }

        /// How long it took to end by itself, or `None` if it still runs (killed on drop).
        pub fn ends_within(&mut self, timeout: Duration) -> Option<Duration> {
            let waiting = Instant::now();
            self.ended_within(timeout).then(|| waiting.elapsed())
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            if matches!(self.child.try_wait(), Ok(None)) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            // `adopted` is killed by its own drop.
        }
    }

    /// Pids that this scenario's logged hand-overs and updates started; an unfollowed one may wait.
    pub fn handed_over_pids() -> Vec<u32> {
        log_lines()
            .iter()
            .filter(|l| l.starts_with("hand-over: started ") || l.starts_with("update: started "))
            .filter_map(|l| {
                l.rsplit_once("(pid ")
                    .and_then(|(_, rest)| rest.split_once(')'))
                    .and_then(|(pid, _)| pid.parse().ok())
            })
            .collect()
    }
}
