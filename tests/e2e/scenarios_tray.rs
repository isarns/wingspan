//! The scenarios for the tray icon and its menu (PRD section 6), the
//! settings the menu changes, and the exe's resources (icon, version
//! information, manifest).
//!
//! The driver picks the menu's commands the way the menu hands them on:
//! it posts `WM_COMMAND` with the ids in `wingspan::tray` to wingspan's
//! window. It opens the real menu by sending the icon's click message, as
//! Explorer does, and reads it back from the menu's window. Outcomes are
//! checked through the settings file, the log and what wingspan then does.

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, HANDLE, HMODULE, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::{
    FindResourceW, LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW,
    LoadResource, LockResource, SizeofResource,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetDpiAwarenessContextForProcess,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSE_EVENT_FLAGS, VK_ESCAPE, VK_RETURN, VK_UP};
use windows::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, FindWindowW, GWL_EXSTYLE, GetCursorPos,
    GetMenuItemCount, GetMenuItemRect, GetMenuState, GetMenuStringW, GetSubMenu, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextW, HMENU, IsWindowVisible, MF_BYPOSITION, MF_CHECKED, MF_GRAYED,
    MF_HILITE, MN_GETHMENU, PostMessageW, RT_GROUP_ICON, RT_MANIFEST, SW_SHOWNOACTIVATE,
    SendMessageW, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WS_EX_TOOLWINDOW,
};
use windows::core::{HSTRING, PCWSTR, w};
use wingspan::settings::{Animation, RELOAD_EVERY, Settings, parse};
use wingspan::tray::{
    CMD_ANIM_MAC, CMD_ANIM_OFF, CMD_ANIM_SLIDE, CMD_CHECK_UPDATES_AUTO, CMD_EDIT_EXCLUDED,
    CMD_ENABLED, CMD_EXCLUDE_FIRST, CMD_OPEN_LOG, CMD_QUIT, ICON_ID, WM_TRAY,
};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::scenarios_rules::*;
use crate::scenarios_switches::*;
use crate::windows::*;

/// The file name of the driver copy whose window the menu scenarios
/// exclude.
const OTHER_EXE: &str = "Other App.exe";

/// How long an editor may take to show a file wingspan opened (the
/// packaged Notepad starts slowly under emulation).
const EDITOR_TIMEOUT: Duration = Duration::from_secs(20);

/// How long, once Explorer has settled after a restart, wingspan's icon
/// may take to be back.
const ICON_BACK: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------- helpers

/// Posts the menu's command `id` to wingspan's window, as the menu hands
/// on what the user picked.
pub fn command(app: &App, id: u16) -> Result<(), String> {
    let window = app.window()?;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_COMMAND, WPARAM(usize::from(id)), LPARAM(0)) }
        .map_err(|e| format!("post command {id}: {e}"))
}

/// What the settings file says; an error if it cannot be read or has a
/// line wingspan would warn about.
pub fn file_settings(app: &App) -> Result<Settings, String> {
    let text = fs::read_to_string(app.settings_file())
        .map_err(|e| format!("read the settings file: {e}"))?;
    let (settings, warnings) = parse(&text);
    ensure!(
        warnings.is_empty(),
        "the settings file has warnings {warnings:?}: {text:?}"
    );
    Ok(settings)
}

/// Waits for the settings file to say `want`.
pub fn file_says(app: &App, want: &Settings) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let now = file_settings(app)?;
        ensure!(
            now == *want,
            "the settings file says {now:?}, want {want:?}"
        );
        Ok(())
    })
}

/// How many log lines are exactly `line`.
pub fn count(line: &str) -> usize {
    log_lines().iter().filter(|l| *l == line).count()
}

/// Waits for a log line that is exactly `line`.
pub fn logs(line: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(count(line) > 0, "no log line {line:?}");
        Ok(())
    })
}

/// The tray menus of process `pid` on screen (the menu, and a submenu
/// that is open), as windows of class `#32768`.
fn menus_shown(pid: u32) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, w!("#32768"), PCWSTR::null()) }
    {
        // SAFETY: plain query.
        if window_pid(next) == pid && unsafe { IsWindowVisible(next) }.as_bool() {
            found.push(next);
        }
        after = next;
    }
    found
}

/// Where wingspan's icon is on screen, as Explorer says.
pub fn icon_rect(window: HWND) -> Result<RECT, String> {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    };
    // SAFETY: `icon` outlives the call.
    unsafe { Shell_NotifyIconGetRect(&icon) }.map_err(|e| format!("Shell_NotifyIconGetRect: {e}"))
}

pub fn middle(rect: &RECT) -> POINT {
    POINT {
        x: (rect.left + rect.right) / 2,
        y: (rect.top + rect.bottom) / 2,
    }
}

/// Opens the tray menu as a right click on the icon does: Explorer lets
/// wingspan take the foreground and sends the icon's message
/// (`WM_CONTEXTMENU`, with the point: the icon's middle). The driver does
/// the same; it gets the right to hand on the foreground with an empty
/// input event (as wingspan's focus does). Returns the menu's window.
pub fn open_menu(app: &App) -> Result<HWND, String> {
    open_menu_at(app).map(|(menu, _, _)| menu)
}

/// When none of the driver's test windows has the foreground, one opens
/// and is clicked, so the driver can hand the foreground on to wingspan
/// for its menu; it closes when dropped. A notification left on screen
/// (Windows keeps one up until it sees real input, which the test VM never
/// gives) can hold the foreground otherwise: seen in the VM, Esc then went
/// to `ShellExperienceHost` and the menu stayed open, 2 of 3 runs. A
/// user's click on the icon has Explorer hand the foreground on instead.
fn foreground_for_the_menu() -> Option<TestWindow> {
    let now = foreground();
    (!test_windows().contains(&now)).then(|| TestWindow::open("e2e menu focus"))
}

/// How long the menu's window must stay visible with the same rectangle
/// before the driver takes it as placed (see [`menu_settles`]).
const MENU_STILL: Duration = Duration::from_millis(250);

/// A menu window just found visible: where it is once it has stayed
/// visible with the same rectangle for [`MENU_STILL`] (or what it is
/// [`TIMEOUT`] after it was found), and where it was when found, if that
/// is elsewhere.
///
/// Measured in the 25H2 VM (30 menus, every `#32768` window polled without
/// pause): inside `TrackPopupMenuEx` Windows makes the menu's window at
/// (0, 0), sizes it there, sets it visible for 0.3 to 2 ms, hides it, and
/// only then shows it at its place, 9 to 77 ms after the icon's message
/// (13 of 29 menus). A driver that read the rectangle in that moment saw
/// the menu "at (0, 0)". No other `#32768` window existed.
fn menu_settles(menu: HWND) -> (Option<RECT>, Option<RECT>) {
    let state_now = || {
        let mut rect = RECT::default();
        // SAFETY: plain queries; `rect` outlives them.
        unsafe {
            (
                IsWindowVisible(menu).as_bool(),
                GetWindowRect(menu, &mut rect).ok().map(|()| rect),
            )
        }
    };
    let (_, first) = state_now();
    let mut last = state_now();
    let mut since = Instant::now();
    wait_until(TIMEOUT, || {
        let now = state_now();
        if now != last {
            last = now;
            since = Instant::now();
        }
        last.0 && since.elapsed() >= MENU_STILL
    });
    let placed = last.1;
    (placed, first.filter(|_| first != placed))
}

/// [`open_menu`], also returning the point the icon's message gave, and
/// where the menu's window first showed if it moved after that (see
/// [`menu_settles`]).
fn open_menu_at(app: &App) -> Result<(HWND, POINT, Option<RECT>), String> {
    let window = app.window()?;
    let focus = foreground_for_the_menu();
    let at = icon_rect(window)
        .map(|rect| middle(&rect))
        .unwrap_or_else(|_| {
            let mut cursor = POINT::default();
            // SAFETY: `cursor` outlives the call.
            let _ = unsafe { GetCursorPos(&mut cursor) };
            cursor
        });
    send(&[mouse(MOUSE_EVENT_FLAGS::default())], "empty input");
    // SAFETY: plain call.
    unsafe { AllowSetForegroundWindow(app.pid()) }
        .map_err(|e| format!("let wingspan take the foreground: {e}"))?;
    let point = ((at.y as u16 as usize) << 16) | at.x as u16 as usize;
    let event = ((ICON_ID as isize) << 16) | WM_CONTEXTMENU as isize;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_TRAY, WPARAM(point), LPARAM(event)) }
        .map_err(|e| format!("post the icon's message: {e}"))?;
    let menu = wait_for(TIMEOUT, || {
        menus_shown(app.pid())
            .first()
            .copied()
            .ok_or_else(|| "the tray menu does not show".to_owned())
    })?;
    // Not where Windows shows it for a moment while it opens: where it
    // stays (see `menu_settles`).
    let (_, moved_from) = menu_settles(menu);
    drop(focus);
    Ok((menu, at, moved_from))
}

/// How far, in pixels, the menu's edges may be from where
/// [`menu_is_at`] wants them.
const MENU_PLACE_TOLERANCE: i32 = 4;

/// The menu window `menu`, opened at `at` on the taskbar, is where the
/// user clicked: its bottom edge at the point (at the monitor's bottom if
/// the point is lower) or on the taskbar's top edge, and the point within
/// its width or on its left or right edge. Returns where it is.
fn menu_is_at(menu: HWND, at: POINT) -> Result<RECT, String> {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    unsafe { GetWindowRect(menu, &mut rect) }.map_err(|e| format!("where the menu is: {e}"))?;
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `monitor` outlives them.
    let found = unsafe {
        GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
    };
    ensure!(found, "no monitor at {at:?}");
    let mut taskbar = RECT::default();
    // SAFETY: plain queries; `taskbar` outlives them.
    unsafe {
        let window = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .map_err(|e| format!("no taskbar: {e}"))?;
        GetWindowRect(window, &mut taskbar).map_err(|e| format!("where the taskbar is: {e}"))?;
    }
    let near = |y: i32, want: i32| (y - want).abs() <= MENU_PLACE_TOLERANCE;
    let point_y = at.y.min(monitor.rcMonitor.bottom);
    ensure!(
        near(rect.bottom, point_y) || near(rect.bottom, taskbar.top),
        "the menu's bottom edge is at y={}, want {point_y} (the point) or {} (the taskbar's top), \
         within {MENU_PLACE_TOLERANCE} px; menu {:?}, point {:?}",
        rect.bottom,
        taskbar.top,
        (rect.left, rect.top, rect.right, rect.bottom),
        (at.x, at.y)
    );
    ensure!(
        rect.left - MENU_PLACE_TOLERANCE <= at.x && at.x <= rect.right + MENU_PLACE_TOLERANCE,
        "the menu spans x={}..{}, the point's x={} is not within it (tolerance {MENU_PLACE_TOLERANCE} px)",
        rect.left,
        rect.right,
        at.x
    );
    Ok(rect)
}

/// Closes the tray menu (and a submenu) as a user does, with Esc. Esc
/// reaches the menu only if wingspan took the foreground, as it must for a
/// click elsewhere to close the menu too.
pub fn close_menu(app: &App) -> Result<(), String> {
    for _ in 0..3 {
        let open = menus_shown(app.pid()).len();
        if open == 0 {
            return Ok(());
        }
        chord(&[VK_ESCAPE]);
        wait_until(TIMEOUT, || menus_shown(app.pid()).len() < open);
    }
    ensure!(
        menus_shown(app.pid()).is_empty(),
        "Esc does not close the tray menu (foreground: {})",
        foreground_text()
    );
    Ok(())
}

/// One item of a menu as it shows.
#[derive(Debug)]
pub struct Item {
    /// Empty for a separator.
    pub text: String,
    pub ticked: bool,
    pub grayed: bool,
    /// The items of its submenu.
    pub sub: Vec<Item>,
}

/// The items of `menu` (of any process).
fn items(menu: HMENU) -> Vec<Item> {
    // SAFETY: plain queries on a menu handle; a stale one just answers 0.
    unsafe {
        (0..GetMenuItemCount(menu).max(0) as u32)
            .map(|at| {
                let mut text = [0u16; 256];
                let len = GetMenuStringW(menu, at, Some(&mut text), MF_BYPOSITION);
                let state = GetMenuState(menu, at, MF_BYPOSITION);
                let sub = GetSubMenu(menu, at as i32);
                Item {
                    text: String::from_utf16_lossy(&text[..len.max(0) as usize]),
                    ticked: state & MF_CHECKED.0 != 0,
                    grayed: state & MF_GRAYED.0 != 0,
                    sub: if sub.is_invalid() {
                        Vec::new()
                    } else {
                        items(sub)
                    },
                }
            })
            .collect()
    }
}

/// The menu shown in the menu window `menu`.
pub fn shown_menu(menu: HWND) -> Result<(HMENU, Vec<Item>), String> {
    // SAFETY: a message the menu window answers with its menu.
    let handle = HMENU(unsafe { SendMessageW(menu, MN_GETHMENU, WPARAM(0), LPARAM(0)) }.0 as _);
    ensure!(!handle.is_invalid(), "the menu window has no menu");
    Ok((handle, items(handle)))
}

/// Checks the menu against PRD section 6's order and `settings`' ticks;
/// returns the apps it lists under `Excluded apps`, with their ticks.
pub fn menu_shows(menu: &[Item], settings: &Settings) -> Result<Vec<(String, bool)>, String> {
    let texts: Vec<&str> = menu.iter().map(|i| i.text.as_str()).collect();
    let label = format!("wingspan v{}", env!("CARGO_PKG_VERSION"));
    ensure!(
        texts
            == [
                label.as_str(),
                "",
                "Enabled",
                "Animation",
                "Excluded apps",
                "Start at login",
                "Check for updates automatically",
                "Check for updates now",
                "",
                "Open log",
                "Quit",
            ],
        "menu items {texts:?}"
    );
    ensure!(menu[0].grayed, "the version label can be picked");
    let ticks: Vec<bool> = [2, 5, 6].iter().map(|&at| menu[at].ticked).collect();
    let want = [
        settings.enabled,
        settings.start_at_login,
        settings.check_for_updates,
    ];
    ensure!(
        ticks == want,
        "ticks of Enabled, Start at login, Check for updates: {ticks:?}, want {want:?}"
    );
    let animation: Vec<(&str, bool)> = menu[3]
        .sub
        .iter()
        .map(|i| (i.text.as_str(), i.ticked))
        .collect();
    let want = [
        ("Mac-style", settings.animation == Animation::Mac),
        ("Windows slide", settings.animation == Animation::Slide),
        ("Off", settings.animation == Animation::Off),
    ];
    ensure!(
        animation == want,
        "Animation submenu {animation:?}, want {want:?}"
    );
    let excluded = &menu[4].sub;
    let tail: Vec<&str> = excluded
        .iter()
        .rev()
        .take(2)
        .map(|i| i.text.as_str())
        .collect();
    ensure!(
        tail == ["Edit list…", ""],
        "Excluded apps does not end with a separator and Edit list…: {excluded:?}"
    );
    Ok(excluded[..excluded.len() - 2]
        .iter()
        .filter(|i| !i.grayed)
        .map(|i| (i.text.clone(), i.ticked))
        .collect())
}

/// Visible top-level windows whose title starts with `file_name` (an
/// editor names the file first: `settings.ini - Notepad`).
fn editor_windows(file_name: &str) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries over every top-level window.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, PCWSTR::null(), PCWSTR::null()) }
    {
        after = next;
        // SAFETY: plain query.
        if !unsafe { IsWindowVisible(next) }.as_bool() {
            continue;
        }
        let mut title = [0u16; 512];
        // SAFETY: the buffer's length goes with it.
        let len = unsafe { GetWindowTextW(next, &mut title) };
        if String::from_utf16_lossy(&title[..len.max(0) as usize]).starts_with(file_name) {
            found.push(next);
        }
    }
    found
}

/// Waits for an editor window showing `file_name`, then closes it as a
/// user does (its process is ended if it will not close). Returns what it
/// was, for a note.
fn editor_shows(file_name: &str) -> Result<String, String> {
    let window = wait_for(EDITOR_TIMEOUT, || {
        editor_windows(file_name)
            .first()
            .copied()
            .ok_or_else(|| format!("no editor window shows {file_name}"))
    })?;
    let what = describe(window);
    close_editors(file_name);
    ensure!(
        editor_windows(file_name).is_empty(),
        "the editor showing {file_name} does not close"
    );
    Ok(what)
}

/// Closes every editor window showing `file_name`.
fn close_editors(file_name: &str) {
    for window in editor_windows(file_name) {
        // SAFETY: posting to a window; a stale handle just fails.
        let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if !wait_until(TIMEOUT, || !editor_windows(file_name).contains(&window)) {
            end_process(window_pid(window), Duration::ZERO);
        }
    }
}

/// The settings as the menu scenarios leave them, from the driver's
/// defaults (see [`defaults`]).
pub fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = defaults();
    change(&mut settings);
    settings
}

// --------------------------------------------------------------- scenarios

/// wingspan's icon is in the notification area: Explorer knows where it
/// is (`Shell_NotifyIconGetRect` for wingspan's window and icon id), the
/// log says `tray: installed` once, and the icon's right-click message
/// opens the real menu where the click was (see [`menu_is_at`]), in PRD
/// section 6's order with the default ticks; Esc closes it. wingspan's
/// window is hidden and a tool window (no taskbar button, not in
/// Alt+Tab), and the engine never handled it as a user's window, even
/// while it had the foreground for the menu.
pub fn tray_icon_is_registered(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let window = app.window()?;
    // SAFETY: plain queries.
    let (visible, ex_style) = unsafe {
        (
            IsWindowVisible(window).as_bool(),
            GetWindowLongPtrW(window, GWL_EXSTYLE) as u32,
        )
    };
    ensure!(!visible, "wingspan's window is visible");
    ensure!(
        ex_style & WS_EX_TOOLWINDOW.0 != 0,
        "wingspan's window is not a tool window"
    );
    logs("tray: installed")?;
    let rect = wait_for(TIMEOUT, || icon_rect(window))?;
    let (menu, at, moved_from) = open_menu_at(&app)?;
    let menu_window = describe(menu);
    if let Some(first) = moved_from {
        note(format!(
            "the menu's window first showed at ({}, {})-({}, {}) and then moved",
            first.left, first.top, first.right, first.bottom
        ));
    }
    let placed = menu_is_at(menu, at);
    let (_, shown) = shown_menu(menu)?;
    menu_shows(&shown, &defaults())?;
    close_menu(&app)?;
    let placed = placed?;
    ensure!(
        count("tray: installed") == 1,
        "want one `tray: installed` line: {:?}",
        log_lines()
    );
    let id = format!("hwnd={:#x}", window.0 as usize);
    let about: Vec<String> = log_lines()
        .into_iter()
        .filter(|l| l.split(' ').any(|word| word == id))
        .collect();
    ensure!(
        about.is_empty(),
        "wingspan handled its own window: {about:?}"
    );
    note(format!(
        "icon at ({}, {})-({}, {}); menu {} at ({}, {})-({}, {}), opened at ({}, {})",
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        menu_window,
        placed.left,
        placed.top,
        placed.right,
        placed.bottom,
        at.x,
        at.y
    ));
    app.quit();
    finish(&s)
}

/// While the tray menu is open, the event engine keeps working: a tracked
/// window restored then goes home (the menu's own message loop hands
/// wingspan the window's events). Opening the menu on the window's own
/// desktop leaves the user there.
pub fn menu_open_engine_keeps_working(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu open");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops)?;
    open_menu(&app)?;
    holds(OBSERVE, || {
        ensure!(
            current() == own,
            "opening the menu moved the user off the window's own desktop"
        );
        Ok(())
    })?;
    w.show(SW_SHOWNOACTIVATE);
    ensure!(
        !menus_shown(app.pid()).is_empty(),
        "set-up: the menu closed before the restore"
    );
    let id = log_id(&w);
    wait_for(TIMEOUT, || {
        ensure!(!logged("leave", &id).is_empty(), "no leave line for {id}");
        at_start(&s)?;
        ensure!(
            desktop_of(w.hwnd()) == Some(s.home),
            "the window is not on home"
        );
        ensure!(!w.is_maximized(), "the window is maximized");
        Ok(())
    })
    .map_err(|e| format!("restored while the menu is open: {e}"))?;
    let still_open = !menus_shown(app.pid()).is_empty();
    close_menu(&app)?;
    note(format!(
        "{}; the menu {} open after it",
        logged("leave", &id).join("; "),
        if still_open { "stayed" } else { "did not stay" }
    ));
    app.quit();
    finish(&s)
}

/// `Enabled` from the menu: the file says `enabled = false` and the
/// tooltip says paused; a maximize then does nothing. Picked again: the
/// file says `enabled = true`, the tooltip is plain again, and a maximize
/// enters.
pub fn menu_toggles_enabled(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu enabled");
    command(&app, CMD_ENABLED)?;
    file_says(&app, &with(|set| set.enabled = false))?;
    logs(r#"tray: tooltip "wingspan (paused)""#)?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize"
    );
    left_alone(&s, &w, 0).map_err(|e| format!("paused from the menu: {e}"))?;
    command(&app, CMD_ENABLED)?;
    file_says(&app, &defaults())?;
    let lines = log_lines();
    let paused = lines
        .iter()
        .position(|l| l == r#"tray: tooltip "wingspan (paused)""#);
    ensure!(
        lines
            .iter()
            .rposition(|l| l == r#"tray: tooltip "wingspan""#)
            .is_some_and(|plain| Some(plain) > paused),
        "the tooltip did not come back to plain `wingspan`: {lines:?}"
    );
    still_enters(&s, &w).map_err(|e| format!("enabled again from the menu: {e}"))?;
    finish(&s)
}

/// Each of the three animations from the menu: the file follows, and the
/// change applies at once: the very next enter switches the new way (only
/// home exists, so the slide reaches the own desktop). Each command logs
/// one `settings saved` line, and the reload never reads the menu's own
/// saves back (no `settings reload…` line, two looks after the last).
pub fn menu_sets_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    ensure!(
        s.desktops == [s.home],
        "set-up: {} desktops, want only home",
        s.desktops.len()
    );
    let w = TestWindow::open("e2e menu animation");
    let mut notes = Vec::new();
    for (id, animation, path) in [
        (CMD_ANIM_SLIDE, Animation::Slide, "slide"),
        (CMD_ANIM_MAC, Animation::Mac, "instant"),
        (CMD_ANIM_OFF, Animation::Off, "instant"),
    ] {
        command(&app, id)?;
        file_says(&app, &with(|set| set.animation = animation))?;
        let picked = Instant::now();
        if foreground() != w.hwnd() {
            w.activate();
        }
        maximize_by_api(&w);
        let own = entered(&w, s.home, &s.desktops).map_err(|e| format!("{animation:?}: {e}"))?;
        let line = switched_by(own, path).map_err(|e| format!("{animation:?}: {e}"))?;
        notes.push(format!(
            "{animation:?}: entered {} ms after the command, {}",
            picked.elapsed().as_millis(),
            took(&line)
        ));
        if path == "slide" {
            thread::sleep(SLIDE_PLAYS);
        }
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("{animation:?}: {e}"))?;
    }
    thread::sleep(2 * RELOAD_EVERY + Duration::from_millis(500));
    let saved = lines_starting("settings saved");
    ensure!(
        saved.len() == 3,
        "want three `settings saved` lines: {saved:?}"
    );
    let reloads = lines_starting("settings reload");
    ensure!(
        reloads.is_empty(),
        "the reload read the menu's saves: {reloads:?}"
    );
    note(notes.join("; "));
    finish(&s)
}

/// An app whose window came to the foreground is first under `Excluded
/// apps`: picked there, the file lists it and its window's maximize is
/// left alone; picked again, the file no longer lists it and the maximize
/// enters.
pub fn menu_excludes_recent_app(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(OTHER_EXE);
    let app = App::start(&ctx.app);
    let s = Start::now();
    let x = TestWindow::open_helper(
        "e2e other app",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    command(&app, CMD_EXCLUDE_FIRST)?;
    file_says(&app, &with(|set| set.exclude = vec![OTHER_EXE.to_owned()]))?;
    logs(&format!("menu: exclude {OTHER_EXE}"))?;
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: the window did not maximize"
    );
    ensure!(
        foreground() == x.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    left_alone(&s, &x, 0).map_err(|e| format!("excluded from the menu: {e}"))?;
    restore_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || !x.is_maximized()),
        "the window did not restore"
    );
    command(&app, CMD_EXCLUDE_FIRST)?;
    file_says(&app, &defaults())?;
    logs(&format!("menu: include {OTHER_EXE}"))?;
    still_enters(&s, &x).map_err(|e| format!("included again from the menu: {e}"))?;
    finish(&s)
}

/// `Edit list…` with no settings file (deleted once wingspan runs, so no
/// first-run question shows): wingspan writes it (the defaults) and the
/// user's editor for `.ini` shows it. `Open log`: the editor for `.log`
/// shows wingspan's log. The driver closes both editors.
pub fn menu_open_log_and_edit_list(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    close_editors("settings.ini");
    close_editors("wingspan.log");
    fs::remove_file(app.settings_file()).map_err(|e| format!("delete the settings file: {e}"))?;
    command(&app, CMD_EDIT_EXCLUDED)?;
    file_says(&app, &defaults())?;
    let settings_editor = editor_shows("settings.ini")?;
    logs(&format!("menu: opened {}", app.settings_file().display()))?;
    command(&app, CMD_OPEN_LOG)?;
    let log_editor = editor_shows("wingspan.log")?;
    let log = app_log().ok_or("no log")?;
    logs(&format!("menu: opened {}", log.display()))?;
    note(format!(
        "settings.ini in {settings_editor}; wingspan.log in {log_editor}"
    ));
    app.quit();
    finish(&s)
}

/// Every setting set away from its default through the menu, then a quit
/// and a new start: the file still says so, the log's settings line at the
/// start says so, the menu shows every tick (the excluded app listed
/// although it has not been seen since the start), and wingspan behaves so:
/// paused, a maximize is left alone; enabled again, the excluded app is
/// still left alone while another enters with the slide. Start at login is
/// left out: turned on, it writes the user's real `Run` value and hands
/// over to the installed copy at the next start (see
/// `menu_toggles_start_at_login` and `registry_follows_file_at_start`).
pub fn settings_survive_restart(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(OTHER_EXE);
    // Checking on at first (as wingspan's own default), so the menu turns
    // it off: the wingspan started again does not check (see `defaults`).
    let checking = wingspan::settings::render(&with(|x| x.check_for_updates = true));
    let app = App::start_with(&ctx.app, Some(&checking));
    let s = Start::now();
    ensure!(
        s.desktops == [s.home],
        "set-up: {} desktops, want only home",
        s.desktops.len()
    );
    let mut x = TestWindow::open_helper(
        "e2e survive",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    for id in [
        CMD_EXCLUDE_FIRST,
        CMD_ENABLED,
        CMD_ANIM_SLIDE,
        CMD_CHECK_UPDATES_AUTO,
    ] {
        command(&app, id)?;
    }
    let want = Settings {
        enabled: false,
        animation: Animation::Slide,
        start_at_login: false,
        check_for_updates: false,
        exclude: vec![OTHER_EXE.to_owned()],
    };
    file_says(&app, &want)?;
    app.quit();

    let app = App::start_again(&ctx.app);
    ensure!(
        file_settings(&app)? == want,
        "the settings file changed at the start"
    );
    logs("settings: enabled=false animation=slide exclude=1")?;
    let menu = open_menu(&app)?;
    let (_, shown) = shown_menu(menu)?;
    let apps = menu_shows(&shown, &want)?;
    close_menu(&app)?;
    ensure!(
        apps.contains(&(OTHER_EXE.to_owned(), true)),
        "Excluded apps does not list {OTHER_EXE} ticked: {apps:?}"
    );

    x.activate();
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: the window did not maximize"
    );
    left_alone(&s, &x, 0).map_err(|e| format!("paused after the restart: {e}"))?;
    restore_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || !x.is_maximized()),
        "the window did not restore"
    );
    command(&app, CMD_ENABLED)?;
    file_says(
        &app,
        &Settings {
            enabled: true,
            ..want.clone()
        },
    )?;
    x.activate();
    maximize_by_api(&x);
    ensure!(
        wait_until(TIMEOUT, || x.is_maximized()),
        "set-up: the window did not maximize again"
    );
    left_alone(&s, &x, 0).map_err(|e| format!("excluded after the restart: {e}"))?;
    // Out of the way of the next window, which must take the foreground.
    x.close();
    let w = TestWindow::open("e2e survive other");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops).map_err(|e| format!("another app: {e}"))?;
    switched_by(own, "slide").map_err(|e| format!("another app: {e}"))?;
    thread::sleep(SLIDE_PLAYS);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("another app: {e}"))?;
    finish(&s)
}

/// The settings file is deleted while wingspan runs: the menu still opens,
/// and a change from it writes the file again with every setting in force
/// plus the change. Then the file is held open by another program, so it
/// can neither be read nor replaced: the menu still opens, a change is
/// logged as not saved and applies all the same (paused: a maximize is
/// left alone); once the file is free, the next change is saved with
/// everything in force, and no temporary file is left.
pub fn settings_file_deleted_is_recreated(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = mac\nexclude = game.exe\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e settings deleted");
    let file = app.settings_file().to_owned();
    fs::remove_file(&file).map_err(|e| format!("delete the settings file: {e}"))?;
    wait_for(RELOAD_TIMEOUT, || {
        ensure!(
            !lines_starting("settings reload skipped: the file is gone").is_empty(),
            "wingspan has not noticed the file is gone"
        );
        Ok(())
    })?;
    open_menu(&app)?;
    close_menu(&app)?;
    command(&app, CMD_CHECK_UPDATES_AUTO)?;
    let in_force = Settings {
        animation: Animation::Mac,
        check_for_updates: false,
        exclude: vec!["game.exe".to_owned()],
        ..Settings::default()
    };
    file_says(&app, &in_force).map_err(|e| format!("after the delete: {e}"))?;

    let held = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .map_err(|e| format!("hold the settings file: {e}"))?;
    open_menu(&app)?;
    close_menu(&app)?;
    command(&app, CMD_ENABLED)?;
    wait_for(TIMEOUT, || {
        ensure!(
            !lines_starting("settings not saved: ").is_empty(),
            "no `settings not saved` line"
        );
        Ok(())
    })?;
    if foreground() != w.hwnd() {
        w.activate();
    }
    maximize_by_api(&w);
    ensure!(
        wait_until(TIMEOUT, || w.is_maximized()),
        "set-up: the window did not maximize"
    );
    left_alone(&s, &w, 0).map_err(|e| format!("paused while the file is held: {e}"))?;
    drop(held);
    command(&app, CMD_ENABLED)?;
    file_says(&app, &in_force).map_err(|e| format!("once the file is free: {e}"))?;
    let folder = file.parent().ok_or("the settings file has no folder")?;
    let left: Vec<String> = fs::read_dir(folder)
        .map_err(|e| format!("list {}: {e}", folder.display()))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    ensure!(
        left == ["settings.ini"],
        "files beside the settings file: {left:?}"
    );
    note(lines_starting("settings not saved: ").join("; "));
    still_enters(&s, &w)?;
    finish(&s)
}

/// `Quit` from the menu is rule 8, as a quit by `WM_CLOSE`: a tracked
/// window goes home, still maximized, focused, its own desktop is gone,
/// and the process ends within [`QUIT_WITHIN`].
pub fn menu_quit_runs_rule_8(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu quit");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let pid = app.pid();
    command(&app, CMD_QUIT)?;
    let took = app
        .ends_within(QUIT_WITHIN)
        .ok_or_else(|| format!("still running {QUIT_WITHIN:?} after Quit"))?;
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        all_home_maximized(&s, &[("the window", &w)])?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after Quit: {e}"))?;
    let line = one_leave(
        &w,
        &format!("leave {} reason=quit visible=true", log_id(&w)),
    )?;
    ensure!(
        log_lines().last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        log_lines().last()
    );
    note(format!("ended {} ms after Quit; {line}", took.as_millis()));
    finish(&s)
}

/// `Quit` picked in the real menu with keys (Up selects the last item,
/// Enter picks it), the user on a tracked window's own desktop: wingspan's
/// hidden window has the foreground then (it took it for the menu), and
/// rule 8 still sends the window home, still maximized, and gives it the
/// foreground; its own desktop is gone, home is on screen, and the process
/// ends within [`QUIT_WITHIN`].
pub fn menu_quit_from_open_menu(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu quit keys");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let window = app.window()?;
    let menu = open_menu(&app)?;
    ensure!(
        foreground() == window,
        "set-up: wingspan's window does not have the foreground with the menu open (foreground: {})",
        foreground_text()
    );
    let (handle, shown) = shown_menu(menu)?;
    ensure!(
        shown.last().is_some_and(|i| i.text == "Quit"),
        "the menu does not end with Quit: {shown:?}"
    );
    let quit = (shown.len() - 1) as u32;
    chord(&[VK_UP]);
    wait_for(TIMEOUT, || {
        // SAFETY: plain query on a menu handle. For a menu or item that no
        // longer exists it answers u32::MAX (-1), which has every bit set,
        // MF_HILITE's too: that is never "selected".
        let state = unsafe { GetMenuState(handle, quit, MF_BYPOSITION) };
        ensure!(
            state != u32::MAX && state & MF_HILITE.0 != 0,
            "Up does not select Quit"
        );
        Ok(())
    })?;
    let pid = app.pid();
    chord(&[VK_RETURN]);
    let took = app
        .ends_within(QUIT_WITHIN)
        .ok_or_else(|| format!("still running {QUIT_WITHIN:?} after Quit"))?;
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        all_home_maximized(&s, &[("the window", &w)])?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after Quit: {e}"))?;
    let line = one_leave(
        &w,
        &format!("leave {} reason=quit visible=true", log_id(&w)),
    )?;
    ensure!(
        log_lines().last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        log_lines().last()
    );
    note(format!("ended {} ms after Enter; {line}", took.as_millis()));
    finish(&s)
}

/// Whether wingspan's icon is back after an Explorer restart: a second
/// `tray: installed` line, and Explorer knows where the icon is.
fn icon_back(window: HWND) -> Result<(), String> {
    ensure!(
        count("tray: installed") == 2,
        "{} `tray: installed` lines, want 2",
        count("tray: installed")
    );
    icon_rect(window).map(|_| ())
}

/// Looks for [`icon_back`] on a thread of its own while the driver waits
/// for Explorer, and remembers when it first held. Stops when dropped.
struct IconWatch {
    stop: Arc<AtomicBool>,
    seen: Arc<Mutex<Option<Instant>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl IconWatch {
    fn start(window: HWND) -> IconWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(None));
        let (stop_, seen_) = (Arc::clone(&stop), Arc::clone(&seen));
        // A window handle is only a number; it is not sent as a pointer.
        let window = window.0 as isize;
        let thread = thread::spawn(move || {
            while !stop_.load(Ordering::Relaxed) {
                if icon_back(HWND(window as *mut _)).is_ok() {
                    *seen_.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
                    return;
                }
                thread::sleep(poll_interval());
            }
        });
        IconWatch {
            stop,
            seen,
            thread: Some(thread),
        }
    }

    /// When the icon was first seen back, if it was.
    fn seen(&self) -> Option<Instant> {
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for IconWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Explorer restarts: once its taskbar is back, wingspan adds its icon
/// again by itself (a second `tray: installed`), Explorer knows where it
/// is, and the menu opens. The note says how long the icon took after
/// Explorer was back (watched while the driver waits for Explorer to
/// settle; the check itself comes after that, as before).
pub fn tray_returns_after_explorer_restart(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let window = app.window()?;
    logs("tray: installed")?;
    let watch = IconWatch::start(window);
    let away = restart_shell()?;
    wait_for(ICON_BACK, || icon_back(window))
        .map_err(|e| format!("after Explorer restarted: {e}"))?;
    let checked = Instant::now();
    let icon_at = watch.seen().map_or(checked, |seen| seen.min(checked));
    drop(watch);
    let icon = match icon_at.checked_duration_since(away.at) {
        Some(after) => format!("icon back {} ms after Explorer was back", after.as_millis()),
        None => format!(
            "icon back {} ms before Explorer was all back",
            away.at.duration_since(icon_at).as_millis()
        ),
    };
    open_menu(&app)?;
    close_menu(&app)?;
    note(format!("{away}; {icon}"));
    app.quit();
    finish(&s)
}

/// The exe's resources: version information (`FileDescription` and
/// `ProductName` `wingspan`, `FileVersion` and `ProductVersion` the version
/// wingspan logs when it starts, `LegalCopyright`), icon 1 in six sizes,
/// and the manifest; and the running wingspan is per-monitor DPI aware
/// (v2) through it, without a `dpi:` complaint in its log.
pub fn exe_has_icon_and_version(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let path = ctx.app.to_string_lossy().into_owned();
    let version = env!("CARGO_PKG_VERSION");
    let started = format!("wingspan {version} started");
    ensure!(
        log_lines().first() == Some(&started),
        "first log line {:?}, want {started:?}",
        log_lines().first()
    );
    for (name, want) in [
        ("FileDescription", "wingspan"),
        ("ProductName", "wingspan"),
        ("FileVersion", version),
        ("ProductVersion", version),
        ("LegalCopyright", "MIT licence"),
    ] {
        let found = wingspan::desktops::version_string(&path, name);
        ensure!(
            found.as_deref() == Some(want),
            "{name} is {found:?}, want {want:?}"
        );
    }

    // SAFETY: the exe is loaded as data only; freed below.
    let module = unsafe {
        LoadLibraryExW(
            &HSTRING::from(path.as_str()),
            HANDLE::default(),
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
    }
    .map_err(|e| format!("load {path} as data: {e}"))?;
    let group = resource(module, RT_GROUP_ICON);
    let manifest = resource(module, RT_MANIFEST);
    // SAFETY: the module loaded above; nothing points into it any more.
    let _ = unsafe { FreeLibrary(module) };
    let group = group.map_err(|e| format!("icon group 1: {e}"))?;
    // GRPICONDIR: reserved, type, count; then 14 bytes per size, width
    // first (0 meaning 256), then height.
    let sizes: Vec<(u32, u32)> = group
        .get(6..)
        .unwrap_or_default()
        .as_chunks::<14>()
        .0
        .iter()
        .map(|entry| {
            let side = |byte: u8| if byte == 0 { 256 } else { u32::from(byte) };
            (side(entry[0]), side(entry[1]))
        })
        .collect();
    let want: Vec<(u32, u32)> = [16, 20, 24, 32, 48, 256].map(|n| (n, n)).to_vec();
    ensure!(sizes == want, "icon sizes {sizes:?}, want {want:?}");
    let manifest =
        String::from_utf8_lossy(&manifest.map_err(|e| format!("manifest: {e}"))?).into_owned();
    for want in [
        "PerMonitorV2",
        r#"level="asInvoker""#,
        "Microsoft.Windows.Common-Controls",
        "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}",
    ] {
        ensure!(manifest.contains(want), "the manifest lacks {want:?}");
    }

    // SAFETY: the handle is closed before the check.
    let aware = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, app.pid())
            .map_err(|e| format!("open wingspan's process: {e}"))?;
        let context = GetDpiAwarenessContextForProcess(process);
        let _ = CloseHandle(process);
        AreDpiAwarenessContextsEqual(context, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
    };
    ensure!(
        aware.as_bool(),
        "wingspan is not per-monitor DPI aware (v2)"
    );
    let dpi = lines_starting("dpi:");
    ensure!(dpi.is_empty(), "wingspan complained about DPI: {dpi:?}");
    note(format!(
        "version {version}; icon sizes {:?}",
        sizes.iter().map(|&(side, _)| side).collect::<Vec<_>>()
    ));
    app.quit();
    finish(&s)
}

/// Resource 1 of `kind` in `module`, copied out.
fn resource(module: HMODULE, kind: PCWSTR) -> Result<Vec<u8>, String> {
    // SAFETY: `module` is loaded; the resource's bytes are copied before
    // it is freed.
    unsafe {
        // Resource 1 as an integer name.
        let found = FindResourceW(module, PCWSTR(std::ptr::without_provenance(1)), kind);
        ensure!(!found.is_invalid(), "not found");
        let size = SizeofResource(module, found) as usize;
        let loaded = LoadResource(module, found).map_err(|e| format!("load: {e}"))?;
        let bytes = LockResource(loaded).cast::<u8>();
        ensure!(!bytes.is_null() && size > 0, "empty");
        Ok(std::slice::from_raw_parts(bytes, size).to_vec())
    }
}

// ------------------------------------------------------------------ proof

/// What [`show`] holds on screen.
#[derive(Debug, Clone, Copy)]
pub enum Show {
    /// The tray menu.
    Menu,
    /// The pointer over the tray icon: its tooltip.
    Tooltip,
    /// File Explorer showing wingspan.exe: its icon.
    ExeIcon,
    /// The tray menu of the update scenarios' test build, offering
    /// `Update to v9.9.9…` (needs `--fixtures`; see
    /// `scenarios_update::hold_update_menu`).
    UpdateMenu,
}

/// For screenshots: starts wingspan (excluding `game.exe`, with a window
/// of `Other App.exe` seen), holds `what` on screen for `hold`, then puts
/// everything back. `submenu` (`animation` or `excluded`) opens that
/// submenu of the menu, by clicking its item as a user does.
pub fn show(ctx: &Ctx, what: Show, hold: Duration, submenu: Option<&str>) -> Result<(), String> {
    if let Show::UpdateMenu = what {
        return crate::scenarios_update::hold_update_menu(ctx, hold);
    }
    let exe = renamed_driver(OTHER_EXE);
    let app = App::start_with(&ctx.app, Some("exclude = game.exe\n"));
    let s = Start::now();
    let _x = TestWindow::open_helper(
        "e2e proof",
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    );
    match what {
        Show::Menu => {
            let menu = open_menu(&app)?;
            if let Some(name) = submenu {
                let text = if name == "animation" {
                    "Animation"
                } else {
                    "Excluded apps"
                };
                let (handle, shown) = shown_menu(menu)?;
                let at = shown
                    .iter()
                    .position(|i| i.text == text)
                    .ok_or_else(|| format!("no {text} item"))?;
                let mut rect = RECT::default();
                // SAFETY: plain query; `rect` outlives it.
                unsafe { GetMenuItemRect(HWND::default(), handle, at as u32, &mut rect) }
                    .map_err(|e| format!("where {text} is: {e}"))?;
                click_at(middle(&rect));
                ensure!(
                    wait_until(TIMEOUT, || menus_shown(app.pid()).len() == 2),
                    "the {text} submenu does not open"
                );
            }
            println!("e2e: holding the menu for {} s", hold.as_secs());
            thread::sleep(hold);
            close_menu(&app)?;
        }
        Show::Tooltip => {
            // Windows 11 puts a new icon in the overflow, behind the
            // taskbar's ^ button, and then says the icon is where that
            // button is. Clicked, the overflow shows the icon, but where
            // Explorer then says it is need not be where the overflow
            // draws it (seen in the test VM: 45 px too low), so the
            // tooltip may not show.
            let window = app.window()?;
            let button = icon_rect(window)?;
            click_at(middle(&button));
            let rect = wait_for(TIMEOUT, || {
                let now = icon_rect(window)?;
                ensure!(now != button, "the overflow does not show the icon");
                Ok(now)
            })
            .unwrap_or(button);
            let at = middle(&rect);
            println!(
                "e2e: ^ button at {:?}, icon at {:?}",
                (button.left, button.top, button.right, button.bottom),
                (rect.left, rect.top, rect.right, rect.bottom)
            );
            // The tooltip shows when the pointer comes onto the icon and
            // goes again after a few seconds: the pointer comes onto it
            // anew every 2 s.
            println!("e2e: pointer on the icon for {} s", hold.as_secs());
            let holding = Instant::now();
            while holding.elapsed() < hold {
                move_to(POINT {
                    x: at.x - 40,
                    y: at.y,
                });
                thread::sleep(Duration::from_millis(200));
                move_to(at);
                thread::sleep(Duration::from_secs(2));
            }
            move_to(POINT {
                x: at.x - 300,
                y: at.y - 300,
            });
            if rect != button {
                // The overflow closes.
                chord(&[VK_ESCAPE]);
            }
        }
        Show::UpdateMenu => {}
        Show::ExeIcon => {
            let before = folder_windows();
            Command::new("explorer.exe")
                .arg(format!("/select,{}", ctx.app.display()))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("start explorer.exe: {e}"))?;
            let opened = wait_for(READY_TIMEOUT, || {
                folder_windows()
                    .into_iter()
                    .find(|w| !before.contains(w))
                    .ok_or_else(|| "no File Explorer window opened".to_owned())
            })?;
            println!("e2e: File Explorer open for {} s", hold.as_secs());
            thread::sleep(hold);
            // SAFETY: posting to a window; a stale handle just fails.
            let _ = unsafe { PostMessageW(opened, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
    app.quit();
    finish(&s)
}

/// File Explorer's folder windows.
fn folder_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, w!("CabinetWClass"), PCWSTR::null()) }
    {
        found.push(next);
        after = next;
    }
    found
}
