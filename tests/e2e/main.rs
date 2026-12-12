//! End-to-end driver: starts the real `wingspan.exe` in a Windows desktop
//! session, opens and drives its own test windows the way a user would, and
//! checks the outcome through the virtual-desktop API.
//!
//! ```text
//! e2e.exe --app C:\ws\wingspan.exe [--only <substring>] [--repeat <n>]
//!         [--animation off|slide|mac] [--fresh-explorer] [--patience <n>]
//!         [--poll-ms <ms>] [--pause-in-task-view <secs>]
//!         [--fixtures C:\ws\fx] [--list]
//! e2e.exe --app C:\ws\wingspan.exe --hold-menu <secs> [--submenu <name>]
//! e2e.exe --app C:\ws\wingspan.exe --hover-icon <secs> | --show-exe <secs>
//! e2e.exe --app C:\ws\wingspan.exe --fixtures C:\ws\fx --hold-update-menu <secs>
//! e2e.exe --attach maximize | answer-yes | start-at-login
//! ```
//!
//! Prints `PASS <name>` or `FAIL <name>: <reason>` per scenario (indented
//! notes may come before it), then `e2e: <passed> passed, <failed> failed`.
//! `--repeat <n>` runs the chosen scenarios `n` times over, and the lines
//! then name the round (`PASS <name> [3/300]`). `--poll-ms <ms>` sets how
//! often the driver looks again while it waits for something (default 10).
//! The exit code is the number of failures. `--animation` sets the
//! `animation` line of the settings file the driver writes for every
//! scenario that does not write its own (default `off`, as wingspan's own
//! default). `--fresh-explorer` restarts Explorer and waits until it has
//! settled (as the scenarios that restart it do) before the first
//! scenario, and before every scenario after one whose wingspan showed
//! its overlay (its log has `anim: shown`, or `anim: asked`, which comes
//! first: an overlay can be on screen before its `shown` line, or without
//! one when wingspan is killed then), so each starts on a calm Explorer:
//! in the test VM, which has no GPU, a shown overlay leaves Explorer
//! burning CPU on every later desktop change until it restarts (M4 Task 1,
//! F6; not seen on a real PC). Off by default; each restart costs about
//! half a minute. `--patience <n>`
//! (a whole number, at least 1, default 1) makes every wait for an
//! outcome (an end state, a window appearing, a ready line) `n` times as
//! long, for a guest too starved to keep to the usual timeouts; how long
//! something must keep holding, and the clock windows of the timing
//! set-ups, stay as they are (see `checks::patient`). Run with no
//! arguments at all, as a plain `cargo test` does, it runs nothing and
//! exits 0; any other run without a usable `--app` is an error (exit 1).
//!
//! `--fixtures <dir>` is the folder `tests/update-fixtures.sh` made (copied
//! to the VM). The update scenarios (`scenarios_update`) run the test
//! build in it, `<dir>\wingspan.exe`, not `--app`, and fail without it;
//! every other scenario runs `--app`, the normal build. Only the update
//! scenarios give the wingspan they start `WINGSPAN_UPDATE_URL` (their own
//! release server's address; see [`driver::set_update_url`]).
//!
//! Every wingspan the driver starts gets fresh private folders through
//! `APPDATA`, `LOCALAPPDATA` and `TEMP` (and `TMP`), under
//! `%TEMP%\wingspan-e2e`: its settings file, its installed copy and its log
//! live there (see [`driver::App`]). The driver writes the settings file
//! (the defaults) before it starts a wingspan, so no first-run question
//! shows, unless a scenario asks for none. The `Run` registry value is the
//! user's real one: a scenario that writes it removes it, and the reset
//! after every scenario fails it if one is left (and removes it).
//!
//! `--pause-in-task-view <secs>` holds Task View open for that long in
//! `maximize_by_api_enters` while the window has its own desktop, for a
//! screenshot. `--hold-menu`, `--hover-icon` and `--show-exe` run no
//! scenario: each starts wingspan and holds something on screen for that
//! many seconds, for a screenshot: the tray menu (with its `Animation` or
//! `Excluded apps` submenu open, `--submenu animation|excluded`), the
//! pointer over the tray icon (its tooltip), or File Explorer showing the
//! exe (its icon). See `scenarios_tray::show`.
//!
//! `--attach <action>` uses the wingspan that runs already (started at
//! sign-in, with the user's real folders) instead of starting one, and does
//! no reset: `maximize` checks a test window's maximize enters and its
//! restore comes home; `answer-yes` waits for the first-run question and
//! answers yes, then for the installed copy to run; `start-at-login`
//! picks `Start at login` in the menu. See `scenarios_autostart::attach`.
//!
//! `--window <title> [--show-maximized] [--maximize-after-ms <n>]
//! [--fullscreen-toggle] [--self-activate]` is internal: the driver starts
//! a copy of itself with it to host one test window in another process
//! (see [`windows::host_window`]).
//!
//! Some scenarios need the Windows test VM's harness: a scheduled task
//! `ws-elevated` that runs `C:\ws\elevated.cmd` elevated in the desktop
//! session (`elevated_window_is_left_alone`), and the right to stop and
//! start Explorer (the scenarios with `explorer` or `idle` in their name).
//!
//! Writing a scenario: a `fn(&Ctx) -> Result<(), String>` added to
//! [`driver::SCENARIOS`]. `reset()` runs before and after each one. The one
//! after it fails the scenario if it had to stop a wingspan or remove a
//! desktop carrying the wingspan marker, or if wingspan logged a panic; a
//! key or mouse button left held down fails it too. Every scenario that
//! starts wingspan ends with `finish`, which checks the desktops itself.
//! Helpers panic when the driver itself cannot do its job (the scenario then
//! fails with that message); scenarios check outcomes with `ensure!`. Wait
//! for outcomes with `wait_until`/`wait_for`, never with a fixed sleep.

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
    // The same real-pixel rectangles wingspan sees (it makes this call
    // first thing too), for the driver and its helper windows alike.
    // SAFETY: plain call with a constant, before any window exists.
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
mod input;
#[cfg(windows)]
mod scenarios_anim;
#[cfg(windows)]
mod scenarios_autostart;
#[cfg(windows)]
mod scenarios_core;
#[cfg(windows)]
mod scenarios_life;
#[cfg(windows)]
mod scenarios_rules;
#[cfg(windows)]
mod scenarios_switches;
#[cfg(windows)]
mod scenarios_tray;
#[cfg(windows)]
mod scenarios_update;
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
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_CLOSE};
    use windows::core::{PCWSTR, w};
    use wingspan::settings::{Animation, Settings};

    use crate::checks::*;
    use crate::input::*;
    use crate::scenarios_anim::*;
    use crate::scenarios_autostart::*;
    use crate::scenarios_core::*;
    use crate::scenarios_life::*;
    use crate::scenarios_rules::*;
    use crate::scenarios_switches::*;
    use crate::scenarios_tray::*;
    use crate::scenarios_update::*;
    use crate::windows::*;

    const USAGE: &str = "usage: e2e --app <path-to-wingspan.exe> [--only <substring>] [--repeat <n>] [--animation off|slide|mac] [--fresh-explorer] [--patience <n>] [--poll-ms <ms>] [--pause-in-task-view <secs>] [--fixtures <dir>] [--list]\n       e2e --app <path-to-wingspan.exe> --hold-menu <secs> [--submenu animation|excluded] | --hover-icon <secs> | --show-exe <secs> | --fixtures <dir> --hold-update-menu <secs>\n       e2e --attach maximize|answer-yes|start-at-login";

    pub struct Ctx {
        /// The wingspan.exe under test.
        pub app: PathBuf,
        /// `--pause-in-task-view`: how long to hold Task View open.
        pub task_view: Option<Duration>,
        /// `--fixtures`: the update scenarios' folder (see
        /// `scenarios_update`).
        pub fixtures: Option<PathBuf>,
    }

    type Scenario = fn(&Ctx) -> Result<(), String>;

    pub const SCENARIOS: &[(&str, Scenario)] = &[
        ("starts_and_quits", starts_and_quits),
        ("second_copy_exits", second_copy_exits),
        ("marker_round_trip", marker_round_trip),
        ("driver_controls_windows", driver_controls_windows),
        ("maximize_by_api_enters", maximize_by_api_enters),
        ("maximize_by_win_up", maximize_by_win_up),
        (
            "maximize_by_title_double_click",
            maximize_by_title_double_click,
        ),
        ("maximize_by_button_click", maximize_by_button_click),
        ("maximize_by_drag_to_top", maximize_by_drag_to_top),
        ("restore_returns_home", restore_returns_home),
        ("restore_by_win_down", restore_by_win_down),
        (
            "restore_by_title_double_click",
            restore_by_title_double_click,
        ),
        ("close_returns_home", close_returns_home),
        ("hide_returns_home", hide_returns_home),
        ("own_desktop_is_right_of_home", own_desktop_is_right_of_home),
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
        (
            "own_desktop_removed_during_enter",
            own_desktop_removed_during_enter,
        ),
        (
            "forget_when_own_desktop_removed",
            forget_when_own_desktop_removed,
        ),
        ("two_windows_either_order", two_windows_either_order),
        (
            "background_restore_does_not_pull_user",
            background_restore_does_not_pull_user,
        ),
        (
            "late_click_is_never_overridden",
            late_click_is_never_overridden,
        ),
        ("log_tells_the_story", log_tells_the_story),
        ("driver_sees_start_menu", driver_sees_start_menu),
        ("win_held_while_entering", win_held_while_entering),
        ("mouse_moving_while_entering", mouse_moving_while_entering),
        ("restore_by_title_drag", restore_by_title_drag),
        (
            "other_window_on_own_desktop_goes_home",
            other_window_on_own_desktop_goes_home,
        ),
        ("slide_enter_arrives", slide_enter_arrives),
        ("slide_with_win_held_arrives", slide_with_win_held_arrives),
        (
            "slide_with_modifiers_held_arrives",
            slide_with_modifiers_held_arrives,
        ),
        (
            "slide_leave_during_slide_stays_home",
            slide_leave_during_slide_stays_home,
        ),
        (
            "slide_falls_back_when_not_adjacent",
            slide_falls_back_when_not_adjacent,
        ),
        (
            "move_desktop_index_is_the_new_place",
            move_desktop_index_is_the_new_place,
        ),
        (
            "reorder_is_skipped_after_quick_leave",
            reorder_is_skipped_after_quick_leave,
        ),
        (
            "late_reorder_places_two_windows",
            late_reorder_places_two_windows,
        ),
        (
            "late_reorder_leaves_placed_desktops_alone",
            late_reorder_leaves_placed_desktops_alone,
        ),
        ("unasked_switch_is_logged", unasked_switch_is_logged),
        ("minimize_keeps_tracking", minimize_keeps_tracking),
        ("fullscreen_keeps_tracking", fullscreen_keeps_tracking),
        (
            "restore_then_maximize_within_settle_stays",
            restore_then_maximize_within_settle_stays,
        ),
        (
            "fullscreen_alone_does_not_enter",
            fullscreen_alone_does_not_enter,
        ),
        ("own_deleted_forgets", own_deleted_forgets),
        ("moved_off_own_forgets", moved_off_own_forgets),
        ("home_deleted_leave_goes_left", home_deleted_leave_goes_left),
        (
            "opens_maximized_is_left_alone",
            opens_maximized_is_left_alone,
        ),
        (
            "maximize_right_after_open_is_left_alone",
            maximize_right_after_open_is_left_alone,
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
            "exclusion_applies_without_restart",
            exclusion_applies_without_restart,
        ),
        (
            "settings_torn_write_is_survived",
            settings_torn_write_is_survived,
        ),
        ("slide_setting_selects_slide", slide_setting_selects_slide),
        ("startup_sweeps_leftovers", startup_sweeps_leftovers),
        (
            "existing_maximized_is_not_entered",
            existing_maximized_is_not_entered,
        ),
        ("quit_sends_everything_home", quit_sends_everything_home),
        ("quit_elsewhere_stays_put", quit_elsewhere_stays_put),
        ("kill_then_restart_cleans", kill_then_restart_cleans),
        ("session_end_cleans_nothing", session_end_cleans_nothing),
        (
            "elevated_window_is_left_alone",
            elevated_window_is_left_alone,
        ),
        (
            "explorer_restart_keeps_tracking",
            explorer_restart_keeps_tracking,
        ),
        (
            "explorer_away_leaves_finish_later",
            explorer_away_leaves_finish_later,
        ),
        (
            "starts_while_explorer_is_down",
            starts_while_explorer_is_down,
        ),
        ("quit_while_idle_is_clean", quit_while_idle_is_clean),
        ("tray_icon_is_registered", tray_icon_is_registered),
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
        (
            "tray_returns_after_explorer_restart",
            tray_returns_after_explorer_restart,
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
            "hand_edit_of_start_at_login_moves_run_value",
            hand_edit_of_start_at_login_moves_run_value,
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
            "login_start_leaves_opening_windows_alone",
            login_start_leaves_opening_windows_alone,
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
        ("restore_during_animation", restore_during_animation),
        (
            "enter_then_leave_back_to_back",
            enter_then_leave_back_to_back,
        ),
        ("no_start_rect_goes_instant", no_start_rect_goes_instant),
        (
            "chromium_window_is_not_animated",
            chromium_window_is_not_animated,
        ),
        (
            "windows_animations_off_goes_instant",
            windows_animations_off_goes_instant,
        ),
        ("watchdog_is_armed_every_time", watchdog_is_armed_every_time),
        (
            "animation_survives_explorer_restart",
            animation_survives_explorer_restart,
        ),
        ("quit_during_animation", quit_during_animation),
        (
            "open_maximized_during_animation_is_left_alone",
            open_maximized_during_animation_is_left_alone,
        ),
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
            "update_during_tracking_sends_windows_home",
            update_during_tracking_sends_windows_home,
        ),
        ("power_loss_repair", power_loss_repair),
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
    ];

    // ---------------------------------------------------------------- runner

    /// The command line, parsed.
    #[derive(Default)]
    struct Options {
        app: Option<PathBuf>,
        only: Option<String>,
        task_view: Option<Duration>,
        window: Option<String>,
        helper: HelperFlags,
        list: bool,
        repeat: Option<u32>,
        poll: Option<Duration>,
        /// `--animation`.
        animation: Option<Animation>,
        /// `--fresh-explorer`: restart Explorer before every scenario.
        fresh_explorer: bool,
        /// `--patience`: how many times longer to wait for outcomes.
        patience: Option<u32>,
        /// `--hold-menu`, `--hover-icon` or `--show-exe`.
        show: Option<(Show, Duration)>,
        /// `--submenu`, with `--hold-menu`.
        submenu: Option<String>,
        /// `--attach`: what to do with the wingspan that runs already.
        attach: Option<Attach>,
        /// `--fixtures`.
        fixtures: Option<PathBuf>,
        /// Anything else, such as the test-name filters `cargo test` passes on.
        other: Vec<String>,
    }

    /// The value after `flag`; a missing value, or another flag in its
    /// place, is an error.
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
                "--only" => options.only = Some(value(&mut args, "--only", "a substring")?),
                "--fixtures" => {
                    options.fixtures = Some(PathBuf::from(value(
                        &mut args,
                        "--fixtures",
                        "the folder tests/update-fixtures.sh made",
                    )?));
                }
                "--pause-in-task-view" => {
                    let secs = value(&mut args, "--pause-in-task-view", "seconds")?;
                    let secs = secs.parse().map_err(|_| {
                        format!("--pause-in-task-view needs whole seconds, not {secs:?}")
                    })?;
                    options.task_view = Some(Duration::from_secs(secs));
                }
                "--window" => options.window = Some(value(&mut args, "--window", "a title")?),
                "--show-maximized" => options.helper.show_maximized = true,
                "--fullscreen-toggle" => options.helper.fullscreen_toggle = true,
                "--self-activate" => options.helper.self_activate = true,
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
                "--list" => options.list = true,
                "--fresh-explorer" => options.fresh_explorer = true,
                flag @ ("--hold-menu" | "--hover-icon" | "--show-exe" | "--hold-update-menu") => {
                    let what = match flag {
                        "--hold-menu" => Show::Menu,
                        "--hover-icon" => Show::Tooltip,
                        "--hold-update-menu" => Show::UpdateMenu,
                        _ => Show::ExeIcon,
                    };
                    let secs = value(&mut args, flag, "seconds")?;
                    let secs = secs
                        .parse()
                        .map_err(|_| format!("{flag} needs whole seconds, not {secs:?}"))?;
                    options.show = Some((what, Duration::from_secs(secs)));
                }
                "--submenu" => {
                    let name = value(&mut args, "--submenu", "animation or excluded")?;
                    if !matches!(name.as_str(), "animation" | "excluded") {
                        return Err(format!(
                            "--submenu needs animation or excluded, not {name:?}"
                        ));
                    }
                    options.submenu = Some(name);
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
            // No reset: the wingspan, the user's folders and the `Run`
            // value are the real ones.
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
        let Some(app) = options.app else {
            if options.only.is_some()
                || options.task_view.is_some()
                || options.repeat.is_some()
                || options.poll.is_some()
                || options.animation.is_some()
                || options.fresh_explorer
                || options.patience.is_some()
                || options.show.is_some()
                || options.fixtures.is_some()
            {
                println!("e2e: no --app given");
                println!("{USAGE}");
                return 1;
            }
            // Only arguments `cargo test` passed along: nothing was asked of us.
            println!("e2e: no --app given; nothing to run");
            return 0;
        };
        if !options.other.is_empty() {
            println!("e2e: unknown arguments {:?}", options.other);
            println!("{USAGE}");
            return 1;
        }
        if !app.is_file() {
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
        // What an earlier run left; a file still in use stays, harmlessly.
        let _ = fs::remove_dir_all(scratch());
        if let Some((what, hold)) = options.show {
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
            .filter(|(name, _)| only.as_deref().is_none_or(|o| name.contains(o)))
            .collect();
        if chosen.is_empty() {
            println!("e2e: no scenario name contains {only:?}");
            return 1;
        }
        let (mut passed, mut failed) = (0usize, 0usize);
        let total = rounds as usize * chosen.len();
        // `--fresh-explorer`: before the first scenario, then after any
        // that showed the overlay.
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
                let ran = run_one(&ctx, &name, scenario);
                restart = options.fresh_explorer && overlay_shown_since(started);
                match ran {
                    Ran::Passed => passed += 1,
                    Ran::Failed => failed += 1,
                    Ran::ShellRestarted => {
                        failed += 1;
                        // Every later scenario would only fail on the
                        // broken shell and hide what happened here.
                        println!(
                            "e2e: stopping: explorer.exe restarted; {} scenarios not run",
                            total - passed - failed
                        );
                        break 'rounds;
                    }
                }
            }
        }
        println!("e2e: {passed} passed, {failed} failed");
        failed as i32
    }

    /// Whether a wingspan started after the first `started` ones showed its
    /// overlay, by its log (see [`log_shows_overlay`]), or by the log of
    /// one started again in the same folders, which the new one replaced
    /// (see [`App::launch_here`]).
    fn overlay_shown_since(started: u32) -> bool {
        let replaced = OVERLAY_IN_REPLACED_LOG.swap(false, Ordering::Relaxed);
        replaced
            || (started + 1..=STARTED.load(Ordering::Relaxed)).any(|run| {
                let temp = scratch().join(format!("app-{run}")).join("temp");
                log_shows_overlay(&wingspan::log::path_in(&temp))
            })
    }

    /// Whether the wingspan log at `path` says the overlay was shown:
    /// `anim: shown`, or `anim: asked`, which comes first (an overlay can
    /// be on screen before its `shown` line, and without one if wingspan
    /// is killed then). A log that cannot be read says no.
    fn log_shows_overlay(path: &Path) -> bool {
        fs::read_to_string(path).is_ok_and(|text| {
            text.lines().any(|line| {
                let line = line.trim_start();
                let msg = line.split_once(' ').map_or(line, |(_, msg)| msg);
                msg.starts_with("anim: shown ") || msg.starts_with("anim: asked ")
            })
        })
    }

    /// A log that [`App::launch_here`] deleted said the overlay was shown
    /// (for `--fresh-explorer`, see [`overlay_shown_since`]).
    static OVERLAY_IN_REPLACED_LOG: AtomicBool = AtomicBool::new(false);

    /// `--fresh-explorer`: Explorer restarted and settled before the next
    /// scenario (see [`restart_shell`]), noted under it. A restart that
    /// does not come back is noted too; the scenario then runs anyway and
    /// fails on its own terms.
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
    }

    /// Runs one scenario between two resets and prints its line.
    fn run_one(ctx: &Ctx, name: &str, scenario: Scenario) -> Ran {
        let shell = shell_at_start();
        SHELL_RESTART_EXPECTED.store(false, Ordering::Relaxed);
        // From here on the log is that of the wingspan this scenario starts.
        *FOLDERS.lock().unwrap_or_else(PoisonError::into_inner) = None;
        set_update_url(None);
        let outcome = guarded(|| {
            reset();
            scenario(ctx)
        });
        let held = release_held_input();
        let restarted = shell_restarted(shell);
        let shell_restarted = restarted.is_some();
        if shell_restarted || outcome.is_err() {
            // What wingspan did last, for finding out what went wrong (or
            // what Explorer choked on).
            for line in log_tail(20) {
                note(format!("log: {line}"));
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
            } else {
                Ran::Failed
            }
        }
    }

    /// The cleanup after a scenario: `reset`, failing on what a passing
    /// scenario cannot have left behind.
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
        if let Some(value) = left.run_value {
            problems.push(format!("had to remove the `wingspan` Run value {value:?}"));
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

    /// The shell when a scenario starts, after waiting a while for a shell
    /// that is just restarting.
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

    /// The watchdog: a complaint if the shell's explorer.exe is not the one
    /// the scenario started with (it crashed and Windows restarted it), or
    /// there is no taskbar.
    fn shell_restarted(at_start: Option<u32>) -> Option<String> {
        let now = shell_pid();
        (!SHELL_RESTART_EXPECTED.load(Ordering::Relaxed) && (now.is_none() || now != at_start))
            .then(|| {
                format!("explorer.exe restarted during this scenario (shell pid {at_start:?}, now {now:?})")
            })
    }

    static PANIC: Mutex<Option<String>> = Mutex::new(None);

    /// Keeps the last panic's message and place instead of printing it.
    fn record_panics() {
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
    fn guarded(f: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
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

    /// The ids of the `wingspan.exe` processes that run now, as `tasklist`
    /// lists them, without any that already ended (a process that ended
    /// can stay listed while a handle to it is open).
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
        // `"wingspan.exe","1234","Console","1","10,000 K"` per process; a
        // line of its own when there is none.
        Ok(String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split(',').map(|f| f.trim().trim_matches('"'));
                let name = fields.next()?;
                let pid = fields.next()?.parse().ok()?;
                name.eq_ignore_ascii_case("wingspan.exe").then_some(pid)
            })
            .filter(|&pid| process_alive(pid))
            .collect())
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

    /// wingspan's hidden window (class and title `wingspan`), if a
    /// wingspan is running.
    pub fn app_window() -> Option<HWND> {
        // SAFETY: plain query with static strings.
        unsafe { FindWindowW(w!("wingspan"), w!("wingspan")) }.ok()
    }

    // ------------------------------------------------------------------ app

    /// Where the driver keeps what it makes for a run (each wingspan's
    /// folders, renamed copies of itself): `%TEMP%\wingspan-e2e`, emptied
    /// when the driver starts.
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

    /// Wingspans started so far, for their folder names (`app-<n>`, see
    /// [`fresh_folders`]).
    static STARTED: AtomicU32 = AtomicU32::new(0);

    /// The log of the wingspan the current scenario started, if any.
    pub fn app_log() -> Option<PathBuf> {
        FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|f| wingspan::log::path_in(&f.temp))
    }

    /// The `LOCALAPPDATA` of the wingspan the current scenario started (its
    /// installed copy lives there), if any.
    pub fn app_local() -> Option<PathBuf> {
        FOLDERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|f| f.local.clone())
    }

    /// Fresh private folders for the next wingspan the scenario starts,
    /// with its settings file written first when `settings` is given (none:
    /// its first run). Returns the settings file.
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

    /// For `--attach`: the folders are the user's real ones, as the
    /// wingspan started at sign-in has them.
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

    /// The driver's settings: wingspan's defaults, with the animation
    /// `--animation` chose (by default `off`, wingspan's own default), and
    /// `check_for_updates = false`: a wingspan that runs half a minute
    /// would otherwise ask GitHub for the latest release, and once one is
    /// newer than the build under test, its notification would be on the
    /// screen for every later scenario (the test VM never gives the input
    /// that takes one away). The update scenarios check against their own
    /// release server, with the setting as each of them needs it.
    pub fn defaults() -> Settings {
        Settings {
            animation: *ANIMATION.lock().unwrap_or_else(PoisonError::into_inner),
            check_for_updates: false,
            ..Settings::default()
        }
    }

    /// The settings file's text the driver writes for a scenario that
    /// does not write its own: [`defaults`], as wingspan writes them.
    pub fn default_settings() -> String {
        wingspan::settings::render(&defaults())
    }

    /// The update source the wingspans the current scenario starts get as
    /// `WINGSPAN_UPDATE_URL` (see [`set_update_url`]).
    static UPDATE_URL: Mutex<Option<String>> = Mutex::new(None);

    /// From now on (until the scenario ends), every wingspan the scenario
    /// starts gets `WINGSPAN_UPDATE_URL` = `url` (`None`: no such
    /// variable). Only a test build reads it (see `scenarios_update`).
    pub fn set_update_url(url: Option<String>) {
        *UPDATE_URL.lock().unwrap_or_else(PoisonError::into_inner) = url;
    }

    /// Starts wingspan.exe with the current scenario's folders, without
    /// handing it the driver's console handles: a copy that outlived the
    /// driver would otherwise hold the VM job's output file open and break
    /// every later job.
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
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    /// How long wingspan may take to pick up a settings file the driver
    /// wrote: it reads the file at the second look that finds it as
    /// written, two to four seconds after the write (see
    /// `wingspan::settings::Reload`), plus time for the emulated exe.
    pub const RELOAD_TIMEOUT: Duration = Duration::from_secs(8);

    /// How long a wingspan may take to hand over to the installed copy and
    /// end: copying the exe there can wait for Windows to scan the new
    /// file (seen in the test VM: 13 s under load).
    pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(30);

    /// How long a wingspan that installs an update may take to end: the
    /// download and the swap, up to `wingspan::update::RUNS_WITHIN` for the
    /// new version to say it runs, rule 8, up to
    /// `wingspan::update::READY_WITHIN` for it to say it is ready (or, if it
    /// is not, the roll-back and the version before started again), then
    /// its end (which in the test VM has taken 10 to 20 s after its last
    /// line while Explorer was starved).
    pub const UPDATE_HANDOVER_TIMEOUT: Duration = Duration::from_secs(150);

    /// A wingspan the driver did not start itself: the installed copy that
    /// a wingspan it started handed over to (see [`App::follow_handover`]).
    /// Killed on drop unless it already ended.
    struct Adopted {
        pid: u32,
        process: HANDLE,
    }

    impl Adopted {
        /// Waits up to `timeout` for it to end; whether it did.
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
        /// Its settings file.
        settings: PathBuf,
        /// The copy it handed over to, once followed: from then on, that
        /// is the wingspan this stands for.
        adopted: Option<Adopted>,
    }

    impl App {
        /// Starts wingspan with fresh private folders and its settings file
        /// (the defaults), and waits for its `ready:` log line.
        pub fn start(path: &Path) -> App {
            App::start_with(path, Some(&default_settings()))
        }

        /// Starts wingspan with fresh private folders (`APPDATA`,
        /// `LOCALAPPDATA`, `TEMP`), writing its settings file there first
        /// when `settings` is given (`None`: its first run, no file), and
        /// waits for its `ready:` log line.
        pub fn start_with(path: &Path, settings: Option<&str>) -> App {
            fresh_folders(settings);
            let mut app = App::launch_here(path, &[]);
            app.ready();
            app
        }

        /// Starts wingspan as [`App::start`] does, for a scenario in which
        /// the desktop API cannot answer: waits for its `idle:` log line
        /// instead.
        pub fn start_idle(path: &Path) -> App {
            fresh_folders(Some(&default_settings()));
            let mut app = App::launch_here(path, &[]);
            let lines = app.settled();
            if let Some(ready) = lines.iter().find(|l| l.starts_with("ready:")) {
                panic!("wingspan started ready, not idle: {ready}");
            }
            app
        }

        /// Starts wingspan again in the folders of the one the scenario
        /// started last (its settings file is still there; its log is
        /// cleared), and waits for its `ready:` log line.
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

        /// Starts wingspan with `args` in the folders the scenario made
        /// last (see [`fresh_folders`]); does not wait for anything. The
        /// log of a wingspan that ran there before is deleted first, so a
        /// `ready:` line in it is never taken for the new one's.
        pub fn launch_here(path: &Path, args: &[&str]) -> App {
            let appdata = FOLDERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|f| f.appdata.clone())
                .unwrap_or_else(|| panic!("start: no folders made for wingspan"));
            if let Some(log) = app_log() {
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

        /// Waits for a `ready:` line of a wingspan just started (panics if
        /// it says `idle:` instead, ends, or says neither in time); returns
        /// the log then.
        pub fn ready(&mut self) -> Vec<String> {
            let lines = self.settled();
            if let Some(idle) = lines.iter().find(|l| l.starts_with("idle:")) {
                panic!("wingspan started idle: {idle}");
            }
            lines
        }

        /// Waits for the `ready:` or `idle:` line of a wingspan just
        /// started; returns the log then. Panics if it ended, or logged
        /// neither in time.
        fn settled(&mut self) -> Vec<String> {
            let settled = wait_until(READY_TIMEOUT, || {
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

        /// The wingspan started hands over to the installed copy (see
        /// `wingspan::autostart`): see [`App::follow`], for the copy its
        /// log names (`hand-over: started <path> (pid <n>)`), which must run
        /// from the installed copy's place. Returns the log's `hand-over:`
        /// lines.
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

        /// The wingspan this stands for ends by itself within `timeout`
        /// (exit code 0) once it has started another, which its log names
        /// on its last line that starts with `started` and ends with `(pid
        /// <n>)`; that one logs `ready:` after that line. Then the one that
        /// ended is gone, exactly one wingspan runs, and it is the one
        /// started, running from `exe`. From then on this stands for it.
        /// Returns its process id.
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
                    // SAFETY: a process handle `Adopted` owns, opened with
                    // the right to query it; `code` outlives the call.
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

        /// Its settings file.
        pub fn settings_file(&self) -> &Path {
            &self.settings
        }

        /// Writes its settings file as an editor that truncates and then
        /// writes does, and waits for wingspan's next `settings reloaded`
        /// line (two to four seconds later); returns it.
        pub fn write_settings(&self, text: &str) -> Result<String, String> {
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
            fs::write(&self.settings, text)
                .unwrap_or_else(|e| panic!("write {}: {e}", self.settings.display()));
            wait_for(RELOAD_TIMEOUT, || {
                reloaded()
                    .get(before)
                    .cloned()
                    .ok_or_else(|| format!("no `settings reloaded` line after writing {text:?}"))
            })
        }

        pub fn is_running(&mut self) -> bool {
            match &self.adopted {
                Some(adopted) => !adopted.ended_within(Duration::ZERO),
                None => matches!(self.child.try_wait(), Ok(None)),
            }
        }

        /// Waits up to `timeout` for the process to end; whether it did.
        fn ended_within(&mut self, timeout: Duration) -> bool {
            match &self.adopted {
                Some(adopted) => adopted.ended_within(timeout),
                None => wait_for_exit(&mut self.child, timeout).is_some(),
            }
        }

        /// Asks wingspan to quit (`WM_CLOSE` to its window), waits for the
        /// process to end and returns how long that took.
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

        /// Ends wingspan the way `taskkill /f` does (no clean-up of any
        /// kind: as a crash) and waits for the process to be gone.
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

        /// Ends wingspan as [`App::kill`] does (no clean-up of any kind),
        /// but at once: `TerminateProcess` on the handle the driver has,
        /// with no `taskkill` to start first, for a kill timed to a
        /// moment. Waits for the process to be gone.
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

        /// Waits up to `timeout` for wingspan to end by itself; how long
        /// it took, or `None` if it still runs (it is killed when dropped).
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

    /// The wingspans that hand-overs and updates logged in the current
    /// scenario's log started (`hand-over: started <path> (pid <n>)`,
    /// `update: started <path> (pid <n>); …`), for the reset: one that no
    /// scenario followed may still wait for its turn, with no window yet.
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
