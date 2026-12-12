//! The notification-area (tray) icon and its menu, the whole settings UI
//! (PRD section 6), on wingspan's hidden window:
//!
//! ```text
//! wingspan vX.Y.Z                    (label only; a test build adds
//!                                    "(test build)")
//! Enabled                            tick: run, or pause
//! Animation ▸                        Mac-style / Windows slide / Off
//! Excluded apps ▸                    apps seen recently, tick to exclude;
//!                                    Edit list…
//! Start at login                     tick
//! Check for updates automatically    tick
//! Check for updates now
//! Update to vX.Y.Z…                  only while a newer version is offered;
//!                                    greyed out while an update runs
//! Open log
//! Quit                               rule 8
//! ```
//!
//! A left or right click on the icon opens the menu at the cursor. A
//! change from the menu applies at once and is saved (see
//! `settings::change`). While the menu is open, the event engine keeps
//! working: the menu's own message loop hands it its events. The updater
//! (see `update`) tells the user what it found with the icon's
//! notifications (see [`notify`]).
//!
//! Nothing here can break the core behaviour: every call that fails is
//! logged and skipped. An icon that cannot be added (no taskbar yet, or
//! Explorer restarting, or too busy to answer in time, as right after
//! sign-in) is tried again every [`RETRY_EVERY`] for about a minute, and
//! when Explorer announces a new taskbar (`TaskbarCreated`).

use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

use windows::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, POINT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CheckMenuRadioItem, CreatePopupMenu, DestroyIcon,
    DestroyMenu, GetCursorPos, GetSystemMetrics, HICON, HMENU, IDI_APPLICATION, KillTimer,
    LoadIconW, MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
    MSGFLT_ALLOW, PostMessageW, RegisterWindowMessageW, SM_MENUDROPALIGNMENT, SW_SHOWNORMAL,
    SetForegroundWindow, SetTimer, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_LBUTTONUP,
    WM_NULL, WM_RBUTTONUP, WM_TIMER,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::settings::{self, Animation, Settings};
use crate::update::{self, Version};
use crate::{autostart, log, watch};

/// The icon's callback message: Explorer posts it to wingspan's window for
/// clicks on the icon (`lParam`'s low word says what happened, see
/// `NOTIFYICON_VERSION_4`; `wParam` holds the screen point).
pub const WM_TRAY: u32 = WM_APP + 1;

/// The id of wingspan's one icon on its window.
pub const ICON_ID: u32 = 1;

// The menu's commands: what `WM_COMMAND`'s `wParam` carries. The driver
// posts them to wingspan's window to drive the menu.
pub const CMD_ENABLED: u16 = 100;
pub const CMD_ANIM_MAC: u16 = 101;
pub const CMD_ANIM_SLIDE: u16 = 102;
pub const CMD_ANIM_OFF: u16 = 103;
pub const CMD_START_AT_LOGIN: u16 = 104;
pub const CMD_CHECK_UPDATES_AUTO: u16 = 105;
pub const CMD_EDIT_EXCLUDED: u16 = 106;
pub const CMD_OPEN_LOG: u16 = 107;
pub const CMD_QUIT: u16 = 108;
pub const CMD_CHECK_NOW: u16 = 109;
/// `Update to vX.Y.Z…`: does something only while a version is offered.
pub const CMD_UPDATE: u16 = 110;
/// `CMD_EXCLUDE_FIRST + n` ticks or unticks the n-th app (from 0) of the
/// `Excluded apps` menu (see `settings::excluded_menu`).
pub const CMD_EXCLUDE_FIRST: u16 = 200;

/// The id of the timer that tries again to add an icon that could not be
/// added (the others on wingspan's window: 1 and 3 are `watch`'s, 2 the
/// settings reload's).
pub const RETRY_TIMER: usize = 4;

/// How often an icon that could not be added is tried again.
pub const RETRY_EVERY: Duration = Duration::from_secs(5);

/// How many times it is tried again on the timer (about a minute's worth)
/// before only `TaskbarCreated` brings it back.
pub const RETRIES: u32 = 12;

/// What the tooltip says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    /// Watching every window.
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

#[derive(Default)]
struct Tray {
    /// wingspan's window: owns the icon and the menu.
    window: HWND,
    /// The message Explorer broadcasts when it makes the taskbar (again).
    taskbar_created: u32,
    /// The icon is in the notification area.
    installed: bool,
    /// Explorer took `NOTIFYICON_VERSION_4`: how clicks are reported.
    version_4: bool,
    /// The icon's picture, to destroy when it is replaced or removed (none
    /// while it is Windows' shared stock icon).
    picture: Option<HICON>,
    /// What the tooltip says (none set yet: `Running`'s).
    state: Option<TrayState>,
    /// The menu is open.
    menu_open: bool,
    /// Tries left on [`RETRY_TIMER`] while it runs (`None`: it does not).
    retries_left: Option<u32>,
}

thread_local! {
    static TRAY: RefCell<Tray> = RefCell::new(Tray::default());
}

/// Adds the icon for `window`, wingspan's window on this thread, whose
/// procedure passes its messages to [`handle`] first. On failure (no
/// taskbar yet, or Explorer too busy) that is logged, and the icon is
/// tried again (see [`not_added`]).
pub fn install(window: HWND) {
    // SAFETY: a static, NUL-terminated name.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created == 0 {
        log!(
            "tray: no TaskbarCreated message: {}; the icon will not come back after Explorer restarts",
            windows::core::Error::from_win32()
        );
    }
    TRAY.with_borrow_mut(|t| {
        t.window = window;
        t.taskbar_created = taskbar_created;
    });
    // Explorer runs as the user; a wingspan started as administrator would
    // not get these from it otherwise.
    for message in [taskbar_created, WM_TRAY] {
        if message == 0 {
            continue;
        }
        // SAFETY: our own window.
        if let Err(e) = unsafe { ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, None) }
        {
            log!("tray: cannot let message {message:#x} through: {e}");
        }
    }
    if let Err(e) = add() {
        not_added(&e);
    }
}

/// The icon could not be added: logs why, and tries again every
/// [`RETRY_EVERY`], at most [`RETRIES`] times, without a line per try
/// (Windows documents that adding an icon can time out while the shell is
/// busy, as right after sign-in, and then no `TaskbarCreated` follows); and
/// again when Explorer announces a new taskbar.
fn not_added(error: &str) {
    log!(
        "tray: not installed: {error}; trying again every {} s for a minute, and when the taskbar comes back",
        RETRY_EVERY.as_secs()
    );
    let window = TRAY.with_borrow(|t| t.window);
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives
    // through its message loop (and [`handle`]).
    let set = unsafe { SetTimer(window, RETRY_TIMER, RETRY_EVERY.as_millis() as u32, None) } != 0;
    if !set {
        log!(
            "tray: no timer to try again: {}; only when the taskbar comes back",
            windows::core::Error::from_win32()
        );
    }
    TRAY.with_borrow_mut(|t| t.retries_left = set.then_some(RETRIES));
}

/// Stops trying again on the timer, if it runs.
fn stop_retry() {
    let (window, running) = TRAY.with_borrow_mut(|t| (t.window, t.retries_left.take().is_some()));
    if running {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, RETRY_TIMER) };
    }
}

/// [`RETRY_TIMER`]: tries to add the icon again; stops once it is there,
/// or after the last try (one line then). A `WM_TIMER` still on its way
/// after the timer stopped does nothing.
fn on_retry_timer() {
    let left = TRAY.with_borrow_mut(|t| {
        let left = t.retries_left.as_mut()?;
        *left = left.saturating_sub(1);
        Some(*left)
    });
    let Some(left) = left else {
        return;
    };
    if TRAY.with_borrow(|t| t.installed) {
        stop_retry();
        return;
    }
    match add() {
        Ok(()) => stop_retry(),
        Err(e) if left == 0 => {
            stop_retry();
            log!(
                "tray: still not installed after a minute: {e}; trying again when the taskbar comes back"
            );
        }
        Err(_) => {}
    }
}

/// Removes the icon, if it is there. For the end: wingspan quits, or the
/// session ends.
pub fn remove() {
    stop_retry();
    let (window, installed, picture) =
        TRAY.with_borrow_mut(|t| (t.window, std::mem::take(&mut t.installed), t.picture.take()));
    // SAFETY: the data outlives the call.
    if installed && !unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(window)) }.as_bool() {
        log!(
            "tray: cannot remove the icon: {}",
            windows::core::Error::from_win32()
        );
    }
    if let Some(picture) = picture {
        // SAFETY: an icon this module loaded and no longer uses.
        let _ = unsafe { DestroyIcon(picture) };
    }
}

/// Sets what the tooltip says; logs it when it changes (`tray: tooltip
/// "…"`).
pub fn set_state(state: TrayState) {
    let changed = TRAY.with_borrow_mut(|t| {
        (t.state != Some(state)).then(|| {
            t.state = Some(state);
            (t.window, t.installed)
        })
    });
    let Some((window, installed)) = changed else {
        return;
    };
    log!("tray: tooltip {:?}", state.tooltip());
    if installed {
        let mut data = icon_data(window);
        data.uFlags = NIF_TIP | NIF_SHOWTIP;
        copy_text(&mut data.szTip, state.tooltip());
        // SAFETY: the data outlives the call.
        if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            log!(
                "tray: cannot change the tooltip: {}",
                windows::core::Error::from_win32()
            );
        }
    }
}

/// Shows `text` in a notification from the icon (a toast on Windows 11),
/// titled `wingspan`; logs `tray: notify "…"`, or why it could not.
pub fn notify(text: &str) {
    let (window, installed) = TRAY.with_borrow(|t| (t.window, t.installed));
    if !installed {
        log!("tray: cannot notify {text:?}: the icon is not there");
        return;
    }
    let mut data = icon_data(window);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    copy_text(&mut data.szInfoTitle, "wingspan");
    copy_text(&mut data.szInfo, text);
    // SAFETY: the data outlives the call.
    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
        log!("tray: notify {text:?}");
    } else {
        log!(
            "tray: cannot notify {text:?}: {}",
            windows::core::Error::from_win32()
        );
    }
}

/// The tray's messages to wingspan's window: clicks on the icon
/// ([`WM_TRAY`]), the menu's commands (`WM_COMMAND`), a new taskbar, and
/// [`RETRY_TIMER`]. Returns whether the message was the tray's (then it is
/// handled).
pub fn handle(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    if msg == WM_TRAY {
        clicked(window, wparam, lparam);
        return true;
    }
    if msg == WM_TIMER && wparam.0 == RETRY_TIMER {
        on_retry_timer();
        return true;
    }
    if msg == WM_COMMAND {
        // A menu's command: the id in the low word, 0 in the high word and
        // in lParam.
        return wparam.0 >> 16 == 0
            && lparam.0 == 0
            && run(window, (wparam.0 & 0xFFFF) as u16, None);
    }
    let taskbar_created = TRAY.with_borrow(|t| t.taskbar_created);
    if taskbar_created != 0 && msg == taskbar_created {
        // A retry may have added the icon to this taskbar already (it was
        // starting); after an Explorer restart the new one knows nothing
        // of it.
        if TRAY.with_borrow(|t| t.installed) && still_there() {
            return true;
        }
        match add() {
            Ok(()) => stop_retry(),
            Err(e) => not_added(&e),
        }
        return true;
    }
    false
}

/// Whether Explorer knows the icon now: changing it (to the tooltip it
/// has) works only then.
fn still_there() -> bool {
    let (window, state) = TRAY.with_borrow(|t| (t.window, t.state));
    let mut data = icon_data(window);
    data.uFlags = NIF_TIP | NIF_SHOWTIP;
    copy_text(
        &mut data.szTip,
        state.unwrap_or(TrayState::Running).tooltip(),
    );
    // SAFETY: the data outlives the call.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool()
}

/// Adds the icon (taking out one this window may still have there first)
/// and asks for version 4 of the click messages. Logs `tray: installed`.
fn add() -> Result<(), String> {
    let (window, state) = TRAY.with_borrow(|t| (t.window, t.state));
    let (picture, owned) = picture();
    let mut data = icon_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = picture;
    copy_text(
        &mut data.szTip,
        state.unwrap_or(TrayState::Running).tooltip(),
    );
    // SAFETY: the data outlives each call; a delete of an icon that is not
    // there just fails.
    let added = unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
        Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    };
    if !added {
        let error = windows::core::Error::from_win32();
        if owned {
            // SAFETY: the icon just loaded, used by nothing.
            let _ = unsafe { DestroyIcon(picture) };
        }
        TRAY.with_borrow_mut(|t| t.installed = false);
        return Err(format!("Shell_NotifyIcon add: {error}"));
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    // SAFETY: as above.
    let version_4 = unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) }.as_bool();
    if !version_4 {
        log!(
            "tray: no version 4 of the icon's messages: {}; using the old ones",
            windows::core::Error::from_win32()
        );
    }
    let old = TRAY.with_borrow_mut(|t| {
        t.installed = true;
        t.version_4 = version_4;
        std::mem::replace(&mut t.picture, owned.then_some(picture))
    });
    if let Some(old) = old {
        // SAFETY: the icon's earlier picture, no longer shown.
        let _ = unsafe { DestroyIcon(old) };
    }
    log!("tray: installed");
    Ok(())
}

/// What identifies the icon to Explorer: the window and its id.
fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    }
}

/// The icon's picture at the notification area's size: the exe's icon 1;
/// Windows' plain application icon if the exe has none. Says whether it is
/// wingspan's own to destroy (the stock icon is shared).
fn picture() -> (HICON, bool) {
    // SAFETY: the module handle of this exe; icon 1 as an integer resource.
    let loaded = unsafe {
        GetModuleHandleW(None).and_then(|module| {
            LoadIconMetric(
                HINSTANCE(module.0),
                PCWSTR(ICON_ID as usize as *const u16),
                LIM_SMALL,
            )
        })
    };
    match loaded {
        Ok(picture) => (picture, true),
        Err(e) => {
            log!("tray: no icon in the exe: {e}; using Windows' application icon");
            // SAFETY: a stock icon.
            let stock = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_else(|e| {
                log!("tray: no application icon either: {e}; the icon is blank");
                HICON::default()
            });
            (stock, false)
        }
    }
}

/// Copies `text` into a fixed-size UTF-16 field, cut to fit and ended
/// with a NUL.
fn copy_text(field: &mut [u16], text: &str) {
    let room = field.len().saturating_sub(1);
    let mut end = 0;
    for (slot, unit) in field.iter_mut().zip(text.encode_utf16().take(room)) {
        *slot = unit;
        end += 1;
    }
    if let Some(slot) = field.get_mut(end) {
        *slot = 0;
    }
}

/// A click on the icon: a left or right click (or Enter on it) opens the
/// menu where it happened.
fn clicked(window: HWND, wparam: WPARAM, lparam: LPARAM) {
    let event = (lparam.0 & 0xFFFF) as u32;
    let version_4 = TRAY.with_borrow(|t| t.version_4);
    let at = if version_4 {
        if !matches!(event, WM_CONTEXTMENU | NIN_SELECT) && event != (NIN_SELECT | NINF_KEY) {
            return;
        }
        // The screen point, x in the low word, y in the high one.
        POINT {
            x: (wparam.0 & 0xFFFF) as u16 as i16 as i32,
            y: ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
        }
    } else {
        if !matches!(event, WM_LBUTTONUP | WM_RBUTTONUP) {
            return;
        }
        let mut cursor = POINT::default();
        // SAFETY: `cursor` outlives the call.
        let _ = unsafe { GetCursorPos(&mut cursor) };
        cursor
    };
    open_menu(window, at);
}

/// Shows the menu at `at` until the user picks a command (then runs it) or
/// closes it. Once at a time.
fn open_menu(window: HWND, at: POINT) {
    if TRAY.with_borrow(|t| t.menu_open) {
        return;
    }
    let settings = settings::in_force();
    let apps = settings::excluded_menu(&watch::recent_apps(), &settings.exclude);
    let offer = (update::offered(), update::updating());
    let menu = match build_menu(&settings, &apps, autostart::is_enabled(), offer) {
        Ok(menu) => menu,
        Err(e) => {
            log!("tray: no menu: {e}");
            return;
        }
    };
    TRAY.with_borrow_mut(|t| t.menu_open = true);
    // SAFETY: plain calls on our own window and menu.
    let (chosen, failed) = unsafe {
        // So the menu closes when the user clicks elsewhere. Windows lets
        // the program whose icon was clicked take the foreground.
        let _ = SetForegroundWindow(window);
        // Placed as in Microsoft's notification icon sample: at the point,
        // on the side menus drop to here, and above the point when there is
        // no room below it. Not held to the work area: a point on the
        // taskbar is outside it, and the menu would float away from it.
        let side = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | side;
        // 0 is a cancel too; only an error says it failed.
        SetLastError(WIN32_ERROR(0));
        let chosen = TrackPopupMenuEx(menu, flags.0, at.x, at.y, window, None);
        let failed = (chosen.0 == 0)
            .then(windows::core::Error::from_win32)
            .filter(|e| e.code().is_err());
        let _ = DestroyMenu(menu);
        // So the next menu also closes as it should (the documented way
        // for a notification icon's menu).
        let _ = PostMessageW(window, WM_NULL, WPARAM(0), LPARAM(0));
        (chosen, failed)
    };
    TRAY.with_borrow_mut(|t| t.menu_open = false);
    if let Some(e) = failed {
        log!("tray: the menu failed: {e}");
    }
    if let Ok(id) = u16::try_from(chosen.0)
        && id != 0
    {
        run(window, id, Some(&apps));
    }
}

/// The version label: `wingspan vX.Y.Z`, and ` (test build)` after it in
/// a test build (see `update`).
pub fn label() -> String {
    let test = if update::TEST_BUILD {
        " (test build)"
    } else {
        ""
    };
    format!("wingspan v{}{test}", update::VERSION)
}

/// The menu for `settings`, with `apps` (see `settings::excluded_menu`)
/// under `Excluded apps`; `Start at login` ticked as `start_at_login`
/// says (the registry: see `autostart::is_enabled`); `Update to vX.Y.Z…`
/// for the version `offered`, if any (see `update::offered`), greyed out
/// while an update is under way (`updating`).
fn build_menu(
    settings: &Settings,
    apps: &[(String, bool)],
    start_at_login: bool,
    (offered, updating): (Option<Version>, bool),
) -> windows::core::Result<HMENU> {
    // SAFETY: plain calls; every menu made here is destroyed with `menu`,
    // or with it on failure (a submenu not yet attached, on its own).
    unsafe {
        let menu = CreatePopupMenu()?;
        let filled = (|| {
            let item = |menu: HMENU, id: u16, text: &str, ticked: bool| {
                let tick = if ticked { MF_CHECKED } else { MF_STRING };
                AppendMenuW(
                    menu,
                    MF_STRING | tick,
                    usize::from(id),
                    &HSTRING::from(text),
                )
            };
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(label()))?;
            AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
            item(menu, CMD_ENABLED, "Enabled", settings.enabled)?;

            let animation = CreatePopupMenu()?;
            AppendMenuW(menu, MF_POPUP, animation.0 as usize, w!("Animation")).inspect_err(
                |_| {
                    let _ = DestroyMenu(animation);
                },
            )?;
            item(animation, CMD_ANIM_MAC, "Mac-style", false)?;
            item(animation, CMD_ANIM_SLIDE, "Windows slide", false)?;
            item(animation, CMD_ANIM_OFF, "Off", false)?;
            let chosen = match settings.animation {
                Animation::Mac => CMD_ANIM_MAC,
                Animation::Slide => CMD_ANIM_SLIDE,
                Animation::Off => CMD_ANIM_OFF,
            };
            CheckMenuRadioItem(
                animation,
                u32::from(CMD_ANIM_MAC),
                u32::from(CMD_ANIM_OFF),
                u32::from(chosen),
                MF_BYCOMMAND.0,
            )?;

            let excluded = CreatePopupMenu()?;
            AppendMenuW(menu, MF_POPUP, excluded.0 as usize, w!("Excluded apps")).inspect_err(
                |_| {
                    let _ = DestroyMenu(excluded);
                },
            )?;
            if apps.is_empty() {
                AppendMenuW(excluded, MF_STRING | MF_GRAYED, 0, w!("No apps seen yet"))?;
            }
            for (id, (exe, ticked)) in (CMD_EXCLUDE_FIRST..=u16::MAX).zip(apps) {
                // `&` would underline the next letter.
                item(excluded, id, &exe.replace('&', "&&"), *ticked)?;
            }
            AppendMenuW(excluded, MF_SEPARATOR, 0, PCWSTR::null())?;
            item(excluded, CMD_EDIT_EXCLUDED, "Edit list…", false)?;

            item(menu, CMD_START_AT_LOGIN, "Start at login", start_at_login)?;
            item(
                menu,
                CMD_CHECK_UPDATES_AUTO,
                "Check for updates automatically",
                settings.check_for_updates,
            )?;
            item(menu, CMD_CHECK_NOW, "Check for updates now", false)?;
            if let Some(version) = offered {
                let grey = if updating { MF_GRAYED } else { MF_STRING };
                AppendMenuW(
                    menu,
                    MF_STRING | grey,
                    usize::from(CMD_UPDATE),
                    &HSTRING::from(format!("Update to v{version}…")),
                )?;
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
            item(menu, CMD_OPEN_LOG, "Open log", false)?;
            item(menu, CMD_QUIT, "Quit", false)
        })();
        match filled {
            Ok(()) => Ok(menu),
            Err(e) => {
                let _ = DestroyMenu(menu);
                Err(e)
            }
        }
    }
}

/// Runs the menu's command `id`; `shown` is the `Excluded apps` list the
/// menu showed (`None` for a command that came without the menu: the list
/// as it would show now). Returns whether `id` is a command of the menu.
fn run(window: HWND, id: u16, shown: Option<&[(String, bool)]>) -> bool {
    match id {
        CMD_ENABLED => settings::change(|s| {
            s.enabled = !s.enabled;
            log!("menu: enabled={}", s.enabled);
        }),
        CMD_ANIM_MAC | CMD_ANIM_SLIDE | CMD_ANIM_OFF => {
            let (animation, word) = match id {
                CMD_ANIM_MAC => (Animation::Mac, "mac"),
                CMD_ANIM_SLIDE => (Animation::Slide, "slide"),
                _ => (Animation::Off, "off"),
            };
            settings::change(|s| {
                s.animation = animation;
                log!("menu: animation={word}");
            });
        }
        CMD_START_AT_LOGIN => autostart::toggle(),
        CMD_CHECK_UPDATES_AUTO => settings::change(|s| {
            s.check_for_updates = !s.check_for_updates;
            log!("menu: check_for_updates={}", s.check_for_updates);
        }),
        CMD_CHECK_NOW => {
            log!("menu: check for updates now");
            update::check_now();
        }
        CMD_UPDATE => {
            log!("menu: update");
            update::update_now();
        }
        CMD_EDIT_EXCLUDED => open(settings::ensure_file()),
        CMD_OPEN_LOG => open(log::path()),
        CMD_QUIT => {
            // Exactly what WM_CLOSE does: rule 8.
            // SAFETY: posting to our own window.
            if let Err(e) = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
                log!("menu: cannot quit: {e}");
            }
        }
        _ if id >= CMD_EXCLUDE_FIRST => {
            let at = usize::from(id - CMD_EXCLUDE_FIRST);
            let app = match shown {
                Some(apps) => apps.get(at).map(|(exe, _)| exe.clone()),
                None => {
                    let settings = settings::in_force();
                    settings::excluded_menu(&watch::recent_apps(), &settings.exclude)
                        .into_iter()
                        .nth(at)
                        .map(|(exe, _)| exe)
                }
            };
            match app {
                Some(exe) => settings::change(|s| {
                    settings::toggle_excluded(s, &exe);
                    let word = if s.is_excluded(&exe) {
                        "exclude"
                    } else {
                        "include"
                    };
                    log!("menu: {word} {exe}");
                }),
                None => log!("menu: no app at place {at} of Excluded apps"),
            }
        }
        _ => return false,
    }
    true
}

/// Opens `path` as a double-click would (the user's editor for `.ini` or
/// `.log`), on a thread of its own: the shell may take a while, and wants
/// a single-threaded COM apartment, which wingspan's thread is not.
fn open(path: PathBuf) {
    let opened = std::thread::Builder::new()
        .name("open".to_owned())
        .spawn(move || {
            let file = HSTRING::from(path.as_os_str());
            // SAFETY: plain calls on this thread; `file` outlives them.
            let (code, error) = unsafe {
                let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
                let code = ShellExecuteW(
                    HWND::default(),
                    w!("open"),
                    &file,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
                .0 as usize;
                let error = windows::core::Error::from_win32();
                if com.is_ok() {
                    CoUninitialize();
                }
                (code, error)
            };
            // Anything above 32 is success.
            if code > 32 {
                log!("menu: opened {}", path.display());
            } else {
                log!(
                    "menu: cannot open {}: ShellExecute {code}: {error}",
                    path.display()
                );
            }
        });
    if let Err(e) = opened {
        log!("menu: cannot open a file: no thread: {e}");
    }
}
