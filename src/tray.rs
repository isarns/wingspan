//! Tray icon and menu, the whole settings UI (PRD section 6); a failed call is logged and skipped.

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

pub use crate::look::TrayState;

use crate::look::{self, Picture};
use crate::settings::{self, Animation, Settings};
use crate::update::{self, Version};
use crate::{autostart, log, watch};

/// Icon callback: low word of `lParam` is the event (`NOTIFYICON_VERSION_4`), `wParam` the point.
pub const WM_TRAY: u32 = WM_APP + 1;

pub const ICON_ID: u32 = 1;

// The menu's commands (`WM_COMMAND`'s `wParam`); the driver posts them to drive the menu.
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
/// Plus n: toggles the n-th (from 0) `Excluded apps` app (see `settings::excluded_menu`).
pub const CMD_EXCLUDE_FIRST: u16 = 200;

/// Timer ids share wingspan's window: `watch` has 1, 3 and 5, settings 2, the updater 6.
pub const RETRY_TIMER: usize = 4;

pub const RETRY_EVERY: Duration = Duration::from_secs(5);

/// About a minute's worth; after that only `TaskbarCreated` brings the icon back.
pub const RETRIES: u32 = 12;

#[derive(Default)]
struct Tray {
    /// wingspan's window: owns the icon and the menu.
    window: HWND,
    /// The message Explorer broadcasts when it makes the taskbar (again).
    taskbar_created: u32,
    installed: bool,
    /// Explorer took `NOTIFYICON_VERSION_4`: how clicks are reported.
    version_4: bool,
    /// To destroy when replaced or removed; `None` while it is Windows' shared stock icon.
    picture: Option<HICON>,
    /// The picture asked of Explorer when the icon was added or last changed.
    shown: Option<Picture>,
    /// What the tooltip says (none set yet: `Running`'s).
    state: Option<TrayState>,
    menu_open: bool,
    /// Tries left on [`RETRY_TIMER`] while it runs (`None`: it does not).
    retries_left: Option<u32>,
}

thread_local! {
    static TRAY: RefCell<Tray> = RefCell::new(Tray::default());
}

/// `window`'s procedure must pass messages to [`handle`] first; a failure is logged and retried.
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
    // Explorer runs as the user: a wingspan running as administrator would not get these otherwise.
    let elevated = crate::desktops::runs_elevated();
    for message in [taskbar_created, WM_TRAY] {
        if message == 0 || !elevated {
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

/// Retries quietly: adding an icon can time out while the shell is busy, with no `TaskbarCreated`.
fn not_added(error: &str) {
    log!(
        "tray: not installed: {error}; trying again every {} s for a minute, and when the taskbar comes back",
        RETRY_EVERY.as_secs()
    );
    let window = TRAY.with_borrow(|t| t.window);
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives through its message loop.
    let set = unsafe { SetTimer(window, RETRY_TIMER, RETRY_EVERY.as_millis() as u32, None) } != 0;
    if !set {
        log!(
            "tray: no timer to try again: {}; only when the taskbar comes back",
            windows::core::Error::from_win32()
        );
    }
    TRAY.with_borrow_mut(|t| t.retries_left = set.then_some(RETRIES));
}

fn stop_retry() {
    let (window, running) = TRAY.with_borrow_mut(|t| (t.window, t.retries_left.take().is_some()));
    if running {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, RETRY_TIMER) };
    }
}

/// A `WM_TIMER` still on its way after the timer stopped does nothing.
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

/// For the end: wingspan quits, or the session ends.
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

/// Logs `tray: tooltip "…"` when it changes; the picture follows.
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
    refresh_picture();
}

/// Swaps the icon's picture if the state or an offered update asks for another; logs `tray: icon …`.
pub fn refresh_picture() {
    let (window, installed, shown, state) =
        TRAY.with_borrow(|t| (t.window, t.installed, t.shown, t.state));
    let want = wanted(state);
    // Not there: `add` shows the right one.
    if !installed || shown == Some(want) {
        return;
    }
    let loaded = picture(want);
    let mut data = icon_data(window);
    data.uFlags = NIF_ICON | NIF_SHOWTIP;
    data.hIcon = loaded.icon;
    // SAFETY: the data outlives the call.
    if !unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
        let error = windows::core::Error::from_win32();
        if loaded.owned {
            // SAFETY: the icon just loaded, used by nothing.
            let _ = unsafe { DestroyIcon(loaded.icon) };
        }
        log!("tray: cannot change the icon: {error}");
        return;
    }
    let old = TRAY.with_borrow_mut(|t| {
        t.shown = Some(want);
        std::mem::replace(&mut t.picture, loaded.owned.then_some(loaded.icon))
    });
    if let Some(old) = old {
        // SAFETY: the icon's earlier picture, no longer shown.
        let _ = unsafe { DestroyIcon(old) };
    }
    if loaded.exact {
        log!("tray: icon {}", want.word());
    }
}

/// For the state (none set yet: `Running`) and whether an update is offered.
fn wanted(state: Option<TrayState>) -> Picture {
    look::picture(
        state.unwrap_or(TrayState::Running),
        update::offered().is_some(),
    )
}

/// A toast on Windows 11, titled `wingspan`; logs `tray: notify "…"` or why it could not.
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

/// Returns whether the message was the tray's (then it is handled).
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
        // A menu's command: the id in the low word, 0 in the high word and in lParam.
        return wparam.0 >> 16 == 0
            && lparam.0 == 0
            && run(window, (wparam.0 & 0xFFFF) as u16, None);
    }
    let taskbar_created = TRAY.with_borrow(|t| t.taskbar_created);
    if taskbar_created != 0 && msg == taskbar_created {
        // A retry may have added it to this taskbar already; a new Explorer knows nothing of it.
        if TRAY.with_borrow(|t| t.installed) && still_there() {
            // A picture change that failed meanwhile is tried again.
            refresh_picture();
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

/// Changing the icon (to the tooltip it has) works only if Explorer knows it.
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

/// Takes out one this window may still have there first, and asks for version 4 click messages.
fn add() -> Result<(), String> {
    let (window, state) = TRAY.with_borrow(|t| (t.window, t.state));
    let want = wanted(state);
    let loaded = picture(want);
    let mut data = icon_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = loaded.icon;
    copy_text(
        &mut data.szTip,
        state.unwrap_or(TrayState::Running).tooltip(),
    );
    // SAFETY: the data outlives each call; deleting an icon that is not there just fails.
    let added = unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
        Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    };
    if !added {
        let error = windows::core::Error::from_win32();
        if loaded.owned {
            // SAFETY: the icon just loaded, used by nothing.
            let _ = unsafe { DestroyIcon(loaded.icon) };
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
        t.shown = Some(want);
        std::mem::replace(&mut t.picture, loaded.owned.then_some(loaded.icon))
    });
    if let Some(old) = old {
        // SAFETY: the icon's earlier picture, no longer shown.
        let _ = unsafe { DestroyIcon(old) };
    }
    log!("tray: installed");
    if loaded.exact && want != Picture::Working {
        log!("tray: icon {}", want.word());
    }
    Ok(())
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    }
}

/// The exe's icon `id` at tray size.
fn load(id: u16) -> windows::core::Result<HICON> {
    // SAFETY: the module handle of this exe; the icon as an integer resource.
    unsafe {
        GetModuleHandleW(None).and_then(|module| {
            LoadIconMetric(
                HINSTANCE(module.0),
                PCWSTR(usize::from(id) as *const u16),
                LIM_SMALL,
            )
        })
    }
}

/// An icon [`picture`] loaded.
struct Loaded {
    icon: HICON,
    /// Ours to destroy; not Windows' shared stock icon.
    owned: bool,
    /// The picture asked for, not a stand-in.
    exact: bool,
}

/// `want`, else the logo, else the stock icon.
fn picture(want: Picture) -> Loaded {
    let logo = match load(want.resource()) {
        Ok(icon) => {
            return Loaded {
                icon,
                owned: true,
                exact: true,
            };
        }
        Err(e) if want != Picture::Working => {
            log!("tray: no icon {}: {e}; using the logo", want.resource());
            load(Picture::Working.resource())
        }
        Err(e) => Err(e),
    };
    match logo {
        Ok(icon) => Loaded {
            icon,
            owned: true,
            exact: false,
        },
        Err(e) => {
            log!("tray: no icon in the exe: {e}; using Windows' application icon");
            // SAFETY: a stock icon.
            let icon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_else(|e| {
                log!("tray: no application icon either: {e}; the icon is blank");
                HICON::default()
            });
            Loaded {
                icon,
                owned: false,
                exact: false,
            }
        }
    }
}

/// Cut to fit and NUL-terminated.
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

/// A left or right click (or Enter on it) opens the menu where it happened.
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

/// Runs the picked command, if any; one menu at a time.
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
        // So a click elsewhere closes it; the clicked icon's program may take the foreground.
        let _ = SetForegroundWindow(window);
        // As Microsoft's sample, not held to the work area: a point on the taskbar is outside it.
        let side = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 {
            TPM_RIGHTALIGN
        } else {
            TPM_LEFTALIGN
        };
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | side;
        // 0 is a cancel too; only an error says it failed.
        SetLastError(WIN32_ERROR(0));
        // The modal loop runs the engine, timers and updater, which borrow TRAY: none held here.
        let chosen = TrackPopupMenuEx(menu, flags.0, at.x, at.y, window, None);
        let failed = (chosen.0 == 0)
            .then(windows::core::Error::from_win32)
            .filter(|e| e.code().is_err());
        let _ = DestroyMenu(menu);
        // So the next menu also closes as it should (the documented way for a tray menu).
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

/// `wingspan vX.Y.Z`, plus ` (test build)` in a test build.
pub fn label() -> String {
    let test = if update::TEST_BUILD {
        " (test build)"
    } else {
        ""
    };
    format!("wingspan v{}{test}", update::VERSION)
}

/// `Update to vX.Y.Z…` only for an `offered` version, greyed out while `updating`.
fn build_menu(
    settings: &Settings,
    apps: &[(String, bool)],
    start_at_login: bool,
    (offered, updating): (Option<Version>, bool),
) -> windows::core::Result<HMENU> {
    // SAFETY: plain calls; each menu made here is destroyed with `menu` (an unattached one alone).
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

/// `shown` is the `Excluded apps` list the menu showed (`None`: the list as it would show now).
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
            // SAFETY: posting to our own window; its WM_CLOSE runs rule 8.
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

/// On a thread of its own: the shell may be slow and wants an STA, which wingspan's thread is not.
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
