//! Tray scenarios (PRD section 6): `WM_COMMAND` posts with `wingspan::tray` ids; exe resources.

use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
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
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    RegCloseKey, RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW, HIGHCONTRASTW_FLAGS};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    GetDpiAwarenessContextForProcess,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSE_EVENT_FLAGS, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    NIN_SELECT, NINF_KEY, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowExW, FindWindowW, GWL_EXSTYLE, GetCursorPos,
    GetMenuItemCount, GetMenuItemInfoW, GetMenuItemRect, GetMenuState, GetMenuStringW, GetSubMenu,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, HMENU, IsWindowVisible, MENUITEMINFOW,
    MF_BYPOSITION, MF_CHECKED, MF_GRAYED, MF_HILITE, MFS_DEFAULT, MIIM_STATE, MN_GETHMENU,
    PostMessageW, RT_GROUP_ICON, RT_MANIFEST, SPI_GETHIGHCONTRAST, SPI_SETHIGHCONTRAST,
    SPIF_SENDCHANGE, SYSTEM_PARAMETERS_INFO_ACTION, SendMessageW, SystemParametersInfoW, WM_CLOSE,
    WM_COMMAND, WM_CONTEXTMENU, WS_EX_TOOLWINDOW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use wingspan::look::{Login, Panel, Target, layout};
use wingspan::settings::{Animation, RELOAD_EVERY, Settings, parse};
use wingspan::tray::{
    CMD_ANIM_MAC, CMD_ANIM_OFF, CMD_ANIM_SLIDE, CMD_CHECK_UPDATES_AUTO, CMD_EDIT_EXCLUDED,
    CMD_ENABLED, CMD_EXCLUDE_FIRST, CMD_OPEN_LOG, CMD_QUIT, ICON_ID, WM_TRAY,
};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_autostart::RunValueCleanup;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::scenarios_rules::*;
use crate::windows::*;

/// The driver copy whose window the menu scenarios exclude.
const OTHER_EXE: &str = "Other App.exe";

/// The packaged Notepad starts slowly under emulation.
const EDITOR_TIMEOUT: Duration = Duration::from_secs(20);

/// Windows may scan the new installed copy first (13 s once, in the VM).
const LOGIN_CHANGE: Duration = Duration::from_secs(30);

/// How long the icon may take to come back once Explorer has settled after a restart.
pub const ICON_BACK: Duration = Duration::from_secs(30);

/// Posts the menu's command `id` to wingspan's window, as the menu hands on what the user picked.
pub fn command(app: &App, id: u16) -> Result<(), String> {
    let window = app.window()?;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_COMMAND, WPARAM(usize::from(id)), LPARAM(0)) }
        .map_err(|e| format!("post command {id}: {e}"))
}

/// An error if it cannot be read or has a line wingspan would warn about.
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

/// Process `pid`'s visible tray menus (the menu and an open submenu), class `#32768`.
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

/// As Explorer does for a right click: hand wingspan the foreground (after an empty input), post.
pub fn open_menu(app: &App) -> Result<HWND, String> {
    open_menu_at(app, WM_CONTEXTMENU).map(|(menu, _, _)| menu)
}

/// A toast left up (the VM never gives the input dismissing it) can hold the foreground, eat Esc.
fn foreground_for_the_menu() -> Option<TestWindow> {
    let now = foreground();
    (!test_windows().contains(&now)).then(|| TestWindow::open("e2e menu focus"))
}

/// How long the menu window must stay put to count as placed (see [`menu_settles`]).
const MENU_STILL: Duration = Duration::from_millis(250);

/// Measured: Windows shows the menu window at (0, 0) briefly, placing it 9 to 77 ms later.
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

/// Hands wingspan the foreground as Explorer does for a click; returns the icon's middle (or the cursor).
fn ready_for_click(app: &App) -> Result<(POINT, Option<TestWindow>), String> {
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
    Ok((at, focus))
}

/// The icon's message with `event` at `at`, as Explorer posts it.
fn post_icon(app: &App, at: POINT, event: u32) -> Result<(), String> {
    let window = app.window()?;
    let point = ((at.y as u16 as usize) << 16) | at.x as u16 as usize;
    let event = ((ICON_ID as isize) << 16) | event as isize;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_TRAY, WPARAM(point), LPARAM(event)) }
        .map_err(|e| format!("post the icon's message: {e}"))
}

/// [`open_menu`] by the icon's `event`, plus the point it gave and where the menu first showed if it moved.
fn open_menu_at(app: &App, event: u32) -> Result<(HWND, POINT, Option<RECT>), String> {
    let (at, focus) = ready_for_click(app)?;
    post_icon(app, at, event)?;
    let menu = wait_for(TIMEOUT, || {
        menus_shown(app.pid())
            .first()
            .copied()
            .ok_or_else(|| "the tray menu does not show".to_owned())
    })?;
    // Not where Windows shows it for a moment while it opens: where it stays (see `menu_settles`).
    let (_, moved_from) = menu_settles(menu);
    drop(focus);
    Ok((menu, at, moved_from))
}

/// How far, in pixels, the menu's edges may be from where [`menu_is_at`] wants them.
const MENU_PLACE_TOLERANCE: i32 = 4;

/// Bottom at the point (or monitor bottom) or the taskbar's top, the point within its width.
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

/// Esc reaches the menu only if wingspan took the foreground, as a click elsewhere also needs.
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
    /// The menu's default item, drawn bold (`MFS_DEFAULT`).
    pub bold: bool,
    /// The items of its submenu.
    pub sub: Vec<Item>,
}

/// The items of `menu` (of any process).
fn items(menu: HMENU) -> Vec<Item> {
    // SAFETY: plain queries on a menu handle; a stale one just answers 0; `info` outlives its call.
    unsafe {
        (0..GetMenuItemCount(menu).max(0) as u32)
            .map(|at| {
                let mut text = [0u16; 256];
                let len = GetMenuStringW(menu, at, Some(&mut text), MF_BYPOSITION);
                let state = GetMenuState(menu, at, MF_BYPOSITION);
                let mut info = MENUITEMINFOW {
                    cbSize: size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_STATE,
                    ..Default::default()
                };
                let bold = GetMenuItemInfoW(menu, at, true, &mut info).is_ok()
                    && info.fState.contains(MFS_DEFAULT);
                let sub = GetSubMenu(menu, at as i32);
                Item {
                    text: String::from_utf16_lossy(&text[..len.max(0) as usize]),
                    ticked: state & MF_CHECKED.0 != 0,
                    grayed: state & MF_GRAYED.0 != 0,
                    bold,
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

/// Against PRD section 6's order and `settings`' ticks; returns `Excluded apps` with their ticks.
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
                "",
                "Start at login",
                "Updates",
                "",
                "Open log",
                "Show all windows",
                "Quit wingspan",
            ],
        "menu items {texts:?}"
    );
    ensure!(menu[0].grayed, "the version label can be picked");
    let ticks: Vec<bool> = [2, 6].iter().map(|&at| menu[at].ticked).collect();
    let want = [settings.enabled, settings.start_at_login];
    ensure!(
        ticks == want,
        "ticks of Enabled, Start at login: {ticks:?}, want {want:?}"
    );
    let updates: Vec<(&str, bool)> = menu[7]
        .sub
        .iter()
        .map(|i| (i.text.as_str(), i.ticked))
        .collect();
    let want = [
        ("Check automatically", settings.check_for_updates),
        ("Check now", false),
    ];
    ensure!(
        updates == want,
        "Updates submenu {updates:?}, want {want:?}"
    );
    let animation: Vec<(&str, bool)> = menu[3]
        .sub
        .iter()
        .map(|i| (i.text.as_str(), i.ticked))
        .collect();
    let want = [
        ("Mac-style", settings.animation == Animation::Mac),
        ("Slide", settings.animation == Animation::Slide),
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

/// Visible top-level windows whose title starts with `file_name` (`settings.ini - Notepad`).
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

/// Then closes it as a user does (or ends its process); returns what it was, for a note.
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

/// The driver's defaults (see [`defaults`]) with `change` made, as the menu scenarios leave them.
pub fn with(change: impl FnOnce(&mut Settings)) -> Settings {
    let mut settings = defaults();
    change(&mut settings);
    settings
}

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
    let (menu, at, moved_from) = open_menu_at(&app, WM_CONTEXTMENU)?;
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
    let no_dark = lines_starting("tray: no dark menus");
    ensure!(
        no_dark.is_empty(),
        "menus cannot follow dark mode: {no_dark:?}"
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

/// Enter or Space on the icon (`NIN_KEYSELECT`) opens the whole menu, never anything else.
pub fn keyboard_select_opens_menu(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let window = app.window()?;
    logs("tray: installed")?;
    wait_for(TIMEOUT, || icon_rect(window))?;
    let (menu, _, _) = open_menu_at(&app, NIN_SELECT | NINF_KEY)?;
    let shown = shown_menu(menu).and_then(|(_, items)| menu_shows(&items, &defaults()));
    close_menu(&app)?;
    shown?;
    app.quit();
    finish(&s)
}

/// The menu's own message loop hands wingspan the window's events: the engine keeps working.
pub fn menu_open_engine_keeps_working(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu open");
    maximize_by_api(&w);
    full_screen(&w)?;
    open_menu(&app)?;
    holds(OBSERVE, || {
        ensure!(
            !is_cloaked(w.hwnd()) && covers(w.frame(), w.monitor()),
            "opening the menu took the window off its full-screen space"
        );
        Ok(())
    })?;
    // Smaller without taking the focus: it ends full screen where it is.
    let monitor = w.monitor();
    w.place(monitor.left + 100, monitor.top + 80, 800, 600);
    ensure!(
        !menus_shown(app.pid()).is_empty(),
        "set-up: the menu closed before the window shrank"
    );
    let id = log_id(&w);
    wait_for(TIMEOUT, || {
        left_by(&id, "moved")?;
        at_start(&s)?;
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        ensure!(!w.is_maximized(), "the window is maximized");
        Ok(())
    })
    .map_err(|e| format!("shrunk while the menu is open: {e}"))?;
    let still_open = !menus_shown(app.pid()).is_empty();
    close_menu(&app)?;
    note(format!(
        "{}; the menu {} open after it",
        leave_lines(&id).join("; "),
        if still_open { "stayed" } else { "did not stay" }
    ));
    app.quit();
    finish(&s)
}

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

/// The submenu names wingspan's own slide "Slide"; each choice is saved and taken; the reload never reads the menu's saves.
pub fn menu_sets_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let dev = primary_screen().device;
    let menu = open_menu(&app)?;
    let labels = shown_menu(menu).map(|(_, items)| {
        items
            .get(3)
            .map(|animation| {
                animation
                    .sub
                    .iter()
                    .map(|i| i.text.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    close_menu(&app)?;
    let labels = labels?;
    ensure!(
        labels == ["Mac-style", "Slide", "Off"],
        "the Animation submenu reads {labels:?}, want [\"Mac-style\", \"Slide\", \"Off\"]"
    );
    let w = TestWindow::open("e2e menu animation");
    let mut notes = Vec::new();
    for (id, animation) in [
        (CMD_ANIM_SLIDE, Animation::Slide),
        (CMD_ANIM_MAC, Animation::Mac),
        (CMD_ANIM_OFF, Animation::Off),
    ] {
        command(&app, id)?;
        file_says(&app, &with(|set| set.animation = animation))?;
        let picked = Instant::now();
        if foreground() != w.hwnd() {
            w.activate();
        }
        let old = w.frame();
        maximize_by_api(&w);
        full_screen(&w).map_err(|e| format!("{animation:?}: {e}"))?;
        let shown = shown_lines(&dev).pop().unwrap_or_default();
        ensure!(
            animation != Animation::Slide || field(&shown, "how") == Some("slide"),
            "Slide: the enter was not a slide: {shown:?}"
        );
        notes.push(format!(
            "{animation:?}: entered {} ms after the command, how={}",
            picked.elapsed().as_millis(),
            field(&shown, "how").unwrap_or("?")
        ));
        leave_by_api(&w);
        left_full_screen(&w, old).map_err(|e| format!("{animation:?}: {e}"))?;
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

/// The settings file is deleted once wingspan runs, so no first-run question shows.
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

/// Start at login is left out: it writes the user's real `Run` value and hands over next start.
pub fn settings_survive_restart(ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver(OTHER_EXE);
    // Checking on at first (the default), so the menu turns it off and the restart does not check.
    let checking = wingspan::settings::render(&with(|x| x.check_for_updates = true));
    let app = App::start_with(&ctx.app, Some(&checking));
    let s = Start::now();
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("another app: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("another app: {e}"))?;
    finish(&s)
}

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
    // The file said so before this save too; its temporary file is gone once the save is over.
    wait_for(TIMEOUT, || {
        let saved = lines_starting("settings saved: ").len();
        ensure!(saved == 2, "{saved} `settings saved` lines, want 2");
        Ok(())
    })?;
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

pub fn menu_quit_runs_rule_8(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu quit");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    let pid = app.pid();
    command(&app, CMD_QUIT)?;
    let took = app
        .ends_within(quit_within())
        .ok_or_else(|| format!("still running {:?} after Quit", quit_within()))?;
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        shown_maximized(&s, &[("the window", &w, old)])?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after Quit: {e}"))?;
    let line = show_all_line("quit")?;
    ensure!(
        log_lines().last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        log_lines().last()
    );
    note(format!("ended {} ms after Quit; {line}", took.as_millis()));
    finish(&s)
}

pub fn menu_quit_from_open_menu(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e menu quit keys");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    let window = app.window()?;
    let menu = open_menu(&app)?;
    ensure!(
        foreground() == window,
        "set-up: wingspan's window does not have the foreground with the menu open (foreground: {})",
        foreground_text()
    );
    let (handle, shown) = shown_menu(menu)?;
    ensure!(
        shown.last().is_some_and(|i| i.text == "Quit wingspan"),
        "the menu does not end with Quit wingspan: {shown:?}"
    );
    let quit = (shown.len() - 1) as u32;
    chord(&[VK_UP]);
    wait_for(TIMEOUT, || {
        // SAFETY: plain query; a gone menu answers u32::MAX, MF_HILITE included: never "selected".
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
        .ends_within(quit_within())
        .ok_or_else(|| format!("still running {:?} after Quit", quit_within()))?;
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        shown_maximized(&s, &[("the window", &w, old)])?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after Quit: {e}"))?;
    let line = show_all_line("quit")?;
    ensure!(
        log_lines().last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        log_lines().last()
    );
    note(format!("ended {} ms after Enter; {line}", took.as_millis()));
    finish(&s)
}

/// `Show all windows`, picked by keyboard: everything shown, A maximized back, one space per screen; wingspan runs on.
pub fn menu_show_all_windows(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let b = TestWindow::open("e2e show all B");
    let c = TestWindow::open("e2e show all C");
    let a = TestWindow::open("e2e show all A");
    let old = a.rect();
    maximize_by_api(&a);
    full_screen(&a)?;
    let menu = open_menu(&app)?;
    let (handle, shown) = shown_menu(menu)?;
    let texts: Vec<&str> = shown.iter().map(|i| i.text.as_str()).collect();
    ensure!(
        texts.ends_with(&["Show all windows", "Quit wingspan"]),
        "the menu does not end with Show all windows, Quit wingspan: {texts:?}"
    );
    let at = (shown.len() - 2) as u32;
    // The first Up picks the last item (Quit), the second the one above it.
    chord(&[VK_UP]);
    chord(&[VK_UP]);
    wait_for(TIMEOUT, || {
        // SAFETY: plain query; a gone menu answers u32::MAX, MF_HILITE included: never "selected".
        let state = unsafe { GetMenuState(handle, at, MF_BYPOSITION) };
        ensure!(
            state != u32::MAX && state & MF_HILITE.0 != 0,
            "Up twice does not select Show all windows"
        );
        Ok(())
    })?;
    chord(&[VK_RETURN]);
    settles(|| {
        shown_maximized(&s, &[("A", &a, old)])?;
        for (name, w) in [("B", &b), ("C", &c)] {
            ensure!(!is_cloaked(w.hwnd()), "{name} is cloaked");
        }
        for screen in screens() {
            let strip = strip_of(&screen.device);
            // No line: that screen never had a second space.
            ensure!(
                strip.as_ref().is_none_or(|x| x.spaces.len() == 1),
                "the last `spaces: {}` line says {strip:?}, want one space",
                screen.device
            );
        }
        ensure!(app.is_running(), "wingspan ended");
        Ok(())
    })
    .map_err(|e| format!("after Show all windows: {e}"))?;
    let line = show_all_line("menu")?;
    still_enters(&s, &a).map_err(|e| format!("after Show all windows: {e}"))?;
    note(line);
    app.quit();
    finish(&s)
}

/// Process `pid`'s flyout windows, shown or not, and whether each is visible.
fn flyouts(pid: u32) -> Vec<(HWND, bool)> {
    let class = HSTRING::from(wingspan::flyout::CLASS);
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries; `class` outlives them.
    while let Ok(next) = unsafe { FindWindowExW(HWND::default(), after, &class, PCWSTR::null()) } {
        if window_pid(next) == pid {
            // SAFETY: plain query.
            found.push((next, unsafe { IsWindowVisible(next) }.as_bool()));
        }
        after = next;
    }
    found
}

fn flyouts_shown(pid: u32) -> Vec<HWND> {
    flyouts(pid)
        .into_iter()
        .filter_map(|(window, shown)| shown.then_some(window))
        .collect()
}

/// A left click on the icon (`NIN_SELECT`); the flyout must take the foreground, where keys go.
pub fn open_flyout(app: &App) -> Result<HWND, String> {
    let (at, focus) = ready_for_click(app)?;
    post_icon(app, at, NIN_SELECT)?;
    let flyout = flyout_shows(app);
    drop(focus);
    flyout
}

fn flyout_shows(app: &App) -> Result<HWND, String> {
    let flyout = wait_for(TIMEOUT, || {
        flyouts_shown(app.pid())
            .first()
            .copied()
            .ok_or_else(|| "the flyout does not show".to_owned())
    })?;
    ensure!(
        wait_until(TIMEOUT, || foreground() == flyout),
        "the flyout does not have the foreground (foreground: {})",
        foreground_text()
    );
    Ok(flyout)
}

/// Its window is gone, not just hidden.
fn flyout_closes(app: &App, how: &str) -> Result<(), String> {
    ensure!(
        wait_until(TIMEOUT, || flyouts(app.pid()).is_empty()),
        "{how} does not close the flyout"
    );
    Ok(())
}

fn window_rect(window: HWND) -> Result<RECT, String> {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    unsafe { GetWindowRect(window, &mut rect) }.map_err(|e| format!("where the window is: {e}"))?;
    Ok(rect)
}

fn work_area(at: POINT) -> Result<RECT, String> {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `monitor` outlives them.
    let found = unsafe {
        GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
    };
    ensure!(found, "no monitor at {at:?}");
    Ok(monitor.rcWork)
}

/// The middle of `target` on screen, where `look::layout` puts it in the flyout `flyout`.
fn flyout_point(flyout: HWND, target: Target) -> Result<POINT, String> {
    // Only an offer or a problem moves things; neither is there in these scenarios.
    let panel = Panel {
        version: String::new(),
        offer: None,
        problem: false,
        enabled: true,
        animation: Animation::Off,
        excluded: 0,
        login: Login::Off,
        check_for_updates: false,
    };
    let (whole, spots) = layout(&panel);
    let spot = spots
        .iter()
        .find(|s| s.target == target)
        .ok_or_else(|| format!("no {target:?} in the flyout"))?;
    let rect = window_rect(flyout)?;
    let scale = (rect.right - rect.left) as f32 / whole.w;
    Ok(POINT {
        x: rect.left + ((spot.area.x + spot.area.w / 2.0) * scale).round() as i32,
        y: rect.top + ((spot.area.y + spot.area.h / 2.0) * scale).round() as i32,
    })
}

pub fn flyout_opens_and_esc_closes(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let window = app.window()?;
    logs("tray: installed")?;
    let icon = wait_for(TIMEOUT, || icon_rect(window))?;
    let flyout = open_flyout(&app)?;
    logs("tray: flyout shown")?;
    let rect = window_rect(flyout)?;
    let work = work_area(middle(&icon))?;
    ensure!(
        rect.left >= work.left
            && rect.top >= work.top
            && rect.right <= work.right
            && rect.bottom <= work.bottom,
        "the flyout at {:?} is not inside the work area {:?}",
        (rect.left, rect.top, rect.right, rect.bottom),
        (work.left, work.top, work.right, work.bottom)
    );
    chord(&[VK_ESCAPE]);
    flyout_closes(&app, "Esc")?;
    logs("tray: flyout closed")?;
    // A click elsewhere closes it too.
    open_flyout(&app)?;
    let w = TestWindow::open("e2e flyout elsewhere");
    if foreground() != w.hwnd() {
        w.activate();
    }
    flyout_closes(&app, "a click on another window")?;
    ensure!(
        count("tray: flyout shown") == 2 && count("tray: flyout closed") == 2,
        "want two `tray: flyout shown` and two `tray: flyout closed` lines: {:?}",
        log_lines()
    );
    note(format!(
        "icon at ({}, {})-({}, {}); flyout at ({}, {})-({}, {}); work area to ({}, {})",
        icon.left,
        icon.top,
        icon.right,
        icon.bottom,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        work.right,
        work.bottom
    ));
    app.quit();
    finish(&s)
}

/// No update is offered: focus starts on the Enabled switch.
pub fn flyout_keys_reach_commands(ctx: &Ctx) -> Result<(), String> {
    let start = with(|x| x.animation = Animation::Off);
    let app = App::start_with(&ctx.app, Some(&wingspan::settings::render(&start)));
    let s = Start::now();
    let pid = app.pid();
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    let flyout = open_flyout(&app)?;
    // Opened by mouse, no part shows the focus: the first key only shows it.
    chord(&[VK_SPACE]);
    let acted = || log_lines().into_iter().find(|l| l.starts_with("menu: "));
    ensure!(
        !wait_until(Duration::from_millis(700), || acted().is_some()),
        "the first Space acted with no focus shown: {:?}",
        acted()
    );
    chord(&[VK_SPACE]);
    logs("menu: enabled=false").map_err(|e| format!("the second Space: {e}"))?;
    chord(&[VK_TAB]);
    chord(&[VK_LEFT]);
    logs("menu: animation=slide").map_err(|e| format!("Tab, Left: {e}"))?;
    ensure!(
        flyouts_shown(pid) == [flyout],
        "the flyout closed after a switch or the picker"
    );
    chord(&[VK_ESCAPE]);
    flyout_closes(&app, "Esc")?;
    file_says(
        &app,
        &Settings {
            enabled: false,
            animation: Animation::Slide,
            ..start
        },
    )?;
    app.quit();
    finish(&s)
}

/// Clicks on a switch and the picker act and keep it open; Excluded apps opens its popup over it.
pub fn flyout_clicks_reach_commands(ctx: &Ctx) -> Result<(), String> {
    let start = with(|x| x.animation = Animation::Off);
    let app = App::start_with(&ctx.app, Some(&wingspan::settings::render(&start)));
    let s = Start::now();
    let pid = app.pid();
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    let flyout = open_flyout(&app)?;
    for (target, line) in [
        (Target::Enabled, "menu: enabled=false"),
        (Target::Animation(Animation::Slide), "menu: animation=slide"),
    ] {
        click_at(flyout_point(flyout, target)?);
        logs(line).map_err(|e| format!("a click on {target:?}: {e}"))?;
        ensure!(
            flyouts_shown(pid) == [flyout],
            "the flyout closed after a click on {target:?}"
        );
    }
    file_says(
        &app,
        &Settings {
            enabled: false,
            animation: Animation::Slide,
            ..start
        },
    )?;
    click_at(flyout_point(flyout, Target::Excluded)?);
    let popup = wait_for(TIMEOUT, || {
        menus_shown(pid)
            .first()
            .copied()
            .ok_or_else(|| "a click on Excluded apps opens no popup".to_owned())
    })?;
    let (_, items) = shown_menu(popup)?;
    ensure!(
        items.last().is_some_and(|i| i.text == "Edit list…"),
        "the popup is not Excluded apps: {items:?}"
    );
    ensure!(
        flyouts_shown(pid) == [flyout],
        "the flyout closed when Excluded apps opened"
    );
    chord(&[VK_ESCAPE]);
    ensure!(
        wait_until(TIMEOUT, || menus_shown(pid).is_empty()),
        "Esc does not close Excluded apps"
    );
    ensure!(
        wait_until(TIMEOUT, || foreground() == flyout),
        "the flyout does not get the foreground back after Excluded apps (foreground: {})",
        foreground_text()
    );
    chord(&[VK_ESCAPE]);
    flyout_closes(&app, "Esc after Excluded apps")?;
    app.quit();
    finish(&s)
}

/// A click on the icon closes an open flyout; a double click opens one, once.
pub fn flyout_click_toggles(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let pid = app.pid();
    let icon = wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    open_flyout(&app)?;
    logs("tray: flyout shown")?;
    thread::sleep(Duration::from_millis(500));
    // No `ready_for_click`: its window would take the foreground and close the flyout first.
    post_icon(&app, middle(&icon), NIN_SELECT)?;
    // A double click on the open flyout: its second click, well inside 300 ms of the first.
    thread::sleep(Duration::from_millis(60));
    post_icon(&app, middle(&icon), NIN_SELECT)?;
    flyout_closes(&app, "a second click on the icon")?;
    thread::sleep(Duration::from_millis(500));
    ensure!(
        flyouts(pid).is_empty(),
        "the flyout opened again after the click that closed it"
    );
    let (at, focus) = ready_for_click(&app)?;
    post_icon(&app, at, NIN_SELECT)?;
    thread::sleep(Duration::from_millis(30));
    post_icon(&app, at, NIN_SELECT)?;
    let flyout = flyout_shows(&app);
    drop(focus);
    let flyout = flyout?;
    thread::sleep(Duration::from_millis(500));
    let all = flyouts(pid);
    ensure!(
        all == [(flyout, true)],
        "after a double click: flyouts {all:?}, want one shown"
    );
    ensure!(
        count("tray: flyout shown") == 2 && count("tray: flyout closed") == 1,
        "want two `tray: flyout shown` lines and one `tray: flyout closed`: {:?}",
        log_lines()
    );
    chord(&[VK_ESCAPE]);
    flyout_closes(&app, "Esc")?;
    app.quit();
    finish(&s)
}

/// Checking on at first, so Space on Check for updates turns it off; no update is offered.
pub fn flyout_keys_reach_updates_and_log(ctx: &Ctx) -> Result<(), String> {
    let start = with(|x| {
        x.animation = Animation::Off;
        x.check_for_updates = true;
    });
    let app = App::start_with(&ctx.app, Some(&wingspan::settings::render(&start)));
    let s = Start::now();
    let pid = app.pid();
    close_editors("wingspan.log");
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    let flyout = open_flyout(&app)?;
    // Enabled, the picker, Excluded apps, Start at login: Check for updates is the fifth stop, as the first key only shows the focus.
    for _ in 0..5 {
        chord(&[VK_TAB]);
    }
    chord(&[VK_SPACE]);
    logs("menu: check_for_updates=false").map_err(|e| format!("Space: {e}"))?;
    ensure!(
        flyouts_shown(pid) == [flyout],
        "the flyout closed after Check for updates"
    );
    file_says(
        &app,
        &Settings {
            check_for_updates: false,
            ..start
        },
    )?;
    // Show all windows, Settings, Docs, Check now, then Open log.
    for _ in 0..5 {
        chord(&[VK_TAB]);
    }
    chord(&[VK_RETURN]);
    flyout_closes(&app, "Open log")?;
    let editor = editor_shows("wingspan.log")?;
    let log = app_log().ok_or("no log")?;
    logs(&format!("menu: opened {}", log.display()))?;
    note(format!("wingspan.log in {editor}"));
    app.quit();
    finish(&s)
}

/// Show all windows brings a hidden window back; Settings opens the file. Both close the flyout.
pub fn flyout_shows_all_and_opens_settings(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let home = TestWindow::open("e2e flyout home");
    let w = TestWindow::open("e2e flyout show all");
    maximize_by_api(&w);
    full_screen(&w)?;
    ensure!(
        hidden_by_shell(home.hwnd()),
        "set-up: the home window is not hidden"
    );
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    let flyout = open_flyout(&app)?;
    click_at(flyout_point(flyout, Target::ShowAll)?);
    flyout_closes(&app, "Show all windows")?;
    logs("menu: show all windows")?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(home.hwnd()), "the home window is still hidden");
        ensure!(!is_cloaked(w.hwnd()), "the full-screen window is hidden");
        Ok(())
    })?;
    close_editors("settings.ini");
    let flyout = open_flyout(&app)?;
    shoot("panel");
    click_at(flyout_point(flyout, Target::Settings)?);
    flyout_closes(&app, "Settings")?;
    let editor = editor_shows("settings.ini")?;
    logs(&format!("menu: opened {}", app.settings_file().display()))?;
    note(format!("settings.ini in {editor}"));
    app.quit();
    finish(&s)
}

/// wingspan quits with the flyout open: the flyout goes with its window, logged once.
pub fn flyout_open_at_quit(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let pid = app.pid();
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    open_flyout(&app)?;
    let took = app.quit();
    ensure!(!process_alive(pid), "process {pid} still exists");
    ensure!(flyouts(pid).is_empty(), "a flyout window remains");
    ensure!(
        count("tray: flyout closed") == 1,
        "want one `tray: flyout closed` line: {:?}",
        log_lines()
    );
    ensure!(
        log_lines().last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        log_lines().last()
    );
    note(format!("ended {} ms after WM_CLOSE", took.as_millis()));
    finish(&s)
}

const ICON_SETTINGS: &str = r"Control Panel\NotifyIconSettings";

/// The `NotifyIconSettings` subkey Explorer keeps for the icon of `exe`.
fn icon_settings(exe: &Path) -> Option<String> {
    let want = std::path::absolute(exe)
        .ok()?
        .to_string_lossy()
        .into_owned();
    let mut key = HKEY::default();
    // SAFETY: plain calls; the key opened here is closed below; buffers outlive their calls.
    unsafe {
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(ICON_SETTINGS),
            0,
            KEY_READ,
            &mut key,
        );
        if opened.is_err() {
            return None;
        }
        let mut found = None;
        for index in 0.. {
            let mut name = [0u16; 64];
            let mut len = name.len() as u32;
            let listed = RegEnumKeyExW(
                key,
                index,
                PWSTR(name.as_mut_ptr()),
                &mut len,
                None,
                PWSTR::null(),
                None,
                None,
            );
            if listed.is_err() {
                break;
            }
            let name = String::from_utf16_lossy(&name[..len as usize]);
            let mut path = [0u16; 520];
            let mut size = size_of_val(&path) as u32;
            let read = RegGetValueW(
                key,
                &HSTRING::from(name.as_str()),
                w!("ExecutablePath"),
                RRF_RT_REG_SZ,
                None,
                Some(path.as_mut_ptr().cast()),
                Some(&mut size),
            );
            if read.is_err() {
                continue;
            }
            let len = (size as usize / 2).saturating_sub(1).min(path.len());
            if String::from_utf16_lossy(&path[..len]).eq_ignore_ascii_case(&want) {
                found = Some(name);
                break;
            }
        }
        let _ = RegCloseKey(key);
        found
    }
}

/// Sets `IsPromoted` (shown on the taskbar, not among the hidden icons) of the icon settings `name`.
fn set_promoted(name: &str, value: Option<u32>) -> Result<(), String> {
    let key = HSTRING::from(format!(r"{ICON_SETTINGS}\{name}"));
    // SAFETY: the data outlives the call.
    let done = unsafe {
        match value {
            Some(value) => RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &key,
                w!("IsPromoted"),
                REG_DWORD.0,
                Some((&raw const value).cast()),
                size_of::<u32>() as u32,
            ),
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, w!("IsPromoted")),
        }
    };
    done.ok()
        .map_err(|e| format!("set IsPromoted of {name} to {value:?}: {e}"))
}

fn promoted(name: &str) -> Option<u32> {
    let key = HSTRING::from(format!(r"{ICON_SETTINGS}\{name}"));
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: `value` holds `size` bytes; both outlive the call.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            w!("IsPromoted"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    read.is_ok().then_some(value)
}

/// Puts the icon back where the user had it.
struct PromotedBack(String, Option<u32>);

impl Drop for PromotedBack {
    fn drop(&mut self) {
        let _ = set_promoted(&self.0, self.1);
    }
}

/// Real clicks on the icon, shown on the taskbar for this: a double click opens one flyout that stays.
pub fn flyout_real_double_click(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let pid = app.pid();
    let window = app.window()?;
    let before = wait_for(TIMEOUT, || icon_rect(window))?;
    let settings = wait_for(TIMEOUT, || {
        icon_settings(&ctx.app).ok_or_else(|| "Explorer keeps no settings for the icon".to_owned())
    })?;
    let _back = PromotedBack(settings.clone(), promoted(&settings));
    set_promoted(&settings, Some(1))?;
    // Explorer moves the icon onto the taskbar once the pointer passes over the tray.
    move_to(middle(&before));
    thread::sleep(Duration::from_secs(2));
    let icon = icon_rect(window)?;
    let at = middle(&icon);
    double_click_at(at);
    let flyout =
        flyout_shows(&app).map_err(|e| format!("{e} (is the icon on the taskbar? at {icon:?})"))?;
    thread::sleep(Duration::from_millis(500));
    let all = flyouts(pid);
    ensure!(
        all == [(flyout, true)] && foreground() == flyout,
        "500 ms after a double click: flyouts {all:?}, foreground {}",
        foreground_text()
    );
    ensure!(
        count("tray: flyout shown") == 1 && count("tray: flyout closed") == 0,
        "a double click opened or closed it more than once: {:?}",
        log_lines()
    );
    // One click on the icon closes it, for good.
    click_at(at);
    flyout_closes(&app, "a click on the icon")?;
    thread::sleep(Duration::from_millis(500));
    ensure!(
        flyouts(pid).is_empty(),
        "the flyout opened again after the click that closed it"
    );
    move_to(POINT {
        x: at.x - 300,
        y: at.y - 300,
    });
    note(format!(
        "double-clicked the icon on the taskbar at ({}, {})-({}, {})",
        icon.left, icon.top, icon.right, icon.bottom
    ));
    app.quit();
    finish(&s)
}

pub fn flyout_quit_runs_rule_8(ctx: &Ctx) -> Result<(), String> {
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e flyout quit");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w)?;
    wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    open_flyout(&app)?;
    let pid = app.pid();
    // The first shows the focus, the second goes back round to Quit.
    chord(&[VK_SHIFT, VK_TAB]);
    chord(&[VK_SHIFT, VK_TAB]);
    chord(&[VK_RETURN]);
    let took = app
        .ends_within(quit_within())
        .ok_or_else(|| format!("still running {:?} after Quit", quit_within()))?;
    ensure!(!process_alive(pid), "process {pid} still exists");
    settles(|| {
        shown_maximized(&s, &[("the window", &w, old)])?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .map_err(|e| format!("after Quit: {e}"))?;
    let line = show_all_line("quit")?;
    let lines = log_lines();
    let closed = lines.iter().position(|l| l == "tray: flyout closed");
    let quit = lines.iter().position(|l| l == "quit");
    ensure!(
        closed.is_some() && closed < quit,
        "no `tray: flyout closed` before `quit`: {lines:?}"
    );
    ensure!(
        lines.last().map(String::as_str) == Some("quit"),
        "last log line {:?}, want \"quit\"",
        lines.last()
    );
    note(format!("ended {} ms after Enter; {line}", took.as_millis()));
    finish(&s)
}

/// A right click opens the menu, and closes a flyout that is open.
pub fn right_click_still_opens_menu(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let pid = app.pid();
    let icon = wait_for(TIMEOUT, || icon_rect(app.window()?))?;
    open_menu(&app)?;
    let alone = holds(Duration::from_millis(500), || {
        ensure!(flyouts(pid).is_empty(), "a flyout shows with the menu");
        Ok(())
    });
    close_menu(&app)?;
    alone?;
    open_flyout(&app)?;
    // wingspan has the foreground already; `ready_for_click` would take it and close the flyout.
    post_icon(&app, middle(&icon), WM_CONTEXTMENU)?;
    let menu = wait_for(TIMEOUT, || {
        menus_shown(pid)
            .first()
            .copied()
            .ok_or_else(|| "the menu does not show over the flyout".to_owned())
    });
    let gone = flyout_closes(&app, "the menu");
    close_menu(&app)?;
    menu?;
    gone?;
    app.quit();
    finish(&s)
}

/// A second `tray: installed` line, and Explorer knows where the icon is.
pub fn icon_back(window: HWND) -> Result<(), String> {
    ensure!(
        count("tray: installed") == 2,
        "{} `tray: installed` lines, want 2",
        count("tray: installed")
    );
    icon_rect(window).map(|_| ())
}

/// Watches for [`icon_back`] on its own thread while the driver waits for Explorer; stops on drop.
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

/// A `tray: icon …` line is logged only once Explorer took the picture asked for.
pub fn tray_picture_follows_pause(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    logs("tray: installed")?;
    command(&app, CMD_ENABLED)?;
    logs("tray: icon paused")?;
    command(&app, CMD_ENABLED)?;
    logs("tray: icon working")?;
    let pictures = lines_starting("tray: icon ");
    ensure!(
        pictures == ["tray: icon paused", "tray: icon working"],
        "want the paused picture, then the logo again: {pictures:?}"
    );
    app.quit();
    finish(&s)
}

pub fn tray_picture_survives_explorer_restart(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    let window = app.window()?;
    logs("tray: installed")?;
    command(&app, CMD_ENABLED)?;
    logs("tray: icon paused")?;
    let away = restart_shell()?;
    wait_for(ICON_BACK, || icon_back(window))
        .map_err(|e| format!("after Explorer restarted: {e}"))?;
    wait_for(TIMEOUT, || {
        let lines = log_lines();
        let installed = lines.iter().rposition(|l| l == "tray: installed");
        let paused = lines.iter().rposition(|l| l == "tray: icon paused");
        ensure!(
            count("tray: icon paused") == 2 && paused > installed,
            "want a second `tray: icon paused` after the second `tray: installed`: {lines:?}"
        );
        Ok(())
    })?;
    command(&app, CMD_ENABLED)?;
    logs("tray: icon working")?;
    note(away.to_string());
    app.quit();
    finish(&s)
}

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
    // The logo (1) and the tray's paused, problem and update pictures (2 to 4).
    let groups: Vec<_> = (1..=4)
        .map(|id| (id, resource(module, RT_GROUP_ICON, id)))
        .collect();
    let manifest = resource(module, RT_MANIFEST, 1);
    // SAFETY: the module loaded above; nothing points into it any more.
    let _ = unsafe { FreeLibrary(module) };
    let want: Vec<(u32, u32)> = [16, 20, 24, 32, 48, 256].map(|n| (n, n)).to_vec();
    for (id, group) in groups {
        let group = group.map_err(|e| format!("icon group {id}: {e}"))?;
        // GRPICONDIR: reserved, type, count; then 14 bytes per size: width (0 means 256), height.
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
        ensure!(
            sizes == want,
            "icon group {id}: sizes {sizes:?}, want {want:?}"
        );
    }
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
        "version {version}; icon groups 1 to 4, each sized {:?}",
        want.iter().map(|&(side, _)| side).collect::<Vec<_>>()
    ));
    app.quit();
    finish(&s)
}

/// Resource `id` of `kind` in `module`, copied out.
fn resource(module: HMODULE, kind: PCWSTR, id: u16) -> Result<Vec<u8>, String> {
    // SAFETY: `module` is loaded; the resource's bytes are copied before it is freed.
    unsafe {
        // The id as an integer name.
        let found = FindResourceW(
            module,
            PCWSTR(std::ptr::without_provenance(usize::from(id))),
            kind,
        );
        ensure!(!found.is_invalid(), "not found");
        let size = SizeofResource(module, found) as usize;
        let loaded = LoadResource(module, found).map_err(|e| format!("load: {e}"))?;
        let bytes = LockResource(loaded).cast::<u8>();
        ensure!(!bytes.is_null() && size > 0, "empty");
        Ok(std::slice::from_raw_parts(bytes, size).to_vec())
    }
}

/// What [`show`] holds on screen.
#[derive(Debug, Clone, Copy)]
pub enum Show {
    Menu,
    /// The pointer over the tray icon: its tooltip.
    Tooltip,
    /// File Explorer showing wingspan.exe: its icon.
    ExeIcon,
    /// The update test build's menu offering `Update to v9.9.9…` (needs `--fixtures`).
    UpdateMenu,
    /// The flyout, after pressing what is given.
    Flyout(Option<Press>),
    /// The update test build's flyout offering `Update to 9.9.9` (needs `--fixtures`).
    UpdateFlyout,
    /// One wingspan while Windows goes dark, then light, then dark: the menu twice, the flyout once.
    ThemeSwitch,
    /// High Contrast on: a left click opens the menu.
    HighContrast,
}

/// What [`Show::Flyout`] presses before it holds.
#[derive(Debug, Clone, Copy)]
pub enum Press {
    /// Its Excluded apps row: the popup over the flyout.
    Excluded,
    /// Its Start at login switch, which waits while the change is made (writes the real `Run` value).
    StartAtLogin,
}

/// For screenshots: holds `what` on screen for `hold`; `submenu` opens that submenu by clicking it.
pub fn show(ctx: &Ctx, what: Show, hold: Duration, submenu: Option<&str>) -> Result<(), String> {
    match what {
        Show::UpdateMenu => return crate::scenarios_update::hold_update_menu(ctx, hold),
        Show::UpdateFlyout => return crate::scenarios_update::hold_update_flyout(ctx, hold),
        _ => {}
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
                let text = match name {
                    "animation" => "Animation",
                    "updates" => "Updates",
                    _ => "Excluded apps",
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
            // Windows 11 puts a new icon in the overflow and may misreport where (45 px off, VM).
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
            // A tooltip shows on hover and fades after seconds: the pointer comes back every 2 s.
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
        Show::ThemeSwitch => theme_switch(&app, hold)?,
        Show::HighContrast => high_contrast_click(&app, hold)?,
        Show::Flyout(press) => {
            let _cleanup = matches!(press, Some(Press::StartAtLogin)).then_some(RunValueCleanup);
            let flyout = open_flyout(&app)?;
            match press {
                Some(Press::Excluded) => click_at(flyout_point(flyout, Target::Excluded)?),
                Some(Press::StartAtLogin) => {
                    click_at(flyout_point(flyout, Target::StartAtLogin)?);
                }
                None => {}
            }
            println!("e2e: holding the flyout for {} s", hold.as_secs());
            thread::sleep(hold);
            close_flyout(&app)?;
            if let Some(Press::StartAtLogin) = press {
                // Off again once the change is made, as `menu_toggles_start_at_login` leaves it.
                let on = wait_until(LOGIN_CHANGE, || count("menu: start_at_login=true") > 0);
                ensure!(on, "start at login did not turn on");
                command(&app, wingspan::tray::CMD_START_AT_LOGIN)?;
                let off = wait_until(LOGIN_CHANGE, || count("menu: start_at_login=false") > 0);
                ensure!(off, "start at login did not turn off again");
            }
        }
        Show::UpdateMenu | Show::UpdateFlyout => {}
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

const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
const SYSTEM_LIGHT: PCWSTR = w!("SystemUsesLightTheme");

/// Windows mode as the registry says; `None` when the value is missing.
pub(crate) fn windows_light() -> Option<u32> {
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    // SAFETY: `value` holds `size` bytes; both outlive the call.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            SYSTEM_LIGHT,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    read.is_ok().then_some(value)
}

fn set_windows_light(value: Option<u32>) -> Result<(), String> {
    // SAFETY: the data outlives the call.
    let done = unsafe {
        match value {
            Some(value) => RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PERSONALIZE,
                SYSTEM_LIGHT,
                REG_DWORD.0,
                Some((&raw const value).cast()),
                size_of::<u32>() as u32,
            ),
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, PERSONALIZE, SYSTEM_LIGHT),
        }
    };
    done.ok()
        .map_err(|e| format!("set SystemUsesLightTheme to {value:?}: {e}"))
}

/// Puts Windows mode back as it was.
struct ThemeBack(Option<u32>);

impl Drop for ThemeBack {
    fn drop(&mut self) {
        let _ = set_windows_light(self.0);
    }
}

fn looks_dark(rgb: u32) -> bool {
    let channel = |shift: u32| (rgb >> shift) & 0xFF;
    channel(16) + channel(8) + channel(0) < 3 * 128
}

/// Inside the window's 1 px edge, away from any item.
fn background(window: HWND) -> Result<u32, String> {
    let rect = window_rect(window)?;
    Ok(colour_at(POINT {
        x: rect.left + 4,
        y: rect.top + 4,
    }))
}

fn theme_switch(app: &App, hold: Duration) -> Result<(), String> {
    let _back = ThemeBack(windows_light());
    for (light, word) in [(0, "dark"), (1, "light")] {
        set_windows_light(Some(light))?;
        let menu = open_menu(app)?;
        let colour = background(menu)?;
        println!("e2e: the menu, Windows {word}: background #{colour:06X}; holding");
        thread::sleep(hold);
        close_menu(app)?;
        ensure!(
            looks_dark(colour) == (light == 0),
            "the menu is not {word} with Windows {word}: #{colour:06X}"
        );
    }
    let flyout = open_flyout(app)?;
    let colour = background(flyout)?;
    println!("e2e: the flyout, Windows light: background #{colour:06X}; holding");
    ensure!(
        !looks_dark(colour),
        "the flyout is not light: #{colour:06X}"
    );
    thread::sleep(hold);
    set_windows_light(Some(0))?;
    let switched = Instant::now();
    let dark = wait_until(TIMEOUT, || background(flyout).is_ok_and(looks_dark));
    let colour = background(flyout)?;
    println!(
        "e2e: the flyout, Windows dark: background #{colour:06X} after {} ms; holding",
        switched.elapsed().as_millis()
    );
    thread::sleep(hold);
    close_flyout(app)?;
    ensure!(dark, "the flyout did not turn dark: #{colour:06X}");
    Ok(())
}

/// Leaves High Contrast with the flags it had (its hotkey's too), then puts the theme names back.
struct ContrastBack {
    flags: HIGHCONTRASTW_FLAGS,
    names: Vec<(&'static str, Vec<u16>)>,
    /// High Contrast was turned on: leave it, and wait for Windows to write its names first.
    on: bool,
}

impl Drop for ContrastBack {
    fn drop(&mut self) {
        if self.on {
            let _ = high_contrast(SPI_SETHIGHCONTRAST, self.flags, None);
            thread::sleep(Duration::from_secs(8));
        }
        for (value, name) in &self.names {
            set_contrast_name(value, name);
        }
    }
}

/// Gets (the flags given are ignored) or sets High Contrast's flags, and with `scheme` its colours.
fn high_contrast(
    action: SYSTEM_PARAMETERS_INFO_ACTION,
    flags: HIGHCONTRASTW_FLAGS,
    scheme: Option<&str>,
) -> Result<HIGHCONTRASTW_FLAGS, String> {
    let mut name: Vec<u16> = scheme
        .unwrap_or_default()
        .encode_utf16()
        .chain([0])
        .collect();
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        dwFlags: flags,
        lpszDefaultScheme: if scheme.is_some() {
            PWSTR(name.as_mut_ptr())
        } else {
            PWSTR::null()
        },
    };
    // SAFETY: `contrast` holds `cbSize` bytes; it and `name` outlive the call.
    unsafe {
        SystemParametersInfoW(
            action,
            contrast.cbSize,
            Some((&raw mut contrast).cast()),
            SPIF_SENDCHANGE,
        )
    }
    .map_err(|e| format!("High Contrast flags {:#x}: {e}", flags.0))?;
    Ok(contrast.dwFlags)
}

const CONTRAST_KEY: PCWSTR = w!("Control Panel\\Accessibility\\HighContrast");
/// Windows writes all three when High Contrast goes on or off.
const CONTRAST_NAMES: [&str; 3] = [
    "High Contrast Scheme",
    "Previous High Contrast Scheme MUI Value",
    "Previous High Contrast Scheme MUI Ptr",
];

fn contrast_name(value: &str) -> Option<Vec<u16>> {
    let mut buffer = [0u16; 260];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: `buffer` holds `size` bytes; both outlive the call.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            CONTRAST_KEY,
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    read.is_ok()
        .then(|| buffer[..(size as usize / 2).min(buffer.len())].to_vec())
}

fn set_contrast_name(value: &str, name: &[u16]) {
    // SAFETY: the data outlives the call.
    let _ = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            CONTRAST_KEY,
            &HSTRING::from(value),
            REG_SZ.0,
            Some(name.as_ptr().cast()),
            (name.len() * 2) as u32,
        )
    };
}

/// With Windows dark, in a light contrast theme: the menu takes the contrast colours, not dark mode's.
fn high_contrast_click(app: &App, hold: Duration) -> Result<(), String> {
    let _theme = ThemeBack(windows_light());
    set_windows_light(Some(0))?;
    let before = high_contrast(SPI_GETHIGHCONTRAST, HIGHCONTRASTW_FLAGS(0), None)?;
    let mut back = ContrastBack {
        flags: HIGHCONTRASTW_FLAGS(before.0 & !HCF_HIGHCONTRASTON.0),
        names: CONTRAST_NAMES
            .iter()
            .filter_map(|&value| Some((value, contrast_name(value)?)))
            .collect(),
        on: false,
    };
    // The light contrast theme, so a dark menu would show.
    let white: Vec<u16> = "High Contrast White".encode_utf16().chain([0]).collect();
    set_contrast_name(CONTRAST_NAMES[0], &white);
    back.on = true;
    high_contrast(
        SPI_SETHIGHCONTRAST,
        HIGHCONTRASTW_FLAGS(before.0 | HCF_HIGHCONTRASTON.0),
        Some("High Contrast White"),
    )?;
    // Windows takes a moment to repaint everything in its contrast colours.
    thread::sleep(Duration::from_secs(5));
    let (at, focus) = ready_for_click(app)?;
    post_icon(app, at, NIN_SELECT)?;
    let menu = wait_for(TIMEOUT, || {
        menus_shown(app.pid())
            .first()
            .copied()
            .ok_or_else(|| "a left click with High Contrast on shows no menu".to_owned())
    });
    drop(focus);
    let flyout = flyouts(app.pid());
    let colour = menu.as_ref().ok().and_then(|&m| background(m).ok());
    println!(
        "e2e: High Contrast on, Windows dark, left click: menu {menu:?} background {}, flyouts {flyout:?}; holding",
        colour.map_or_else(|| "?".to_owned(), |c| format!("#{c:06X}"))
    );
    thread::sleep(hold);
    close_menu(app)?;
    drop(back);
    menu?;
    ensure!(flyout.is_empty(), "a flyout shows with High Contrast on");
    let colour = colour.ok_or("the menu's background could not be read")?;
    // #2B2B2B: the menu as `SetPreferredAppMode` forces it dark (see `theme_switch`).
    ensure!(
        colour != 0x2B2B2B,
        "the menu is in dark mode's colours with High Contrast on"
    );
    Ok(())
}

/// Esc until no popup and no flyout of wingspan's shows.
pub fn close_flyout(app: &App) -> Result<(), String> {
    for _ in 0..3 {
        if flyouts(app.pid()).is_empty() && menus_shown(app.pid()).is_empty() {
            return Ok(());
        }
        chord(&[VK_ESCAPE]);
        thread::sleep(Duration::from_millis(300));
    }
    flyout_closes(app, "Esc")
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
