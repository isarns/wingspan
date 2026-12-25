//! The tray icon and its menu (PRD section 6); a left click opens `flyout`. A failed call is logged and skipped.

use std::cell::RefCell;
use std::ffi::OsString;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    HANDLE, HINSTANCE, HWND, LPARAM, POINT, RECT, SetLastError, WIN32_ERROR, WPARAM,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::{LIM_SMALL, LoadIconMetric};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFY_ICON_MESSAGE, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CheckMenuRadioItem, CreatePopupMenu, DestroyIcon,
    DestroyMenu, GetCursorPos, GetSystemMetrics, HICON, HMENU, IDI_APPLICATION, LoadIconW,
    MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSGFLT_ALLOW,
    PostMessageW, RegisterWindowMessageW, SM_MENUDROPALIGNMENT, SPI_GETHIGHCONTRAST, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, SetMenuDefaultItem,
    SystemParametersInfoW, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenuEx, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
};
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

pub use crate::look::TrayState;

use crate::icon::{Icon, Job, RETRY_EVERY, Refused, Step};
use crate::look::{self, Picture};
use crate::settings::{self, Animation, Settings};
use crate::update::{self, Version};
use crate::{autostart, flyout, log, watch};

/// Icon callback: low word of `lParam` is the event (`NOTIFYICON_VERSION_4`), `wParam` the point.
pub const WM_TRAY: u32 = WM_APP + 1;

pub const ICON_ID: u32 = 1;

pub use crate::look::{
    CMD_ANIM_MAC, CMD_ANIM_OFF, CMD_ANIM_SLIDE, CMD_CHECK_NOW, CMD_CHECK_UPDATES_AUTO,
    CMD_EDIT_EXCLUDED, CMD_ENABLED, CMD_EXCLUDE_FIRST, CMD_OPEN_DOCS, CMD_OPEN_LOG, CMD_QUIT,
    CMD_SHOW_ALL, CMD_START_AT_LOGIN, CMD_UPDATE,
};

/// How long a quit waits for the icon's thread: Explorer may be slow to drop the icon.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// Explorer took `NOTIFYICON_VERSION_4`: how clicks are reported.
static VERSION_4: AtomicBool = AtomicBool::new(false);

/// uxtheme's `SetPreferredAppMode` (export 135) values; none has a published name.
const APP_MODE_DEFAULT: i32 = 0;
const FORCE_DARK: i32 = 2;
const FORCE_LIGHT: i32 = 3;

#[derive(Default)]
struct Tray {
    /// The message Explorer broadcasts when it makes the taskbar (again).
    taskbar_created: u32,
    /// The icon's thread; `None` before [`install`], after [`remove`], or if it could not start.
    icon: Option<(Sender<Job>, Receiver<()>)>,
    /// What the tooltip says (none set yet: `Running`'s).
    state: Option<TrayState>,
    menu_open: bool,
}

thread_local! {
    static TRAY: RefCell<Tray> = RefCell::new(Tray::default());
}

/// `window`'s procedure must pass messages to [`handle`] first; returns at once ([`work`]).
pub fn install(window: HWND) {
    // SAFETY: a static, NUL-terminated name.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created == 0 {
        log!(
            "tray: no TaskbarCreated message: {}; the icon will not come back after Explorer restarts",
            windows::core::Error::from_win32()
        );
    }
    TRAY.with_borrow_mut(|t| t.taskbar_created = taskbar_created);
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
    let state = TRAY.with_borrow(|t| t.state);
    let icon = Icon::new(
        state.unwrap_or(TrayState::Running),
        wanted(state),
        Instant::now(),
    );
    let (jobs, received) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    // A window handle is only a number; it is not sent as a pointer.
    let window = window.0 as isize;
    let spawned = std::thread::Builder::new()
        .name("tray".to_owned())
        .spawn(move || {
            work(HWND(window as *mut _), icon, &received);
            let _ = finished.send(());
        });
    match spawned {
        Ok(_) => TRAY.with_borrow_mut(|t| t.icon = Some((jobs, done))),
        Err(e) => log!("tray: not installed: no thread for it: {e}"),
    }
}

/// False if there is no thread for the icon.
fn send(job: Job) -> bool {
    TRAY.with_borrow(|t| {
        t.icon
            .as_ref()
            .is_some_and(|(jobs, _)| jobs.send(job).is_ok())
    })
}

/// The icon's thread: every `Shell_NotifyIcon` call, each of which waits for Explorer (11 to 18 s seen).
fn work(window: HWND, mut icon: Icon, jobs: &Receiver<Job>) {
    let mut picture = None;
    loop {
        while let Ok(job) = jobs.try_recv() {
            icon.take(job, Instant::now());
        }
        let step = icon.next(Instant::now());
        let got = match step {
            Step::Wait(None) => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Step::Wait(Some(wait)) => jobs.recv_timeout(wait),
            Step::End => break,
            _ => {
                let answer = ask(window, &icon, &step, &mut picture);
                let refused = icon.done(&step, answer.is_ok(), Instant::now());
                if let Err(e) = answer {
                    log_refusal(&step, refused, &e);
                }
                continue;
            }
        };
        match got {
            Ok(job) => icon.take(job, Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for text in icon.unsent() {
        log!("tray: cannot notify {text:?}: the icon is not there");
    }
    drop_picture(picture);
}

fn log_refusal(step: &Step, refused: Option<Refused>, error: &str) {
    match (step, refused) {
        (Step::Add, Some(Refused::First)) => log!(
            "tray: not installed: {error}; trying again every {} s for a minute, and when the taskbar comes back",
            RETRY_EVERY.as_secs()
        ),
        (Step::Add, Some(Refused::Last)) => log!(
            "tray: still not installed after a minute: {error}; trying again when the taskbar comes back"
        ),
        (Step::Tooltip, Some(Refused::First)) => log!("tray: cannot change the tooltip: {error}"),
        (Step::Picture, Some(Refused::First)) => log!("tray: cannot change the icon: {error}"),
        (Step::Notify(text), _) => log!("tray: cannot notify {text:?}: {error}"),
        (Step::Remove, _) => log!("tray: cannot remove the icon: {error}"),
        _ => {}
    }
}

/// `held` is the picture shown now, to destroy when it is replaced (`None`: Windows' shared stock icon).
fn ask(window: HWND, icon: &Icon, step: &Step, held: &mut Option<HICON>) -> Result<(), String> {
    let mut data = icon_data(window);
    match step {
        Step::Check | Step::Tooltip => {
            data.uFlags = NIF_TIP | NIF_SHOWTIP;
            copy_text(&mut data.szTip, icon.state().tooltip());
            tell(NIM_MODIFY, &data)
        }
        Step::Add => {
            data.uFlags = NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
            data.uCallbackMessage = WM_TRAY;
            copy_text(&mut data.szTip, icon.state().tooltip());
            // One this window may still have there goes first; none there just fails.
            let _ = tell(NIM_DELETE, &icon_data(window));
            // Till Explorer agrees to version 4 below, clicks come the old way.
            VERSION_4.store(false, Ordering::Relaxed);
            let exact = show_picture(NIM_ADD, &mut data, icon.picture(), held)?;
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let version_4 = tell(NIM_SETVERSION, &data);
            VERSION_4.store(version_4.is_ok(), Ordering::Relaxed);
            if let Err(e) = version_4 {
                log!("tray: no version 4 of the icon's messages: {e}; using the old ones");
            }
            log!("tray: installed");
            if exact && icon.picture() != Picture::Working {
                log!("tray: icon {}", icon.picture().word());
            }
            Ok(())
        }
        Step::Picture => {
            data.uFlags = NIF_SHOWTIP;
            if show_picture(NIM_MODIFY, &mut data, icon.picture(), held)? {
                log!("tray: icon {}", icon.picture().word());
            }
            Ok(())
        }
        Step::Notify(text) => {
            data.uFlags = NIF_INFO;
            data.dwInfoFlags = NIIF_INFO;
            copy_text(&mut data.szInfoTitle, "wingspan");
            copy_text(&mut data.szInfo, text);
            tell(NIM_MODIFY, &data)?;
            log!("tray: notify {text:?}");
            Ok(())
        }
        Step::Remove => tell(NIM_DELETE, &data),
        Step::Wait(_) | Step::End => Ok(()),
    }
}

fn tell(what: NOTIFY_ICON_MESSAGE, data: &NOTIFYICONDATAW) -> Result<(), String> {
    // SAFETY: the data outlives the call.
    if unsafe { Shell_NotifyIconW(what, data) }.as_bool() {
        Ok(())
    } else {
        Err(format!(
            "Shell_NotifyIcon: {}",
            windows::core::Error::from_win32()
        ))
    }
}

/// True if it is the picture asked for, not a stand-in.
fn show_picture(
    what: NOTIFY_ICON_MESSAGE,
    data: &mut NOTIFYICONDATAW,
    want: Picture,
    held: &mut Option<HICON>,
) -> Result<bool, String> {
    let loaded = picture(want);
    let ours = loaded.owned.then_some(loaded.icon);
    data.uFlags |= NIF_ICON;
    data.hIcon = loaded.icon;
    if let Err(e) = tell(what, data) {
        drop_picture(ours);
        return Err(e);
    }
    drop_picture(std::mem::replace(held, ours));
    Ok(loaded.exact)
}

fn drop_picture(picture: Option<HICON>) {
    if let Some(picture) = picture {
        // SAFETY: an icon this module loaded and no longer uses.
        let _ = unsafe { DestroyIcon(picture) };
    }
}

/// For the end: wingspan quits, or the session ends; [`STOP_WAIT`] at most.
pub fn remove() {
    flyout::close();
    let Some((jobs, done)) = TRAY.with_borrow_mut(|t| t.icon.take()) else {
        return;
    };
    let _ = jobs.send(Job::Quit);
    if let Err(RecvTimeoutError::Timeout) = done.recv_timeout(STOP_WAIT) {
        log!(
            "tray: Explorer did not take the icon out within {} s",
            STOP_WAIT.as_secs()
        );
    }
}

/// Logs `tray: tooltip "…"` when it changes; the picture follows.
pub fn set_state(state: TrayState) {
    if TRAY.with_borrow_mut(|t| t.state.replace(state)) != Some(state) {
        log!("tray: tooltip {:?}", state.tooltip());
        refresh_picture();
    }
}

/// Swaps the icon's picture if the state or an offered update asks for another; logs `tray: icon …`.
pub fn refresh_picture() {
    let state = TRAY.with_borrow(|t| t.state);
    // No thread yet: `install` starts it with the right one.
    send(Job::Look(
        state.unwrap_or(TrayState::Running),
        wanted(state),
    ));
}

/// Desktops unavailable: the flyout says so under its header.
pub(crate) fn problem() -> bool {
    TRAY.with_borrow(|t| t.state == Some(TrayState::Unavailable))
}

/// For the state (none set yet: `Running`) and whether an update is offered.
fn wanted(state: Option<TrayState>) -> Picture {
    look::picture(
        state.unwrap_or(TrayState::Running),
        update::offered().is_some(),
    )
}

/// A toast on Windows 11, titled `wingspan`, once the icon is in; logs `tray: notify "…"` or why it could not.
pub fn notify(text: &str) {
    if !send(Job::Notify(text.to_owned())) {
        log!("tray: cannot notify {text:?}: the icon is not there");
    }
}

/// Returns whether the message was the tray's (then it is handled).
pub fn handle(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    if msg == WM_TRAY {
        clicked(window, wparam, lparam);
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
        // Hidden windows first: a new Explorer's cloaks know nothing of wingspan's.
        watch::taskbar_created();
        send(Job::Taskbar);
        return true;
    }
    false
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

/// A left click opens the flyout (the menu if it cannot); a right click or the keyboard the menu.
fn clicked(window: HWND, wparam: WPARAM, lparam: LPARAM) {
    let event = (lparam.0 & 0xFFFF) as u32;
    let (at, left) = if VERSION_4.load(Ordering::Relaxed) {
        let left = match event {
            NIN_SELECT => true,
            WM_CONTEXTMENU => false,
            _ if event == NIN_SELECT | NINF_KEY => false,
            WM_LBUTTONDBLCLK => return flyout::again(),
            _ => return,
        };
        // The screen point, x in the low word, y in the high one.
        let at = POINT {
            x: (wparam.0 & 0xFFFF) as u16 as i16 as i32,
            y: ((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
        };
        (at, left)
    } else {
        let left = match event {
            WM_LBUTTONUP => true,
            WM_RBUTTONUP => false,
            WM_LBUTTONDBLCLK => return flyout::again(),
            _ => return,
        };
        let mut cursor = POINT::default();
        // SAFETY: `cursor` outlives the call.
        let _ = unsafe { GetCursorPos(&mut cursor) };
        (cursor, left)
    };
    if left
        && look::left_click_opens_flyout(high_contrast())
        && flyout::toggle(window, icon_rect(window), at).is_ok()
    {
        return;
    }
    open_menu(window, at);
}

/// Where Explorer shows the icon, if it says.
fn icon_rect(window: HWND) -> Option<RECT> {
    let icon = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    };
    // SAFETY: `icon` outlives the call.
    unsafe { Shell_NotifyIconGetRect(&icon) }.ok()
}

fn high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: `contrast` holds `cbSize` bytes and outlives the call.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && contrast.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0
}

/// Runs the picked command, if any; one menu at a time, and it closes the flyout.
fn open_menu(window: HWND, at: POINT) {
    if TRAY.with_borrow(|t| t.menu_open) {
        return;
    }
    flyout::close();
    let settings = settings::in_force();
    let apps = settings::excluded_menu(&watch::recent_apps(), &settings.exclude);
    let offer = (update::offered(), update::updating());
    match build_menu(&settings, &apps, autostart::is_enabled(), offer) {
        Ok(menu) => show_menu(window, menu, at, &apps),
        Err(e) => log!("tray: no menu: {e}"),
    }
}

/// The `Excluded apps` submenu alone, as a popup at `at`; its pick runs through [`run`].
pub(crate) fn open_excluded(window: HWND, at: POINT) {
    if TRAY.with_borrow(|t| t.menu_open) {
        return;
    }
    let settings = settings::in_force();
    let apps = settings::excluded_menu(&watch::recent_apps(), &settings.exclude);
    match filled(|menu| fill_excluded(menu, &apps)) {
        Ok(menu) => show_menu(window, menu, at, &apps),
        Err(e) => log!("tray: no Excluded apps menu: {e}"),
    }
}

/// Shows `menu` at `at` and destroys it; `apps` is the `Excluded apps` list it shows.
fn show_menu(window: HWND, menu: HMENU, at: POINT, apps: &[(String, bool)]) {
    TRAY.with_borrow_mut(|t| t.menu_open = true);
    // SAFETY: plain calls on our own window and menu.
    let (chosen, failed) = unsafe {
        // So a click elsewhere closes it; the clicked icon's program may take the foreground.
        let _ = SetForegroundWindow(window);
        apply_menu_theme();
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
        run(window, id, Some(apps));
    }
}

/// Windows mode, which the taskbar follows: `SystemUsesLightTheme` 0; missing or unreadable is light.
pub(crate) fn windows_is_dark() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: `value` holds `size` bytes; both outlive the call.
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    read.is_ok() && value == 0
}

/// uxtheme's unnamed `SetPreferredAppMode` (export 135) and `FlushMenuThemes` (export 136).
type MenuTheming = (
    unsafe extern "system" fn(i32) -> i32,
    unsafe extern "system" fn(),
);

/// Looked up once; when missing, logged once and menus stay light.
fn menu_theming() -> Option<MenuTheming> {
    static FOUND: OnceLock<Option<MenuTheming>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        find_menu_theming()
            .inspect_err(|why| log!("tray: no dark menus: {why}"))
            .ok()
    })
}

fn find_menu_theming() -> Result<MenuTheming, String> {
    type Found = unsafe extern "system" fn() -> isize;
    // SAFETY: a system DLL from System32 only; never freed, so its exports stay valid.
    let module = unsafe {
        LoadLibraryExW(
            w!("uxtheme.dll"),
            HANDLE::default(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map_err(|e| format!("uxtheme.dll: {e}"))?;
    let export = |ordinal: usize| -> Result<Found, String> {
        // SAFETY: an ordinal in place of a name, as GetProcAddress takes it.
        let found = unsafe { GetProcAddress(module, PCSTR(std::ptr::without_provenance(ordinal))) };
        found.ok_or_else(|| {
            let why = windows::core::Error::from_win32();
            format!("uxtheme.dll has no export {ordinal}: {why}")
        })
    };
    let (set_mode, flush) = (export(135)?, export(136)?);
    // SAFETY: Windows 10 1903 and later export these two by these numbers with these signatures.
    Ok(unsafe {
        (
            std::mem::transmute::<Found, unsafe extern "system" fn(i32) -> i32>(set_mode),
            std::mem::transmute::<Found, unsafe extern "system" fn()>(flush),
        )
    })
}

/// Dark or light menus as Windows mode is now, High Contrast's own colours; right before each menu shows.
fn apply_menu_theme() {
    let Some((set_mode, flush)) = menu_theming() else {
        return;
    };
    let mode = if high_contrast() {
        APP_MODE_DEFAULT
    } else if windows_is_dark() {
        FORCE_DARK
    } else {
        FORCE_LIGHT
    };
    // SAFETY: the two exports as found, with a mode they take.
    unsafe {
        set_mode(mode);
        flush();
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

/// PRD section 6's menu; `Update to vX.Y.Z…` only for an `offered` version, greyed while `updating`.
fn build_menu(
    settings: &Settings,
    apps: &[(String, bool)],
    start_at_login: bool,
    (offered, updating): (Option<Version>, bool),
) -> windows::core::Result<HMENU> {
    filled(|menu| {
        // SAFETY: a plain call; the text outlives it.
        unsafe { AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(label())) }?;
        separator(menu)?;
        item(menu, CMD_ENABLED, look::ENABLED, settings.enabled)?;
        let animation = submenu(menu, w!("Animation"))?;
        item(animation, CMD_ANIM_MAC, "Mac-style", false)?;
        item(animation, CMD_ANIM_SLIDE, "Slide", false)?;
        item(animation, CMD_ANIM_OFF, "Off", false)?;
        let chosen = match settings.animation {
            Animation::Mac => CMD_ANIM_MAC,
            Animation::Slide => CMD_ANIM_SLIDE,
            Animation::Off => CMD_ANIM_OFF,
        };
        // SAFETY: a plain call on a menu made here.
        unsafe {
            CheckMenuRadioItem(
                animation,
                u32::from(CMD_ANIM_MAC),
                u32::from(CMD_ANIM_OFF),
                u32::from(chosen),
                MF_BYCOMMAND.0,
            )
        }?;
        fill_excluded(submenu(menu, w!("Excluded apps"))?, apps)?;
        separator(menu)?;
        item(menu, CMD_START_AT_LOGIN, "Start at login", start_at_login)?;
        let updates = submenu(menu, w!("Updates"))?;
        item(
            updates,
            CMD_CHECK_UPDATES_AUTO,
            "Check automatically",
            settings.check_for_updates,
        )?;
        item(updates, CMD_CHECK_NOW, "Check now", false)?;
        if let Some(version) = offered {
            let grey = if updating { MF_GRAYED } else { MF_STRING };
            let text = HSTRING::from(format!("Update to v{version}…"));
            // SAFETY: plain calls; the text outlives them. The default item is drawn bold.
            unsafe {
                AppendMenuW(menu, MF_STRING | grey, usize::from(CMD_UPDATE), &text)?;
                SetMenuDefaultItem(menu, u32::from(CMD_UPDATE), 0)?;
            }
        }
        separator(menu)?;
        item(menu, CMD_OPEN_LOG, "Open log", false)?;
        item(menu, CMD_SHOW_ALL, "Show all windows", false)?;
        item(menu, CMD_QUIT, "Quit wingspan", false)
    })
}

/// The recent apps, ticked when excluded, then `Edit list…`.
fn fill_excluded(menu: HMENU, apps: &[(String, bool)]) -> windows::core::Result<()> {
    if apps.is_empty() {
        // SAFETY: a plain call.
        unsafe { AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, w!("No apps seen yet")) }?;
    }
    for (id, (exe, ticked)) in (CMD_EXCLUDE_FIRST..=u16::MAX).zip(apps) {
        // `&` would underline the next letter.
        item(menu, id, &exe.replace('&', "&&"), *ticked)?;
    }
    separator(menu)?;
    item(menu, CMD_EDIT_EXCLUDED, "Edit list…", false)
}

/// A new popup menu as `fill` leaves it; destroyed with its submenus if that fails.
fn filled(fill: impl FnOnce(HMENU) -> windows::core::Result<()>) -> windows::core::Result<HMENU> {
    // SAFETY: a plain call.
    let menu = unsafe { CreatePopupMenu() }?;
    fill(menu).inspect_err(|_| {
        // SAFETY: the menu made above, shown nowhere.
        let _ = unsafe { DestroyMenu(menu) };
    })?;
    Ok(menu)
}

/// A new submenu under `text`; once attached it goes with `menu`, else it is destroyed here.
fn submenu(menu: HMENU, text: PCWSTR) -> windows::core::Result<HMENU> {
    // SAFETY: plain calls on menus made here; `text` is static.
    unsafe {
        let sub = CreatePopupMenu()?;
        AppendMenuW(menu, MF_POPUP, sub.0 as usize, text).inspect_err(|_| {
            let _ = DestroyMenu(sub);
        })?;
        Ok(sub)
    }
}

fn item(menu: HMENU, id: u16, text: &str, ticked: bool) -> windows::core::Result<()> {
    let tick = if ticked { MF_CHECKED } else { MF_STRING };
    // SAFETY: a plain call; the text outlives it.
    unsafe {
        AppendMenuW(
            menu,
            MF_STRING | tick,
            usize::from(id),
            &HSTRING::from(text),
        )
    }
}

fn separator(menu: HMENU) -> windows::core::Result<()> {
    // SAFETY: a plain call.
    unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) }
}

/// `shown` is the `Excluded apps` list the menu showed (`None`: the list as it would show now).
pub(crate) fn run(window: HWND, id: u16, shown: Option<&[(String, bool)]>) -> bool {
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
        CMD_OPEN_DOCS => open(look::DOCS),
        CMD_SHOW_ALL => {
            log!("menu: show all windows");
            watch::show_all("menu");
        }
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

/// A file or a web page. On a thread of its own: the shell may be slow and wants an STA, which wingspan's thread is not.
fn open(what: impl Into<OsString>) {
    let what = what.into();
    let opened = std::thread::Builder::new()
        .name("open".to_owned())
        .spawn(move || {
            let file = HSTRING::from(what.as_os_str());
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
                log!("menu: opened {}", what.display());
            } else {
                log!(
                    "menu: cannot open {}: ShellExecute {code}: {error}",
                    what.display()
                );
            }
        });
    if let Err(e) = opened {
        log!("menu: cannot open it: no thread: {e}");
    }
}
