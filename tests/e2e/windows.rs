//! The driver's test windows, on its threads or (`--window`) in a driver copy; window queries.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, COLORREF, CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, POINTL, RECT,
    TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_CLOAKED_SHELL, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_CLOAKED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DwmExtendFrameIntoClientArea, DwmGetWindowAttribute,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CDS_NORESET, CDS_TYPE, CDS_UPDATEREGISTRY, COLOR_HIGHLIGHT, COLOR_WINDOW,
    ChangeDisplaySettingsExW, ClientToScreen, CreateSolidBrush, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION, DeleteObject,
    ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EndPaint, EnumDisplayMonitors,
    EnumDisplaySettingsW, FillRect, GetDC, GetMonitorInfoW, GetPixel, HBRUSH, HDC, HMONITOR,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, PAINTSTRUCT,
    ReleaseDC, ScreenToClient,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_BINARY, RRF_RT_REG_BINARY, RegGetValueW, RegSetKeyValueW,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SUSPEND_RESUME,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCondition, NotifyWinEvent, TreeScope_Descendants,
    UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
    UIA_NamePropertyId,
};
use windows::Win32::UI::Controls::{MARGINS, STATE_SYSTEM_INVISIBLE, ShowScrollBar};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, DPI_AWARENESS_CONTEXT_UNAWARE, GetDpiForWindow,
    GetSystemMetricsForDpi, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, SendInput, VK_ESCAPE, VK_F11,
    VK_LWIN, VK_UP,
};
use windows::Win32::UI::Shell::{
    ABE_LEFT, ABE_TOP, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS, ABM_SETSTATE,
    ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, CreateMenu, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE,
    FindWindowExW, FindWindowW, GA_PARENT, GA_ROOT, GUI_INMOVESIZE, GUITHREADINFO, GW_OWNER,
    GWL_STYLE, GetAncestor, GetClassNameW, GetClientRect, GetForegroundWindow, GetGUIThreadInfo,
    GetMessageW, GetPropW, GetScrollBarInfo, GetWindow, GetWindowLongPtrW, GetWindowPlacement,
    GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT,
    HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_BOTTOM, HWND_TOP,
    HWND_TOPMOST, IDC_ARROW, ISMEX_CALLBACK, ISMEX_SEND, InSendMessageEx, InternalGetWindowText,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, MF_POPUP, MF_STRING,
    MINMAXINFO, MSG, NCCALCSIZE_PARAMS, OBJID_HSCROLL, OBJID_VSCROLL, OBJID_WINDOW, PM_NOREMOVE,
    PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassW, RemovePropW, SB_BOTH, SC_MAXIMIZE,
    SC_MINIMIZE, SC_RESTORE, SCROLLBARINFO, SHOW_WINDOW_CMD, SIZE_MAXIMIZED, SIZE_RESTORED,
    SM_CXVSCROLL, SM_CYHSCROLL, SMTO_ABORTIFHUNG, SW_HIDE, SW_MAXIMIZE, SW_RESTORE,
    SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageTimeoutW,
    SendMessageW, SetCursorPos, SetForegroundWindow, SetMenu, SetPropW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TITLEBARINFOEX, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WA_INACTIVE, WINDOW_EX_STYLE, WINDOW_STYLE, WINDOWPLACEMENT, WINDOWPOS,
    WM_ACTIVATE, WM_APP, WM_CHAR, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_GETTITLEBARINFOEX, WM_KEYDOWN, WM_LBUTTONDOWN, WM_NCCALCSIZE,
    WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_PAINT, WM_SIZE, WM_SYSCHAR, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WM_TIMER, WM_WINDOWPOSCHANGED, WM_WINDOWPOSCHANGING, WNDCLASSW, WS_CAPTION,
    WS_EX_DLGMODALFRAME, WS_EX_LEFTSCROLLBAR, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_HSCROLL, WS_MAXIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_THICKFRAME, WS_VSCROLL,
    WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, VARIANT, w};
use wingspan::decide::{OPEN_GRACE, REVEAL_DWELL, SLIDE};
use wingspan::desktops::exe_file_name;

use crate::checks::*;
use crate::driver::note;
use crate::input::*;

pub fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

/// Neither wingspan's nor a test's: both run from files the driver was given.
fn foreign(hwnd: HWND) -> bool {
    exe_file_name(hwnd).is_some_and(|exe| {
        !["wingspan.exe", "e2e.exe"]
            .iter()
            .any(|own| exe.eq_ignore_ascii_case(own))
    })
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed along with it.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// One window under a point: its class and its `WM_NCHITTEST` answer (`None`: no answer).
pub struct Hit {
    pub window: HWND,
    pub class: String,
    pub hit: Option<isize>,
}

/// From the window under `point` up to its root, each asked as wingspan asks, `wait_ms` at most.
pub fn hit_chain(point: POINT, wait_ms: u32) -> Vec<Hit> {
    // MAKELPARAM(x, y), as wingspan sends it.
    let lparam = ((u32::from(point.y as u16) << 16) | u32::from(point.x as u16)) as isize;
    // SAFETY: plain queries.
    let (mut window, root) = unsafe {
        let under = WindowFromPoint(point);
        (under, GetAncestor(under, GA_ROOT))
    };
    let mut chain = Vec::new();
    while !window.is_invalid() && chain.len() < 8 {
        let mut hit = 0usize;
        // SAFETY: plain call; `hit` outlives it.
        let answered = unsafe {
            SendMessageTimeoutW(
                window,
                WM_NCHITTEST,
                WPARAM(0),
                LPARAM(lparam),
                SMTO_ABORTIFHUNG,
                wait_ms,
                Some(&mut hit),
            )
        };
        chain.push(Hit {
            window,
            class: class_name(window),
            hit: (answered.0 != 0).then_some(hit as isize),
        });
        if window == root {
            break;
        }
        // SAFETY: plain query.
        window = unsafe { GetAncestor(window, GA_PARENT) };
    }
    chain
}

/// A [`hit_chain`] for a note, the window under the point first.
pub fn chain_text(chain: &[Hit]) -> String {
    let named = |hit: Option<isize>| match hit {
        None => "no answer".to_owned(),
        Some(-1) => "HTTRANSPARENT".to_owned(),
        Some(1) => "HTCLIENT".to_owned(),
        Some(2) => "HTCAPTION".to_owned(),
        Some(9) => "HTMAXBUTTON".to_owned(),
        Some(n) => n.to_string(),
    };
    chain
        .iter()
        .map(|h| format!("{:#x} {:?} {}", h.window.0 as usize, h.class, named(h.hit)))
        .collect::<Vec<_>>()
        .join(" < ")
}

pub fn foreground() -> HWND {
    // SAFETY: plain query.
    unsafe { GetForegroundWindow() }
}

/// The foreground window, described for an error message.
pub fn foreground_text() -> String {
    describe(foreground())
}

/// A window, described for an error message: handle, class and program.
pub fn describe(window: HWND) -> String {
    if window.is_invalid() {
        "none".to_owned()
    } else {
        format!(
            "{:#x} {:?} of {:?}",
            window.0 as usize,
            class_name(window),
            exe_name(window_pid(window))
        )
    }
}

/// The file name of a process's exe, such as `explorer.exe`; empty if Windows does not say.
pub fn exe_name(pid: u32) -> String {
    let path = exe_path(pid);
    path.rsplit('\\').next().unwrap_or_default().to_owned()
}

/// The full path of a process's exe; empty if Windows does not say.
pub fn exe_path(pid: u32) -> String {
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: the handle is closed before returning; `len` is the buffer's real size in characters.
    let named = unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let named = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        named
    };
    if named.is_err() {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// A closed Start menu's window can stay foreground, cloaked (VM, after a reboot): check it shows.
pub fn start_menu_open() -> bool {
    let window = foreground();
    is_start_menu(window) && !is_cloaked(window)
}

/// Task View in front: Explorer's XAML host titled `Task View` (the VM is English), shown.
pub fn task_view_open() -> bool {
    let window = foreground();
    // SAFETY: plain query. A closed host can stay in front, hidden or cloaked.
    is_task_view(window) && unsafe { IsWindowVisible(window) }.as_bool() && !is_cloaked(window)
}

/// Whether `window` is Task View's, open or not.
pub fn is_task_view(window: HWND) -> bool {
    !window.is_invalid()
        && class_name(window) == "XamlExplorerHostIslandWindow"
        && title(window) == "Task View"
        && exe_name(window_pid(window)).eq_ignore_ascii_case("explorer.exe")
}

/// Sends the window no message (`InternalGetWindowText`): a busy Explorer never holds the driver.
fn title(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed along with it.
    let len = unsafe { InternalGetWindowText(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// As Windows does with the closed Start menu's window and with windows on another desktop.
pub fn is_cloaked(window: HWND) -> bool {
    cloak_flags(window) != 0
}

/// `DWMWA_CLOAKED` as DWM reads it: 0 shown, 1 by its app, 2 by the shell, 4 with its owner.
pub fn cloak_flags(window: HWND) -> u32 {
    let mut cloaked = 0u32;
    // SAFETY: plain query into a u32 that outlives the call.
    let asked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    if asked.is_ok() { cloaked } else { 0 }
}

/// Hidden by the shell: its cloak (`SetCloak`), or another desktop.
pub fn cloaked_by_shell(window: HWND) -> bool {
    cloak_flags(window) == DWM_CLOAKED_SHELL
}

/// The shell's cloak hides it, alone or with its owner (an owned window can read 2 | 4).
pub fn hidden_by_shell(window: HWND) -> bool {
    cloak_flags(window) & DWM_CLOAKED_SHELL != 0
}

/// The top-level window there, as a click finds it.
pub fn window_at(at: POINT) -> HWND {
    // SAFETY: plain queries.
    unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) }
}

/// `owner` is the window's owner, or that one's owner and so on.
pub fn owns(owner: HWND, window: HWND) -> bool {
    // SAFETY: plain query.
    let up = |h: &HWND| unsafe { GetWindow(*h, GW_OWNER) }.ok();
    std::iter::successors(up(&window), up)
        .take(16)
        .any(|h| h == owner)
}

/// The screen's colour there as composed: red, green, blue.
pub fn pixel(x: i32, y: i32) -> [u8; 3] {
    // SAFETY: plain calls; the screen's DC is released.
    let c = unsafe {
        let screen = GetDC(None);
        let c = GetPixel(screen, x, y).0;
        ReleaseDC(None, screen);
        c
    };
    [c as u8, (c >> 8) as u8, (c >> 16) as u8]
}

pub fn is_window_visible(window: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindowVisible(window) }.as_bool()
}

/// A window's title; empty if it has none or is gone.
pub fn window_title(window: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed along with it.
    let len = unsafe { GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// A screen: its device name (as wingspan logs it), its rectangle and its work area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub device: String,
    pub rect: RECT,
    pub work: RECT,
}

fn screen_info(monitor: HMONITOR) -> Option<Screen> {
    if monitor.is_invalid() {
        return None;
    }
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: MONITORINFOEXW begins with MONITORINFO; `cbSize` tells Windows which it is.
    let found = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool();
    let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
    found.then(|| Screen {
        device: String::from_utf16_lossy(&info.szDevice[..end]),
        rect: info.monitorInfo.rcMonitor,
        work: info.monitorInfo.rcWork,
    })
}

/// Every screen, in the order Windows lists them.
pub fn screens() -> Vec<Screen> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the `Vec` passed below, alive during the call.
        unsafe { (*(found.0 as *mut Vec<HMONITOR>)).push(monitor) };
        TRUE
    }
    let mut found: Vec<HMONITOR> = Vec::new();
    // SAFETY: `add` runs only during this call, while `found` lives.
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(add),
            LPARAM(&raw mut found as isize),
        )
    };
    found.into_iter().filter_map(screen_info).collect()
}

/// The screen a window is on (the nearest, as Windows counts it).
pub fn screen_of(window: HWND) -> Option<Screen> {
    // SAFETY: plain query.
    screen_info(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) })
}

/// The primary screen, whose top-left is (0, 0).
pub fn primary_screen() -> Screen {
    // SAFETY: plain query.
    screen_info(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
        .unwrap_or_else(|| panic!("no primary screen"))
}

/// The screen left of the primary (found by its place, never its device name), if there is one.
pub fn left_screen() -> Option<Screen> {
    let primary = primary_screen();
    let probe = POINT {
        x: primary.rect.left - 1,
        y: (primary.rect.top + primary.rect.bottom) / 2,
    };
    // SAFETY: plain query.
    screen_info(unsafe { MonitorFromPoint(probe, MONITOR_DEFAULTTONULL) })
}

/// The main taskbar and the one on each other screen.
fn taskbars() -> Vec<HWND> {
    let mut bars = Vec::new();
    // SAFETY: plain queries with static class names.
    unsafe {
        if let Ok(main) = FindWindowExW(
            HWND::default(),
            HWND::default(),
            w!("Shell_TrayWnd"),
            PCWSTR::null(),
        ) {
            bars.push(main);
        }
        let mut after = HWND::default();
        while let Ok(next) = FindWindowExW(
            HWND::default(),
            after,
            w!("Shell_SecondaryTrayWnd"),
            PCWSTR::null(),
        ) {
            bars.push(next);
            after = next;
        }
    }
    bars
}

/// A UI Automation element as found: name, control type and rectangle on screen.
#[derive(Debug, Clone)]
pub struct Element {
    pub name: String,
    pub kind: i32,
    pub rect: RECT,
}

/// UI Automation's root object, with COM's process-wide apartment kept up for it.
fn automation() -> Option<IUIAutomation> {
    static MTA: Once = Once::new();
    // SAFETY: plain call; the cookie is kept for the life of the process on purpose.
    MTA.call_once(|| {
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    // SAFETY: plain COM call.
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok()
}

/// The elements under `windows` that match `condition`, in tree order, read in one pass each.
fn elements(
    ua: &IUIAutomation,
    windows: &[HWND],
    condition: &IUIAutomationCondition,
) -> Vec<Element> {
    let mut found = Vec::new();
    // SAFETY: COM calls on live objects; each result is checked before use.
    unsafe {
        let Ok(cache) = ua.CreateCacheRequest() else {
            return found;
        };
        for property in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_BoundingRectanglePropertyId,
        ] {
            let _ = cache.AddProperty(property);
        }
        for &window in windows {
            let Ok(root) = ua.ElementFromHandle(window) else {
                continue;
            };
            let Ok(all) = root.FindAllBuildCache(TreeScope_Descendants, condition, &cache) else {
                continue;
            };
            for i in 0..all.Length().unwrap_or(0) {
                let Ok(element) = all.GetElement(i) else {
                    continue;
                };
                found.push(Element {
                    name: element
                        .CachedName()
                        .map(|name| name.to_string())
                        .unwrap_or_default(),
                    kind: element.CachedControlType().map_or(0, |kind| kind.0),
                    rect: element.CachedBoundingRectangle().unwrap_or_default(),
                });
            }
        }
    }
    found
}

/// Every button on every taskbar, through UI Automation.
pub fn taskbar_buttons() -> Vec<Element> {
    let Some(ua) = automation() else {
        return Vec::new();
    };
    // SAFETY: plain COM call.
    let buttons = unsafe {
        ua.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_ButtonControlTypeId.0),
        )
    };
    match buttons {
        Ok(buttons) => elements(&ua, &taskbars(), &buttons),
        Err(_) => Vec::new(),
    }
}

/// The first taskbar button whose name starts with `name`: a window's title, or its app's name.
pub fn taskbar_button(name: &str) -> Option<RECT> {
    taskbar_buttons()
        .into_iter()
        .find(|button| button.name.starts_with(name))
        .map(|button| button.rect)
}

/// The shell's top-level windows that may hold a view (Alt+Tab, Task View, a thumbnail flyout).
fn shell_views() -> Vec<HWND> {
    let shell = crate::driver::shell_pid();
    let bars = taskbars();
    let front = foreground();
    let mut views = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain query; every top-level window in turn.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, PCWSTR::null(), PCWSTR::null()) }
    {
        after = next;
        let class = class_name(next);
        // SAFETY: plain query; a window that went away just fails it.
        let visible = unsafe { IsWindowVisible(next) }.as_bool();
        // The foreground window shows, whatever its cloak flags say.
        let shown = visible && (!is_cloaked(next) || next == front);
        let of_shell = Some(window_pid(next)) == shell || class == "XamlExplorerHostIslandWindow";
        if shown && of_shell && !bars.contains(&next) && class != "Progman" && class != "WorkerW" {
            views.push(next);
        }
    }
    views
}

/// UI Automation's "has a name" condition.
fn named(ua: &IUIAutomation) -> Option<IUIAutomationCondition> {
    // SAFETY: plain COM calls.
    unsafe {
        ua.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(""))
            .and_then(|empty| ua.CreateNotCondition(&empty))
    }
    .ok()
}

/// Named elements of the shell's views that show (Alt+Tab, Task View, a thumbnail flyout).
pub fn shell_items() -> Vec<Element> {
    let Some(ua) = automation() else {
        return Vec::new();
    };
    match named(&ua) {
        Some(named) => elements(&ua, &shell_views(), &named),
        None => Vec::new(),
    }
}

/// For a failure message: every XAML shell host, shown or not, and what UI Automation finds in it.
pub fn shell_views_text() -> String {
    let ua = automation();
    let condition = ua.as_ref().and_then(named);
    let views = shell_views();
    let mut hosts = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain query; every top-level window in turn.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, PCWSTR::null(), PCWSTR::null()) }
    {
        after = next;
        if class_name(next) != "XamlExplorerHostIslandWindow" {
            continue;
        }
        let found = match (&ua, &condition) {
            (Some(ua), Some(condition)) => elements(ua, &[next], condition).len().to_string(),
            _ => "no UI Automation".to_owned(),
        };
        hosts.push(format!(
            "{:?} visible {} cloak {} read {} named {found}",
            next.0,
            // SAFETY: plain query.
            unsafe { IsWindowVisible(next) }.as_bool(),
            cloak_flags(next),
            views.contains(&next),
        ));
    }
    format!(
        "foreground {}; XAML hosts: [{}]",
        describe(foreground()),
        hosts.join("; ")
    )
}

/// Whether `window` belongs to the Start menu or the search it turns into, open or not.
pub fn is_start_menu(window: HWND) -> bool {
    const START: [&str; 3] = [
        "StartMenuExperienceHost.exe",
        "SearchHost.exe",
        "SearchApp.exe",
    ];
    !window.is_invalid() && {
        let exe = exe_name(window_pid(window));
        START.iter().any(|s| s.eq_ignore_ascii_case(&exe))
    }
}

const TEST_CLASS: PCWSTR = w!("wingspan-e2e");

/// Chromium's window class.
pub const CHROMIUM_CLASS: PCWSTR = w!("Chrome_WidgetWin_1");

/// A maximize within [`OPEN_GRACE`] counts as opening; wingspan may see a window 300 ms late.
pub const OPEN_WAIT: Duration = Duration::from_millis(OPEN_GRACE.as_millis() as u64 + 500);

/// From this run or an earlier one, in this process or another (an elevated one included).
pub fn find_test_window(title: &str) -> Option<HWND> {
    // SAFETY: plain query with a static class name and a NUL-terminated title.
    unsafe {
        FindWindowExW(
            HWND::default(),
            HWND::default(),
            TEST_CLASS,
            &HSTRING::from(title),
        )
    }
    .ok()
}

/// Every test window that exists, from this run or an earlier one, in any process.
pub fn test_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, TEST_CLASS, PCWSTR::null()) }
    {
        found.push(next);
        after = next;
    }
    found
}

/// Who runs a test window's message pump.
enum Owner {
    Thread(JoinHandle<()>),
    /// A copy of the driver started with `--window`.
    Process(Child),
}

impl Owner {
    fn finished(&mut self) -> bool {
        match self {
            Owner::Thread(pump) => pump.is_finished(),
            Owner::Process(child) => !matches!(child.try_wait(), Ok(None)),
        }
    }

    /// Waits (with the driver's patience) for the pump to end after the window was asked to close.
    fn wait(mut self, timeout: Duration) -> bool {
        if !wait_until(timeout, || self.finished()) {
            if let Owner::Process(child) = &mut self {
                let _ = child.kill();
                let _ = child.wait();
            }
            return false;
        }
        match self {
            Owner::Thread(pump) => {
                let _ = pump.join();
            }
            Owner::Process(mut child) => {
                let _ = child.wait();
            }
        }
        true
    }
}

/// A plain resizable captioned window with a maximize box and its own message pump; closed on drop.
pub struct TestWindow {
    hwnd: HWND,
    title: String,
    /// What wingspan calls its app (see [`test_app_name`]).
    app: String,
    /// When the driver first found it on screen.
    appeared: Instant,
    owner: Option<Owner>,
}

/// How [`TestWindow::open_helper`] starts a window in another process.
#[derive(Default)]
pub struct Helper<'a> {
    /// A renamed copy of the driver (see [`renamed_driver`]); the driver itself if `None`.
    pub exe: Option<&'a Path>,
    /// `--window` flags for it (see [`host_window`]).
    pub flags: &'a [&'a str],
    /// Return right after the click, not [`OPEN_WAIT`] later: for windows maximizing as they open.
    pub no_wait: bool,
    /// The window takes the foreground itself; clicked only if that fails within [`TIMEOUT`].
    pub takes_foreground: bool,
    /// Never clicked (with `--no-activate`: it may open hidden on a space not shown).
    pub no_activate: bool,
    /// Opens in front, as an app started from the shell: the driver lets its process take the foreground.
    pub in_front: bool,
}

impl TestWindow {
    /// On a driver thread, brought to the foreground the way a user would: by clicking it.
    pub fn open(title: &str) -> TestWindow {
        TestWindow::open_of(title, TEST_CLASS, WINDOW_EX_STYLE::default())
    }

    /// [`TestWindow::open`] with a dialog's frame (see [`Kind::Dialog`]): M9 leaves it on the shown space.
    pub fn open_dialog(title: &str) -> TestWindow {
        TestWindow::open_of(title, TEST_CLASS, WS_EX_DLGMODALFRAME)
    }

    /// The reset does not know [`CHROMIUM_CLASS`]: the scenario closes it (or drops it).
    pub fn open_chromium(title: &str) -> TestWindow {
        TestWindow::open_of(title, CHROMIUM_CLASS, WINDOW_EX_STYLE::default())
    }

    fn open_of(title: &str, class: PCWSTR, ex: WINDOW_EX_STYLE) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        // A PCWSTR is not Send; its static text is.
        let class = class.0 as usize;
        let pump = thread::spawn(move || {
            let created = create_window_styled(
                PCWSTR(class as *const u16),
                &owned,
                SW_SHOWNORMAL,
                (WS_OVERLAPPEDWINDOW, ex),
                None,
                HWND::default(),
            );
            let ok = created.is_ok();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            if ok {
                pump_messages();
            }
        });
        // The first window of a fresh exe can take well over READY_TIMEOUT under emulation.
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT * 3)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        let window = TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        };
        window.activate();
        thread::sleep(OPEN_WAIT);
        window
    }

    /// Shown without taking the foreground, as a window opening behind another does.
    pub fn open_unactivated(title: &str) -> TestWindow {
        // Its sender gone, it is never maximized.
        let (_, never) = mpsc::channel();
        TestWindow::open_maximizing(title, never)
    }

    /// Shown unactivated; maximizes itself when `go` says so (within [`TIMEOUT`]); returns at once.
    pub fn open_maximizing(title: &str, go: mpsc::Receiver<()>) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        let pump = thread::spawn(move || {
            let created = create_window(&owned, SW_SHOWNOACTIVATE);
            let hwnd = created.as_ref().ok().copied();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            let Some(hwnd) = hwnd else {
                return;
            };
            if go.recv_timeout(patient(TIMEOUT)).is_ok() {
                // SAFETY: calls on this thread's own window; the property is a number, no handle.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    if let Some(showing) = SHOWING.get() {
                        let us = showing.elapsed().as_micros() as usize;
                        let _ = SetPropW(hwnd, MAXIMIZED_AFTER_PROP, HANDLE((us + 1) as *mut _));
                    }
                }
            }
            pump_messages();
        });
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        }
    }

    /// Shown unactivated; maximized (so activated) `after` its show, then nudged for `moving`.
    pub fn open_maximizing_after(title: &str, after: Duration, moving: Duration) -> TestWindow {
        TestWindow::maximizing_after(title, after, moving, WINDOW_EX_STYLE::default())
    }

    /// [`TestWindow::open_maximizing_after`] with a dialog's frame (see [`Kind::Dialog`]): M9 leaves it on the shown space.
    pub fn open_dialog_maximizing_after(
        title: &str,
        after: Duration,
        moving: Duration,
    ) -> TestWindow {
        TestWindow::maximizing_after(title, after, moving, WS_EX_DLGMODALFRAME)
    }

    fn maximizing_after(
        title: &str,
        after: Duration,
        moving: Duration,
        ex: WINDOW_EX_STYLE,
    ) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        let pump = thread::spawn(move || {
            let created = create_window_styled(
                TEST_CLASS,
                &owned,
                SW_SHOWNOACTIVATE,
                (WS_OVERLAPPEDWINDOW, ex),
                None,
                HWND::default(),
            );
            let hwnd = created.as_ref().ok().copied();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            let (Some(hwnd), Some(shown)) = (hwnd, SHOWING.get()) else {
                return;
            };
            wait_past(shown, after);
            // SAFETY: a call on this thread's own window.
            let _ = unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
            say_since(hwnd, MAXIMIZED_AFTER_PROP, shown);
            nudge_till(hwnd, shown, after + moving);
            // SAFETY: a property of this thread's own window; a flag (non-null), no handle.
            let _ = unsafe { SetPropW(hwnd, AWAKE_PROP, HANDLE(std::ptr::dangling_mut())) };
            pump_messages();
        });
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        }
    }

    /// Shown unactivated, maximized `after` later (spun), then sunk and its thread busy for `busy`.
    pub fn open_busy_after_maximize(title: &str, after: Duration, busy: Duration) -> TestWindow {
        let (sent, received) = mpsc::channel();
        let owned = title.to_owned();
        let pump = thread::spawn(move || {
            let created = create_window(&owned, SW_HIDE);
            let hwnd = created.as_ref().ok().copied();
            let _ = sent.send(created.map(|hwnd| hwnd.0 as isize));
            let Some(hwnd) = hwnd else {
                return;
            };
            // Created hidden, so wingspan's first sight is the show, not the slower creation.
            thread::sleep(HIDDEN_FOR);
            // SAFETY: calls on this thread's own window.
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                spin_for(after);
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                let _ = SetWindowPos(
                    hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            // Messages sent to it now wait.
            thread::sleep(busy);
            // SAFETY: a property of this thread's own window; a flag (non-null), no handle.
            let _ = unsafe { SetPropW(hwnd, AWAKE_PROP, HANDLE(std::ptr::dangling_mut())) };
            pump_messages();
        });
        let hwnd = match received.recv_timeout(patient(READY_TIMEOUT)) {
            Ok(Ok(raw)) => HWND(raw as *mut _),
            Ok(Err(e)) => panic!("open {title:?}: {e}"),
            Err(e) => panic!("open {title:?}: {e}"),
        };
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: test_app_name(),
            appeared: Instant::now(),
            owner: Some(Owner::Thread(pump)),
        }
    }

    /// In another process, so the driver no longer owns the foreground once it is clicked.
    pub fn open_in_process(title: &str) -> TestWindow {
        TestWindow::open_helper(title, &Helper::default())
    }

    /// [`TestWindow::open_in_process`], started as `helper` says.
    pub fn open_helper(title: &str, helper: &Helper) -> TestWindow {
        let exe = match helper.exe {
            Some(exe) => exe.to_owned(),
            None => std::env::current_exe().unwrap_or_else(|e| panic!("own exe: {e}")),
        };
        let app = exe
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| panic!("open {title:?}: {} has no file name", exe.display()));
        let mut child = Command::new(&exe)
            .args(["--window", title])
            .args(helper.flags)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("open {title:?} in a process ({}): {e}", exe.display()));
        let pid = child.id();
        if helper.in_front {
            // As the shell does for an app it starts; the empty event makes the driver the last input's sender.
            send_empty_input();
            // SAFETY: plain call; a refusal leaves the window opening behind.
            let _ = unsafe { AllowSetForegroundWindow(pid) };
        }
        let mut hwnd = None;
        if !wait_until(READY_TIMEOUT, || {
            hwnd = test_windows().into_iter().find(|&w| window_pid(w) == pid);
            hwnd.is_some()
        }) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("open {title:?} in a process: no window appeared");
        }
        let window = TestWindow {
            hwnd: hwnd.unwrap_or_default(),
            title: title.to_owned(),
            app,
            appeared: Instant::now(),
            owner: Some(Owner::Process(child)),
        };
        if !helper.no_activate
            && !(helper.takes_foreground && wait_until(TIMEOUT, || foreground() == window.hwnd))
        {
            window.activate();
        }
        if !helper.no_wait {
            thread::sleep(OPEN_WAIT);
        }
        window
    }

    /// One the driver did not open and cannot close (an elevated helper hosts it): only looked at.
    pub fn adopt(hwnd: HWND, title: &str, app: &str) -> TestWindow {
        TestWindow {
            hwnd,
            title: title.to_owned(),
            app: app.to_owned(),
            appeared: Instant::now(),
            owner: None,
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Left-button presses its client area has had (any process's test window).
    pub fn clicks(&self) -> usize {
        // SAFETY: plain query; a window property is readable from any process.
        unsafe { GetPropW(self.hwnd, CLICKS_PROP) }.0 as usize
    }

    /// Key presses and characters it has had (any process's test window).
    pub fn keys(&self) -> usize {
        // SAFETY: plain query; a window property is readable from any process.
        unsafe { GetPropW(self.hwnd, KEYS_PROP) }.0 as usize
    }

    /// Its exe's file stem (the driver's exes have no version resource).
    pub fn app(&self) -> &str {
        &self.app
    }

    pub fn appeared(&self) -> Instant {
        self.appeared
    }

    /// As the helper measured it, from before showing to after maximizing: at least what we see.
    pub fn maximized_after(&self) -> Option<Duration> {
        self.said_since(MAXIMIZED_AFTER_PROP)
    }

    /// A window of [`TestWindow::open_maximizing_after`]: its last nudge, after it began to show.
    pub fn moved_until(&self) -> Option<Duration> {
        self.said_since(MOVED_UNTIL_PROP)
    }

    /// What [`say_since`] put in `prop`.
    fn said_since(&self, prop: PCWSTR) -> Option<Duration> {
        // SAFETY: plain query; a window property is readable from any process.
        let value = unsafe { GetPropW(self.hwnd, prop) }.0 as u64;
        (value != 0).then(|| Duration::from_micros(value - 1))
    }

    /// No input (a paused wingspan's mouse hook would hold it): works while the driver is in front.
    pub fn set_foreground(&self) -> bool {
        // SAFETY: plain call; a refusal changes nothing.
        unsafe { SetForegroundWindow(self.hwnd) }.as_bool()
    }

    /// What the maximize button does.
    pub fn maximize(&self) {
        self.syscommand(SC_MAXIMIZE);
    }

    /// What the restore button (or a click on a minimized window's taskbar button) does.
    pub fn restore(&self) {
        self.syscommand(SC_RESTORE);
    }

    /// What the minimize button does.
    pub fn minimize(&self) {
        self.syscommand(SC_MINIMIZE);
    }

    /// From the driver's thread: a program changing its own window.
    pub fn show(&self, command: SHOW_WINDOW_CMD) {
        // SAFETY: a window of this test; a stale handle just fails.
        let _ = unsafe { ShowWindow(self.hwnd, command) };
    }

    /// What a hide-to-tray app does instead of closing.
    pub fn hide(&self) {
        self.show(SW_HIDE);
    }

    /// What the close button does; returns once the window is destroyed.
    pub fn close(&mut self) {
        if let Some(owner) = self.owner.take() {
            // SAFETY: posting to a window of this test.
            let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            if !owner.wait(TIMEOUT) {
                panic!("close {:?}: window still open", self.title);
            }
        }
    }

    /// Like [`TestWindow::close`] with room for a loaded machine: whether it closed (never panics).
    pub fn close_within(&mut self, timeout: Duration) -> bool {
        match self.owner.take() {
            Some(owner) => {
                // SAFETY: posting to a window of this test.
                let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
                owner.wait(timeout)
            }
            None => true,
        }
    }

    pub fn is_maximized(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    pub fn is_minimized(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsIconic(self.hwnd) }.as_bool()
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Fullscreen as wingspan counts it: exactly the monitor, no caption.
    pub fn is_fullscreen(&self) -> bool {
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) } as u32;
        self.rect() == self.monitor() && style & WS_CAPTION.0 != WS_CAPTION.0
    }

    /// On the window's thread when the message comes up: maximize, destroy `after` later; no wait.
    pub fn maximize_then_destroy(&self, after: Duration) {
        let us = usize::try_from(after.as_micros()).unwrap_or(usize::MAX);
        // SAFETY: posting to a window of this test.
        unsafe { PostMessageW(self.hwnd, MAXIMIZE_THEN_DESTROY, WPARAM(us), LPARAM(0)) }
            .unwrap_or_else(|e| panic!("maximize then destroy {:?}: {e}", self.title));
    }

    pub fn exists(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindow(self.hwnd) }.as_bool()
    }

    /// A `--fullscreen-toggle` helper switches to fullscreen and back on it.
    pub fn press_f11(&self) {
        self.expect_focused();
        chord(&[VK_F11]);
    }

    /// The window's rectangle on screen.
    pub fn rect(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: plain query; `rect` outlives the call.
        unsafe { GetWindowRect(self.hwnd, &mut rect) }
            .unwrap_or_else(|e| panic!("rect of {:?}: {e}", self.title));
        rect
    }

    fn syscommand(&self, command: u32) {
        // SAFETY: a window of this test; its thread is always pumping.
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_SYSCOMMAND,
                WPARAM(command as usize),
                LPARAM(0),
            )
        };
    }

    /// The title bar and its buttons, in screen coordinates.
    fn title_bar(&self) -> TITLEBARINFOEX {
        let mut info = TITLEBARINFOEX {
            cbSize: size_of::<TITLEBARINFOEX>() as u32,
            ..Default::default()
        };
        // SAFETY: a window of this test; `info` outlives the synchronous call.
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_GETTITLEBARINFOEX,
                WPARAM(0),
                LPARAM(&mut info as *mut TITLEBARINFOEX as isize),
            )
        };
        info
    }

    /// A `--custom-frame` helper's window: its caption is a band it hit-tests itself.
    pub fn custom_frame(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, CUSTOM_FRAME_PROP) }
            .0
            .is_null()
    }

    /// Ruling AA: a caption above its screen (a full screen's, hidden) shown first, as on a Mac: the pointer rests at the top edge.
    fn caption_shown(&self) {
        let monitor = self.monitor();
        // A full screen's caption goes up once it settled: first wingspan's word on it, `caption conceal` or `skip`.
        if !self.is_maximized() && covers(self.frame(), monitor) {
            let mut said = None;
            if !wait_until(TIMEOUT, || {
                said = self.caption_said();
                said.is_some()
            }) {
                note(format!(
                    "{:?}: full screen, but no `caption conceal` or `skip` line about it",
                    self.title
                ));
            }
            // A system caption's hide is asked before it lands: till it did, or something came after it.
            if let Some((true, 0)) = said {
                wait_until(Duration::from_secs(1), || {
                    self.frame().top < monitor.top - 1
                        || self.caption_said().is_some_and(|(_, after)| after > 0)
                });
            }
        }
        // An own title bar's borders may go a pixel past the edge.
        if self.frame().top >= monitor.top - 1 {
            return;
        }
        move_to(POINT {
            x: (monitor.left + monitor.right) / 2,
            y: monitor.top,
        });
        let at_top = || self.frame().top.abs_diff(monitor.top) <= 1;
        if !wait_until(TIMEOUT + REVEAL_DWELL + SLIDE, at_top) {
            panic!(
                "{:?}: its caption above the screen did not show at the top edge (frame {:?})",
                self.title,
                self.frame()
            );
        }
    }

    /// Its `caption conceal`/`skip` since its last enter: (hid a system caption, caption lines after); `(false, 0)` never entered, `None` undecided.
    fn caption_said(&self) -> Option<(bool, usize)> {
        let id = log_id(self);
        let about = |l: &String| l.split(' ').any(|t| t == id);
        let lines = log_lines();
        let Some(entered) = lines
            .iter()
            .rposition(|l| l.starts_with("enter ") && !l.starts_with("enter failed") && about(l))
        else {
            return Some((false, 0));
        };
        let caption: Vec<&String> = lines[entered..]
            .iter()
            .filter(|l| l.starts_with("caption ") && about(l))
            .collect();
        let at = caption
            .iter()
            .position(|l| l.starts_with("caption conceal ") || l.starts_with("caption skip "))?;
        let system =
            caption[at].starts_with("caption conceal ") && caption[at].contains(" height=");
        Some((system, caption.len() - at - 1))
    }

    /// A point on the caption clear of the icon, the title's start and the buttons.
    pub fn caption_point(&self) -> POINT {
        self.caption_shown();
        if self.custom_frame() {
            let rect = self.rect();
            let point = POINT {
                x: rect.left + (rect.right - rect.left) / 3,
                y: rect.top + CUSTOM_CAPTION / 2,
            };
            self.expect_at(point, Some(HTCAPTION), "caption band");
            return point;
        }
        let bar = self.title_bar();
        let minimize_button = bar.rgrect[2];
        let point = POINT {
            x: (bar.rcTitleBar.left + minimize_button.left) / 2,
            y: (bar.rcTitleBar.top + bar.rcTitleBar.bottom) / 2,
        };
        self.expect_at(point, Some(HTCAPTION), "caption");
        point
    }

    /// A point on the caption `fraction` of the way across the title bar, checked to be caption.
    pub fn caption_point_at(&self, fraction: f64) -> POINT {
        self.caption_shown();
        let (bar, y) = if self.custom_frame() {
            let rect = self.rect();
            (rect, rect.top + CUSTOM_CAPTION / 2)
        } else {
            let bar = self.title_bar().rcTitleBar;
            (bar, (bar.top + bar.bottom) / 2)
        };
        let point = POINT {
            x: bar.left + (f64::from(bar.right - bar.left) * fraction).round() as i32,
            y,
        };
        self.expect_at(point, Some(HTCAPTION), "caption");
        point
    }

    /// Its thread is in a move or size loop: Windows' wait to tell a click from a drag is over.
    pub fn in_move_loop(&self) -> bool {
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: plain queries; `gui` outlives them.
        unsafe {
            let thread = GetWindowThreadProcessId(self.hwnd, None);
            thread != 0
                && GetGUIThreadInfo(thread, &mut gui).is_ok()
                && gui.flags.0 & GUI_INMOVESIZE.0 != 0
        }
    }

    /// Placed (not activated) so that its visible frame is `frame`, its borders measured as it is.
    pub fn place_frame(&self, frame: RECT) {
        let (rect, now) = (self.rect(), self.frame());
        self.place(
            frame.left - (now.left - rect.left),
            frame.top - (now.top - rect.top),
            (frame.right - frame.left) + (now.left - rect.left) + (rect.right - now.right),
            (frame.bottom - frame.top) + (now.top - rect.top) + (rect.bottom - now.bottom),
        );
    }

    /// The middle of the minimize button.
    pub fn minimize_button(&self) -> POINT {
        self.caption_shown();
        let button = self.title_bar().rgrect[2];
        let point = POINT {
            x: (button.left + button.right) / 2,
            y: (button.top + button.bottom) / 2,
        };
        // No hit-test, as for the maximize button.
        self.expect_at(point, None, "minimize button");
        point
    }

    /// The middle of the maximize button.
    pub fn maximize_button(&self) -> POINT {
        self.caption_shown();
        self.maximize_button_now()
    }

    /// [`Self::maximize_button`] where it is now: no wait for a full screen's caption, for a press during the enter.
    pub fn maximize_button_now(&self) -> POINT {
        let button = self.title_bar().rgrect[3];
        let point = POINT {
            x: (button.left + button.right) / 2,
            y: (button.top + button.bottom) / 2,
        };
        // No hit-test: `WM_NCHITTEST` from another thread reports the classic, narrower buttons.
        self.expect_at(point, None, "maximize button");
        point
    }

    /// Panics unless `point` is on this window, uncovered, and (if given) the hit-test part `part`.
    fn expect_at(&self, point: POINT, part: Option<u32>, what: &str) {
        // SAFETY: plain queries.
        let on_top = || unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        // Explorer puts it over the screen for ~350 ms after a slide, as for a user.
        let preview = || class_name(on_top()) == "VirtualDesktopHotkeySwitcher";
        if preview() {
            let waiting = Instant::now();
            let gone = wait_until(TIMEOUT, || !preview());
            note(format!(
                "{what}: Windows' switch preview covered it; {} after {} ms",
                if gone { "gone" } else { "still there" },
                waiting.elapsed().as_millis()
            ));
        }
        // Screen x in the low word, y in the high word.
        let lparam = ((point.y as isize) << 16) | (point.x as isize & 0xFFFF);
        // SAFETY: a window of this test.
        let hit = unsafe { SendMessageW(self.hwnd, WM_NCHITTEST, WPARAM(0), LPARAM(lparam)) }.0;
        let top = on_top();
        if part.is_some_and(|part| hit != part as isize) || top != self.hwnd {
            panic!(
                "{:?}: {what} at ({}, {}) hit-tests as {hit}, want {part:?}; on top there: {}",
                self.title,
                point.x,
                point.y,
                describe(top)
            );
        }
    }

    /// Without activating it or changing its z-order.
    pub fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: a window of this test.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND::default(),
                x,
                y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .unwrap_or_else(|e| panic!("place {:?}: {e}", self.title));
    }

    /// Always on top from now on, not activated.
    pub fn pin(&self) {
        let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        // SAFETY: a window of this test.
        unsafe { SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, keep) }
            .unwrap_or_else(|e| panic!("pin {:?}: {e}", self.title));
    }

    /// Its frame's own scroll bars that show, on screen.
    pub fn scroll_bars(&self) -> Vec<RECT> {
        let client = self.client_on_screen();
        [(OBJID_VSCROLL, SM_CXVSCROLL), (OBJID_HSCROLL, SM_CYHSCROLL)]
            .into_iter()
            .filter_map(|(which, size)| {
                let mut bar = SCROLLBARINFO {
                    cbSize: size_of::<SCROLLBARINFO>() as u32,
                    ..Default::default()
                };
                // SAFETY: a window of this test; `bar` outlives the call.
                unsafe { GetScrollBarInfo(self.hwnd, which, &mut bar) }.ok()?;
                let mut at = bar.rcScrollBar;
                // Windows gives it the primary screen's scaling: only the edge on the client is right.
                // SAFETY: plain queries.
                let size = unsafe { GetSystemMetricsForDpi(size, GetDpiForWindow(self.hwnd)) };
                match which {
                    OBJID_HSCROLL => at.bottom = at.top + size,
                    _ if at.left < client.left => at.left = at.right - size,
                    _ => at.right = at.left + size,
                }
                (bar.rgstate[0] & STATE_SYSTEM_INVISIBLE.0 == 0).then_some(at)
            })
            .collect()
    }

    /// Its frame's scroll bars come or go, as an app's do with what it shows.
    pub fn show_scroll_bars(&self, on: bool) {
        // SAFETY: a window of this test.
        unsafe { ShowScrollBar(self.hwnd, SB_BOTH, on) }
            .unwrap_or_else(|e| panic!("scroll bars of {:?}: {e}", self.title));
    }

    /// The client area, on screen.
    pub fn client_on_screen(&self) -> RECT {
        let mut client = RECT::default();
        // SAFETY: a window of this test; `client` and `corners` outlive the calls.
        unsafe {
            GetClientRect(self.hwnd, &mut client)
                .unwrap_or_else(|e| panic!("client rect of {:?}: {e}", self.title));
            let mut corners = [
                POINT {
                    x: client.left,
                    y: client.top,
                },
                POINT {
                    x: client.right,
                    y: client.bottom,
                },
            ];
            for corner in &mut corners {
                let _ = ClientToScreen(self.hwnd, corner);
            }
            RECT {
                left: corners[0].x,
                top: corners[0].y,
                right: corners[1].x,
                bottom: corners[1].y,
            }
        }
    }

    /// The middle of the client area, on screen.
    pub fn client_middle(&self) -> POINT {
        let mut client = RECT::default();
        // SAFETY: a window of this test; `client` and `point` outlive the calls.
        unsafe {
            GetClientRect(self.hwnd, &mut client)
                .unwrap_or_else(|e| panic!("client rect of {:?}: {e}", self.title));
            let mut point = POINT {
                x: client.right / 2,
                y: client.bottom / 2,
            };
            let _ = ClientToScreen(self.hwnd, &mut point);
            point
        }
    }

    /// The edge of the window's monitor.
    pub fn monitor(&self) -> RECT {
        self.monitor_info().rcMonitor
    }

    /// Its monitor less the taskbar: where a filled window's frame goes.
    pub fn work_area(&self) -> RECT {
        self.monitor_info().rcWork
    }

    fn monitor_info(&self) -> MONITORINFO {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: plain queries; `info` outlives the call.
        let found = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST),
                &mut info,
            )
        };
        if !found.as_bool() {
            panic!("monitor of {:?}: not found", self.title);
        }
        info
    }

    /// Its visible frame as DWM draws it, without the invisible resize borders.
    pub fn frame(&self) -> RECT {
        let mut rect = RECT::default();
        // SAFETY: plain query into a RECT that outlives it.
        unsafe {
            DwmGetWindowAttribute(
                self.hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut rect as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
        }
        .unwrap_or_else(|e| panic!("frame of {:?}: {e}", self.title));
        rect
    }

    /// `rcNormalPosition` as Windows holds it: in its own screen's workspace coordinates.
    pub fn normal_placement(&self) -> RECT {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        // SAFETY: plain query into a WINDOWPLACEMENT that outlives it.
        unsafe { GetWindowPlacement(self.hwnd, &mut placement) }
            .unwrap_or_else(|e| panic!("placement of {:?}: {e}", self.title));
        placement.rcNormalPosition
    }

    /// Where it goes when restored (`rcNormalPosition`), in screen coordinates.
    pub fn normal_rect(&self) -> RECT {
        let r = self.normal_placement();
        // SAFETY: plain query.
        let screen = screen_info(unsafe { MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST) })
            .unwrap_or_else(primary_screen);
        // Workspace coordinates: screen ones less the bars on the left or top of the rect's own screen.
        let (x, y) = (
            screen.work.left - screen.rect.left,
            screen.work.top - screen.rect.top,
        );
        RECT {
            left: r.left + x,
            top: r.top + y,
            right: r.right + x,
            bottom: r.bottom + y,
        }
    }

    /// On the window's own thread: 800x600, then its rect again [`RESIZED_PAUSE`] later.
    pub fn shrink_and_cover(&self) -> Transient {
        // SAFETY: a window of this test; its thread is always pumping.
        let packed =
            unsafe { SendMessageW(self.hwnd, SHRINK_AND_COVER, WPARAM(0), LPARAM(0)) }.0 as u64;
        Transient {
            restored: Duration::from_micros(packed & 0xFFFF_FFFF),
            took: Duration::from_micros(packed >> 32),
        }
    }

    /// Its own program brings it to the front (`SetForegroundWindow`, tried every 50 ms till it works).
    pub fn take_foreground_itself(&self) {
        // SAFETY: posting to a window of this test; no pointers.
        let _ = unsafe { PostMessageW(self.hwnd, TAKE_FOREGROUND, WPARAM(0), LPARAM(0)) };
    }

    /// A `--resize-after-ms` helper says it shrank its window to 800x600.
    pub fn resized(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, RESIZED_PROP) }.0.is_null()
    }

    /// How many times a `--undo-cover` helper put its window back at its maximized rect.
    pub fn undone(&self) -> usize {
        // SAFETY: plain query; a window property is readable from any process.
        unsafe { GetPropW(self.hwnd, UNDONE_PROP) }.0 as usize
    }

    /// `GetTickCount` when it last did.
    pub fn undone_at(&self) -> u32 {
        // SAFETY: plain query; a window property is readable from any process.
        unsafe { GetPropW(self.hwnd, UNDONE_AT_PROP) }.0 as usize as u32
    }

    /// A `--busy-in` helper says it was busy there.
    pub fn was_busy(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, BUSY_PROP) }.0.is_null()
    }

    /// A `--maximize-again-after-ms` helper says it maximized its window again.
    pub fn maximized_again(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, MAXIMIZED_AGAIN_PROP) }
            .0
            .is_null()
    }

    /// Its thread pumps again: busy no longer, or its steps after showing are over.
    pub fn awake(&self) -> bool {
        // SAFETY: plain query.
        !unsafe { GetPropW(self.hwnd, AWAKE_PROP) }.0.is_null()
    }

    /// How many `WM_NCHITTEST`s from other threads a `--hit-test-ms` helper got (the driver's too).
    pub fn sent_hit_tests(&self) -> usize {
        // SAFETY: plain query; a window property is readable from any process.
        unsafe { GetPropW(self.hwnd, SENT_HIT_TESTS_PROP) }.0 as usize
    }

    /// Its thread sleeps for `for_`, as a hung app; returns once it does.
    pub fn freeze(&self, for_: Duration) {
        let ms = usize::try_from(for_.as_millis()).unwrap_or(usize::MAX);
        // SAFETY: posting to a window of this test.
        unsafe { PostMessageW(self.hwnd, FREEZE, WPARAM(ms), LPARAM(0)) }
            .unwrap_or_else(|e| panic!("freeze {:?}: {e}", self.title));
        if !wait_until(TIMEOUT, || self.frozen()) {
            panic!(
                "freeze {:?}: its thread did not take the message",
                self.title
            );
        }
    }

    /// Its thread still sleeps in [`TestWindow::freeze`].
    pub fn frozen(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, FROZEN_PROP) }.0.is_null()
    }

    /// A `--remaximize-ms` helper says it maximized its window again.
    pub fn remaximized(&self) -> bool {
        // SAFETY: plain query; a window property is readable from any process.
        !unsafe { GetPropW(self.hwnd, REMAXIMIZED_PROP) }.0.is_null()
    }

    /// Panics unless this window has the keyboard focus, so keys sent next reach it.
    fn expect_focused(&self) {
        if foreground() != self.hwnd {
            panic!(
                "{:?} is not the foreground window (foreground: {})",
                self.title,
                foreground_text()
            );
        }
    }

    /// A click on an uncovered part of its client area: the driver cannot set the foreground.
    pub fn activate(&self) {
        let mut client = RECT::default();
        // SAFETY: a window of this test; `client` outlives the call.
        unsafe { GetClientRect(self.hwnd, &mut client) }
            .unwrap_or_else(|e| panic!("click {:?}: client rect: {e}", self.title));
        let (width, height, inset) = (client.right, client.bottom, 12);
        let spots = [
            (width / 2, height / 2),
            (inset, inset),
            (width - inset, inset),
            (inset, height - inset),
            (width - inset, height - inset),
        ];
        let on_screen = |(x, y): (i32, i32)| {
            let mut point = POINT { x, y };
            // SAFETY: a window of this test; `point` outlives the call.
            let _ = unsafe { ClientToScreen(self.hwnd, &mut point) };
            point
        };
        let uncovered = |point: &POINT| window_at(*point) == self.hwnd;
        for _ in 0..3 {
            // The Start menu or its search can hold the foreground (VM) and eat the click: Esc it.
            if start_menu_open() {
                let held = foreground_text();
                chord(&[VK_ESCAPE]);
                let closed = wait_until(TIMEOUT, || !start_menu_open());
                note(format!(
                    "click {:?}: the Start menu or search held the foreground ({held}); Esc {}",
                    self.title,
                    if closed {
                        "closed it"
                    } else {
                        "did not close it"
                    }
                ));
            }
            // SAFETY: z-order change of a window of this test, no activation.
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
            let mut point = None;
            wait_until(TIMEOUT, || {
                point = spots.into_iter().map(on_screen).find(uncovered);
                // On a desktop in use another program's window covers it: raised as by its taskbar button. Under one of wingspan's or a test's it is the scenario's to explain.
                let cover = window_at(on_screen(spots[0]));
                if point.is_none() && foreign(cover) {
                    note(format!(
                        "click {:?}: raised from under a window of class {}",
                        self.title,
                        class_name(cover)
                    ));
                    send_empty_input();
                    // SAFETY: plain call; a refusal leaves the foreground as it was.
                    let _ = unsafe { SetForegroundWindow(self.hwnd) };
                }
                point.is_some()
            });
            let Some(point) = point else {
                continue;
            };
            // SAFETY: plain input call.
            unsafe { SetCursorPos(point.x, point.y) }
                .unwrap_or_else(|e| panic!("click {:?}: move cursor: {e}", self.title));
            send(
                &[mouse(MOUSEEVENTF_LEFTDOWN), mouse(MOUSEEVENTF_LEFTUP)],
                "click",
            );
            if wait_until(TIMEOUT, || foreground() == self.hwnd) {
                return;
            }
        }
        let covering = window_at(on_screen(spots[0]));
        panic!(
            "click {:?} ({:#x}): not the foreground window after 3 clicks (foreground: {}, over its middle: {:#x} {:?})",
            self.title,
            self.hwnd.0 as usize,
            foreground_text(),
            covering.0 as usize,
            class_name(covering)
        );
    }

    /// Its client painted solid `rgb` (0xRRGGBB), for pixel probes.
    pub fn paint(&self, rgb: u32) {
        // SAFETY: a property of a window of this process (a number, no handle); then a repaint.
        unsafe {
            SetPropW(
                self.hwnd,
                COLOUR_PROP,
                HANDLE((rgb | PAINTED) as usize as *mut _),
            )
            .unwrap_or_else(|e| panic!("paint {:?}: {e}", self.title));
            let _ = InvalidateRect(self.hwnd, None, true);
        }
    }

    /// Its title bar and border white, as its client is: a PC may be set to colour them, black too.
    pub fn whiten_frame(&self) {
        let white = COLORREF(0x00FF_FFFF);
        for what in [DWMWA_CAPTION_COLOR, DWMWA_BORDER_COLOR] {
            // SAFETY: an attribute of a window of this test; `white` outlives the call.
            unsafe {
                DwmSetWindowAttribute(
                    self.hwnd,
                    what,
                    (&raw const white).cast(),
                    size_of::<COLORREF>() as u32,
                )
            }
            .unwrap_or_else(|e| panic!("whiten the frame of {:?}: {e}", self.title));
        }
    }

    /// Hidden on a space not shown, it takes no click: set in front as the shell does for its taskbar button.
    pub fn activate_hidden(&self) {
        let asked = wait_until(TIMEOUT, || {
            if foreground() != self.hwnd {
                send_empty_input();
                // SAFETY: plain call; a refusal leaves the foreground as it was.
                let _ = unsafe { SetForegroundWindow(self.hwnd) };
            }
            foreground() == self.hwnd
        });
        if !asked {
            panic!(
                "bring {:?} ({:#x}) in front while hidden: not the foreground window (foreground: {})",
                self.title,
                self.hwnd.0 as usize,
                foreground_text()
            );
        }
    }

    // How a user maximizes and restores, with real input.

    pub fn win_up(&self) {
        self.expect_focused();
        chord(&[VK_LWIN, VK_UP]);
    }

    /// Win+Up with Win kept down for `hold` after Up is let go.
    pub fn win_up_holding_win(&self, hold: Duration) {
        self.expect_focused();
        send(
            &[key(VK_LWIN, false), key(VK_UP, false), key(VK_UP, true)],
            "keys",
        );
        thread::sleep(hold);
        send(&[key(VK_LWIN, true)], "keys");
    }

    pub fn double_click_title(&self) {
        double_click_at(self.caption_point());
    }

    pub fn click_maximize_button(&self) {
        click_at(self.maximize_button());
    }

    /// To the monitor's top edge, clear of Snap's corner and of the middle's snap layouts.
    pub fn drag_to_top(&self) {
        let (monitor, work) = (self.monitor(), self.work_area());
        let top = POINT {
            // As far from the work area's corner as with no left bar; nearer, Snap gives a quarter.
            x: work.left + (monitor.right - monitor.left) / 5,
            y: monitor.top,
        };
        drag(self.caption_point(), top);
    }

    /// A `--borderless-after-ms` helper's: when it dropped its caption, after it began to show.
    pub fn borderless_after(&self) -> Option<Duration> {
        self.said_since(BORDERLESS_AFTER_PROP)
    }

    /// Its style has a caption (a `--borderless-after-ms` helper drops it).
    pub fn has_caption(&self) -> bool {
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) } as u32;
        style & WS_CAPTION.0 == WS_CAPTION.0
    }

    /// Its rectangles and whether maximized, as its window procedure saw them; driver threads only.
    pub fn moves(&self) -> Vec<(RECT, bool)> {
        let key = self.hwnd.0 as isize;
        MOVES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(hwnd, ..)| *hwnd == key)
            .map(|&(_, rect, maximized)| (rect, maximized))
            .collect()
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        // Like `close`, but never panics: this may run while unwinding.
        if let Some(owner) = self.owner.take() {
            // SAFETY: posting to a window of this test.
            let _ = unsafe { PostMessageW(self.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            owner.wait(TIMEOUT);
        }
    }
}

/// Every top-level window of `class` (wingspan's overview windows), shown or not, with its rect.
pub fn overview_windows(class: PCWSTR) -> Vec<(HWND, RECT)> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries; `rect` outlives each call.
    while let Ok(next) = unsafe { FindWindowExW(HWND::default(), after, class, PCWSTR::null()) } {
        let mut rect = RECT::default();
        let _ = unsafe { GetWindowRect(next, &mut rect) };
        found.push((next, rect));
        after = next;
    }
    found
}

/// The screen that is not primary, moved above the primary one; back where it was on drop.
pub struct ScreenAbove {
    device: String,
    was: POINT,
    width: i32,
    height: i32,
}

impl ScreenAbove {
    /// As `m8spike arrange`; returns once `EnumDisplayMonitors` shows the screen above.
    pub fn arrange() -> Result<ScreenAbove, String> {
        let primary = primary_screen();
        let others: Vec<Screen> = screens()
            .into_iter()
            .filter(|s| s.rect != primary.rect)
            .collect();
        let [other] = &others[..] else {
            return Err(format!(
                "set-up: want one screen besides the primary one, found {others:?}"
            ));
        };
        let r = other.rect;
        ensure!(
            r.right <= primary.rect.left,
            "set-up: the other screen {} is at {r:?}, want it left of the primary one",
            other.device
        );
        let height = r.bottom - r.top;
        let above = ScreenAbove {
            device: other.device.clone(),
            was: POINT {
                x: r.left,
                y: r.top,
            },
            width: r.right - r.left,
            height,
        };
        move_screen(&above.device, 0, -height)?;
        wait_for(TIMEOUT, || above.shown_at(POINT { x: 0, y: -height }))?;
        Ok(above)
    }

    /// The screen is listed at `at`, with its size.
    fn shown_at(&self, at: POINT) -> Result<(), String> {
        let want = RECT {
            left: at.x,
            top: at.y,
            right: at.x + self.width,
            bottom: at.y + self.height,
        };
        let now = screens();
        ensure!(
            now.iter()
                .any(|s| s.device == self.device && s.rect == want),
            "{} is not at {want:?}: {now:?}",
            self.device
        );
        Ok(())
    }
}

impl Drop for ScreenAbove {
    fn drop(&mut self) {
        // Never panics: this may run while unwinding.
        let back = move_screen(&self.device, self.was.x, self.was.y)
            .and_then(|()| wait_for(TIMEOUT, || self.shown_at(self.was)));
        if let Err(e) = back {
            note(format!("put the screen back: {e}"));
        }
    }
}

/// The device's current mode, or one it offers.
fn display_mode(device: &str, which: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let name = HSTRING::from(device);
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: plain query; `name` and `mode` outlive it.
    unsafe { EnumDisplaySettingsW(&name, which, &mut mode) }
        .as_bool()
        .then_some(mode)
}

fn move_screen(device: &str, x: i32, y: i32) -> Result<(), String> {
    let mut mode = display_mode(device, ENUM_CURRENT_SETTINGS)
        .ok_or_else(|| format!("{device}: no current settings"))?;
    mode.dmFields = DM_POSITION;
    mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
    save_mode(device, &mode).map_err(|e| format!("{device} to ({x}, {y}): {e}"))
}

/// `ChangeDisplaySettingsExW` with `CDS_UPDATEREGISTRY | CDS_NORESET`, then one apply.
fn save_mode(device: &str, mode: &DEVMODEW) -> Result<(), String> {
    let name = HSTRING::from(device);
    // SAFETY: plain calls; `name` and `mode` outlive them.
    let (staged, applied) = unsafe {
        let how = CDS_UPDATEREGISTRY | CDS_NORESET;
        let staged = ChangeDisplaySettingsExW(&name, Some(mode), HWND::default(), how, None);
        ensure!(
            staged == DISP_CHANGE_SUCCESSFUL,
            "ChangeDisplaySettingsExW gave {}",
            staged.0
        );
        let applied =
            ChangeDisplaySettingsExW(PCWSTR::null(), None, HWND::default(), CDS_TYPE(0), None);
        (staged, applied)
    };
    ensure!(applied == staged, "applying gave {}", applied.0);
    Ok(())
}

/// Every screen as it is now; back so on drop, also one Windows took off when another changed.
struct ScreensBack {
    screens: Vec<Screen>,
    modes: Vec<(String, DEVMODEW)>,
}

impl ScreensBack {
    fn now() -> Result<ScreensBack, String> {
        let screens = screens();
        let modes = screens
            .iter()
            .map(|s| {
                let mut mode = display_mode(&s.device, ENUM_CURRENT_SETTINGS)
                    .ok_or_else(|| format!("set-up: {}: no current settings", s.device))?;
                mode.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
                Ok((s.device.clone(), mode))
            })
            .collect::<Result<_, String>>()?;
        Ok(ScreensBack { screens, modes })
    }

    fn mode(&self, device: &str) -> Result<DEVMODEW, String> {
        let found = self.modes.iter().find(|(d, _)| d == device);
        found
            .map(|(_, mode)| *mode)
            .ok_or_else(|| format!("set-up: no screen {device}"))
    }
}

impl Drop for ScreensBack {
    fn drop(&mut self) {
        // Never panics: this may run while unwinding.
        let mut back = Ok(());
        for (device, mode) in &self.modes {
            back = back.and(save_mode(device, mode).map_err(|e| format!("{device}: {e}")));
        }
        let back = back.and_then(|()| {
            wait_for(TIMEOUT, || {
                let now = screens();
                ensure!(now == self.screens, "{now:?}, want {:?}", self.screens);
                Ok(())
            })
        });
        if let Err(e) = back {
            note(format!("put the screens back: {e}"));
        }
    }
}

/// A screen taken off the desktop, as if unplugged; back on drop. After a killed driver: Win+P, Extend.
pub struct Unplugged {
    _back: ScreensBack,
}

impl Unplugged {
    /// Returns once Windows no longer lists the screen.
    pub fn take(device: &str) -> Result<Unplugged, String> {
        let back = ScreensBack::now()?;
        // Windows 11 ignores the documented `DM_POSITION` alone: it takes no size only from the size's own fields.
        let mut off = back.mode(device)?;
        off.dmFields = DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT;
        (off.dmPelsWidth, off.dmPelsHeight) = (0, 0);
        save_mode(device, &off).map_err(|e| format!("set-up: detach {device}: {e}"))?;
        wait_for(TIMEOUT, || {
            let now = screens();
            ensure!(
                now.iter().all(|s| s.device != device),
                "set-up: {device} is still there: {now:?}"
            );
            Ok(())
        })?;
        Ok(Unplugged { _back: back })
    }
}

/// Only the main screen, till dropped: at a change of its resolution Windows may take the second one off, which is a change of its own. Before wingspan starts.
pub fn one_screen() -> Result<Option<Unplugged>, String> {
    let left = left_screen();
    left.map(|left| Unplugged::take(&left.device)).transpose()
}

/// A screen at another resolution, back as it was on drop. Saved: a VM's guest agent undoes one that is not.
pub struct Resized {
    pub rect: RECT,
    _back: ScreensBack,
}

impl Resized {
    /// The largest mode narrower and lower than now, else the smallest one wider and higher; returns once Windows lists the screen so.
    pub fn set(device: &str) -> Result<Resized, String> {
        let back = ScreensBack::now()?;
        let was = back.mode(device)?;
        let area = |m: &DEVMODEW| m.dmPelsWidth * m.dmPelsHeight;
        let (smaller, larger): (Vec<_>, Vec<_>) = (0..)
            .map_while(|n| display_mode(device, ENUM_DISPLAY_SETTINGS_MODE(n)))
            .filter(|m| {
                let wider = m.dmPelsWidth.cmp(&was.dmPelsWidth);
                m.dmBitsPerPel == was.dmBitsPerPel
                    && wider.is_ne()
                    && wider == m.dmPelsHeight.cmp(&was.dmPelsHeight)
            })
            .partition(|m| m.dmPelsWidth < was.dmPelsWidth);
        let other = smaller.into_iter().max_by_key(area);
        let other = other.or_else(|| larger.into_iter().min_by_key(area));
        let mut other = other.ok_or("set-up: the screen has no other mode")?;
        other.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        let want = (other.dmPelsWidth as i32, other.dmPelsHeight as i32);
        save_mode(device, &other).map_err(|e| format!("set-up: {device} to {want:?}: {e}"))?;
        let rect = wait_for(TIMEOUT, || {
            let now = screens().into_iter().find(|s| s.device == device);
            now.map(|s| s.rect)
                .filter(|r| (r.right - r.left, r.bottom - r.top) == want)
                .ok_or_else(|| format!("{device} is not {want:?}: {:?}", screens()))
        })?;
        Ok(Resized { rect, _back: back })
    }
}

/// For a helper window whose program has another name; made once per run under the scratch folder.
pub fn renamed_driver(file_name: &str) -> std::path::PathBuf {
    let folder = crate::driver::scratch().join("helpers");
    let copy = folder.join(file_name);
    if !copy.is_file() {
        let own = std::env::current_exe().unwrap_or_else(|e| panic!("own exe: {e}"));
        std::fs::create_dir_all(&folder)
            .unwrap_or_else(|e| panic!("create {}: {e}", folder.display()));
        std::fs::copy(&own, &copy)
            .unwrap_or_else(|e| panic!("copy the driver to {}: {e}", copy.display()));
    }
    copy
}

/// What a `--window` helper does besides showing its window.
#[derive(Debug, Default)]
pub struct HelperFlags {
    /// `--show-maximized`: shows the window maximized from the start.
    pub show_maximized: bool,
    /// `--maximize-after-ms <n>`: takes the foreground as it shows, maximizes itself `n` ms later.
    pub maximize_after: Option<Duration>,
    /// `--fullscreen-toggle`: F11 toggles the window's fullscreen (see [`toggle_fullscreen`], [`behind`]).
    pub fullscreen_toggle: bool,
    /// `--fullscreen-sized`: the same, and never maximized for it, as a browser does.
    pub fullscreen_sized: bool,
    /// `--self-activate`: an elevated helper the driver cannot send input to; self-focus, close.
    pub self_activate: bool,
    /// `--remaximize-ms <n>`: maximizes again, once, if restored within `n` ms of a maximize.
    pub remaximize: Option<Duration>,
    /// `--slow-double-click-ms <n>`: busy for `n` ms before a title-bar double-click maximizes it.
    pub slow_double_click: Option<Duration>,
    /// `--custom-frame`: its client covers the whole window and it hit-tests its own caption band.
    pub custom_frame: bool,
    /// `--size-step <px>`: while normal it sizes itself in whole steps, as a terminal by its cells.
    pub size_step: Option<i32>,
    /// `--borderless-after-ms <n>`: opens maximized with a caption, drops the caption `n` ms later.
    pub borderless_after: Option<Duration>,
    /// `--hit-test-ms <n>`: a `WM_NCHITTEST` from another thread is answered `n` ms late.
    pub hit_test: Option<Duration>,
    /// `--captionless`, with `--custom-frame`: no `WS_CAPTION` either; it maximizes itself.
    pub captionless: bool,
    /// `--owned-by <hwnd>`: the window is owned by that window (another process's).
    pub owned_by: Option<isize>,
    /// `--self-close-after-ms <n>`: with `--self-activate`, close after `n` ms, not [`SELF_CLOSE_AFTER`].
    pub self_close_after: Option<Duration>,
    /// `--resize-after-ms <n>`: shrinks itself to 800x600 `n` ms after its first restore from maximized.
    pub resize_after: Option<Duration>,
    /// `--maximize-again-after-ms <n>`: maximizes again, once, `n` ms after its first restore from maximized.
    pub maximize_again_after: Option<Duration>,
    /// `--empty`: a visible 0x0 window, as old Delphi apps own their main window with.
    pub empty: bool,
    /// `--popup`: with `WS_POPUP`, as most dialogs have.
    pub popup: bool,
    /// `--no-activate`: shown without taking the foreground, which it never asks for.
    pub no_activate: bool,
    /// `--activate-after-ms <n>`: shown behind, it takes the foreground `n` ms later.
    pub activate_after: Option<Duration>,
    /// `--busy-in <point>`: busy for [`BUSY_FOR`], once, there.
    pub busy_in: Option<BusyIn>,
    /// `--undo-cover <n>`: covering its monitor for 200 ms, back at its maximized rect (not maximized), `n` times.
    pub undo_cover: i32,
    /// `--max-size <px>`: never wider or higher than that.
    pub max_size: Option<i32>,
    /// `--max-work-area`: maximized, it leaves the taskbar its room, as apps that draw their own title bar see to themselves.
    pub max_work_area: bool,
    /// `--menu`: a classic menu bar, "File" holding "Close"; a right-click opens a context menu.
    pub menu: bool,
    /// `--own-caption`: draws its own title bar in the client area, as Chromium does.
    pub own_caption: bool,
    /// `--scroll-bars left|right`: a vertical scroll bar on that side and a horizontal one, in its frame.
    pub scroll_bars: Option<Side>,
    /// `--keep-on-screen`: moves itself back down whenever its top goes above its screen.
    pub keep_on_screen: bool,
    /// `--colour <RRGGBB>`: its client painted solid.
    pub colour: Option<u32>,
    /// `--hang-after-ms <n>`: takes the foreground as it shows; its thread sleeps [`HANG_FOR`] `n` ms later.
    pub hang_after: Option<Duration>,
    /// `--frame <x>,<y>,<w>,<h>`: the visible frame (DWM's extended frame bounds) is that rectangle.
    pub frame: Option<RECT>,
    /// `--borderless`: `WS_POPUP`, no caption and no frame; with `--frame`, its window rect; with `--captionless`, a maximize box.
    pub borderless: bool,
    /// `--kind dialog|tool|popup`: not a main window (see [`Kind`]).
    pub kind: Option<Kind>,
    /// `--owned-after-ms <n>`: `n` ms after it shows, a plain window `<title> owned`, owned by it.
    pub owned_after: Option<Duration>,
    /// `--second-window-after-ms <n>`: `n` ms after it shows, `<title> 2` (unowned, 40 px down and right) takes the foreground.
    pub second_after: Option<Duration>,
    /// `--second-maximized`: that second window opens maximized.
    pub second_maximized: bool,
    /// `--second-fixed`: that second window has a caption but no resize frame and no maximize button.
    pub second_fixed: bool,
    /// `--dpi unaware|system`: a window Windows scales, as an app's that does not know about scaling.
    pub dpi: Option<Dpi>,
}

/// `--dpi`: how much its app knows about scaling, less than the driver's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dpi {
    Unaware,
    System,
}

/// `--scroll-bars`: where the vertical one is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// `--kind`: windows that are not an app's main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `WS_OVERLAPPEDWINDOW`, `WS_EX_DLGMODALFRAME`: a dialog by its frame, resizable, so M7 and M8 treat it as any window.
    Dialog,
    /// `WS_OVERLAPPEDWINDOW`, `WS_EX_TOOLWINDOW`.
    Tool,
    /// `WS_POPUP` only, 300x200.
    Popup,
}

impl Kind {
    pub fn parse(word: &str) -> Result<Kind, String> {
        match word {
            "dialog" => Ok(Kind::Dialog),
            "tool" => Ok(Kind::Tool),
            "popup" => Ok(Kind::Popup),
            _ => Err(format!("--kind needs dialog, tool or popup, not {word:?}")),
        }
    }
}

/// `--frame`'s `<x>,<y>,<w>,<h>`, as a rectangle.
pub fn parse_frame(text: &str) -> Result<RECT, String> {
    let numbers: Vec<i32> = text
        .split(',')
        .map(|n| n.trim().parse())
        .collect::<Result<_, _>>()
        .map_err(|_| format!("--frame needs <x>,<y>,<w>,<h>, not {text:?}"))?;
    match numbers[..] {
        [x, y, w, h] if w > 0 && h > 0 => Ok(RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }),
        _ => Err(format!(
            "--frame needs <x>,<y>,<w>,<h> with a positive size, not {text:?}"
        )),
    }
}

/// A rectangle as `--frame` takes it.
pub fn frame_arg(r: RECT) -> String {
    format!(
        "{},{},{},{}",
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top
    )
}

/// `--custom-frame`, in this helper process.
static CUSTOM_FRAME: AtomicBool = AtomicBool::new(false);
/// `--popup`, in this helper process.
static POPUP: AtomicBool = AtomicBool::new(false);
/// `--empty`, in this helper process.
static EMPTY: AtomicBool = AtomicBool::new(false);
/// Where a `--custom-frame` helper says its window draws its own frame (non-zero: it does).
const CUSTOM_FRAME_PROP: PCWSTR = w!("e2e-custom-frame");
/// A `--custom-frame` window's caption band: its top this many pixels, below the resize edge.
pub const CUSTOM_CAPTION: i32 = 32;
/// A `--custom-frame` window's resize edges, inside its client area as Terminal's are.
const CUSTOM_EDGE: i32 = 8;
/// `--size-step`, in this helper process (0: not given).
static SIZE_STEP: AtomicI32 = AtomicI32::new(0);
/// `--captionless`, in this helper process.
static CAPTIONLESS: AtomicBool = AtomicBool::new(false);

/// `--hit-test-ms`, in this helper process (0: not given).
static HIT_TEST_MS: AtomicU64 = AtomicU64::new(0);
/// `WM_NCHITTEST`s from other threads so far, in this helper process.
static SENT_HIT_TESTS: AtomicUsize = AtomicUsize::new(0);
/// Where a `--hit-test-ms` helper says how many it got ([`TestWindow::sent_hit_tests`]).
const SENT_HIT_TESTS_PROP: PCWSTR = w!("e2e-sent-hit-tests");

/// `--resize-after-ms`, in this helper process (0: not given).
static RESIZE_AFTER_MS: AtomicU64 = AtomicU64::new(0);
/// `--maximize-again-after-ms`, in this helper process (0: not given).
static MAXIMIZE_AGAIN_MS: AtomicU64 = AtomicU64::new(0);
/// The first restore from maximized started the helper's timers already.
static RESTORED_ONCE: AtomicBool = AtomicBool::new(false);
/// Where a `--resize-after-ms` helper says it shrank its window (non-zero: it did).
const RESIZED_PROP: PCWSTR = w!("e2e-resized");
/// Where a `--maximize-again-after-ms` helper says it maximized again (non-zero: it did).
const MAXIMIZED_AGAIN_PROP: PCWSTR = w!("e2e-maximized-again");

/// Where a `--busy-in` helper is busy, other threads' calls let in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyIn {
    /// In its first restore: no longer maximized, its rect not changed yet.
    Restore = 1,
    /// In the maximize that ends its full screen: maximized already, still at its monitor's rect.
    Leave,
    /// In its first restore from minimized: minimized no longer, still at its icon's place, on no screen.
    Unminimize,
}

/// Longer than wingspan's two looks at a full screen take.
const BUSY_FOR: Duration = Duration::from_millis(400);
/// `--busy-in`, in this helper process (0: not given, or done).
static BUSY_IN: AtomicI32 = AtomicI32::new(0);
/// Where a `--busy-in` helper says it was busy at that very point (non-zero: it was).
const BUSY_PROP: PCWSTR = w!("e2e-busy-in");
/// `--undo-cover`, in this helper process: how many times it still does.
static UNDO_COVER: AtomicI32 = AtomicI32::new(0);
/// Where a `--undo-cover` helper says how many times it did.
const UNDONE_PROP: PCWSTR = w!("e2e-undone");
/// Where it says when it last did ([`TestWindow::undone_at`]).
const UNDONE_AT_PROP: PCWSTR = w!("e2e-undone-at");
/// Once wingspan's own correcting move has landed.
const UNDO_AFTER_MS: u32 = 200;
/// `--max-size`, in this helper process (0: not given).
static MAX_SIZE: AtomicI32 = AtomicI32::new(0);

/// `--max-work-area`, in this helper process.
static MAX_WORK_AREA: AtomicBool = AtomicBool::new(false);

/// `--own-caption`, in this helper process.
static OWN_CAPTION: AtomicBool = AtomicBool::new(false);
/// `--menu`, in this helper process: a right-click also opens a context menu.
static MENU: AtomicBool = AtomicBool::new(false);
/// The top client rows an `--own-caption` window drags by, as a title bar.
const OWN_CAPTION_HEIGHT: i32 = 32;
/// `--keep-on-screen`, in this helper process.
static KEEP_ON_SCREEN: AtomicBool = AtomicBool::new(false);
/// The `--menu` helper's "Close" command.
const MENU_CLOSE: usize = 100;

/// `--slow-double-click-ms`, in this helper process (0: not given).
static SLOW_DOUBLE_CLICK_MS: AtomicU64 = AtomicU64::new(0);

/// `--remaximize-ms`, in this helper process (0: not given).
static REMAXIMIZE_MS: AtomicU64 = AtomicU64::new(0);
/// The helper fought a restore already (it does so once).
static REMAXIMIZED: AtomicBool = AtomicBool::new(false);
/// Where a `--remaximize-ms` helper says it maximized again (non-zero: it did).
const REMAXIMIZED_PROP: PCWSTR = w!("e2e-remaximized");
/// Set while a test window's thread sleeps in [`TestWindow::freeze`].
const FROZEN_PROP: PCWSTR = w!("e2e-frozen");
/// Where a window of [`TestWindow::open_busy_after_maximize`] says it is busy no longer.
const AWAKE_PROP: PCWSTR = w!("e2e-awake");
/// How many left-button presses a test window's client area had.
const CLICKS_PROP: PCWSTR = w!("e2e-clicks");
/// How many key presses and characters a test window had.
const KEYS_PROP: PCWSTR = w!("e2e-keys");
/// Long enough for wingspan to pass over a hidden window's creation.
const HIDDEN_FOR: Duration = Duration::from_millis(300);

/// Constants that share a window: one used twice does not compile.
macro_rules! distinct {
    ($($(#[$doc:meta])* const $name:ident: $type:ty = $id:expr;)+) => {
        $($(#[$doc])* const $name: $type = $id;)+
        const _: () = assert!(wingspan::ids::distinct(&[$($name as usize),+]));
    };
}

distinct! {
    /// The helper's timers: foreground then maximize; with `--self-activate`, foreground then close.
    const FOREGROUND_TIMER: usize = 1;
    const MAXIMIZE_TIMER: usize = 2;
    const SELF_ACTIVATE_TIMER: usize = 3;
    const SELF_CLOSE_TIMER: usize = 4;
    /// With `--borderless-after-ms`: drop the caption.
    const BORDERLESS_TIMER: usize = 5;
    const RESIZE_TIMER: usize = 6;
    const MAXIMIZE_AGAIN_TIMER: usize = 7;
    const UNDO_TIMER: usize = 8;
    const OWNED_TIMER: usize = 9;
    const SECOND_TIMER: usize = 10;
    const HANG_TIMER: usize = 11;
}

distinct! {
    /// Posted: the window's thread maximizes it and destroys it `wParam` µs later.
    const MAXIMIZE_THEN_DESTROY: u32 = WM_APP + 2;
    /// Posted by a `--remaximize-ms` helper to itself: maximize again.
    const REMAXIMIZE: u32 = WM_APP + 3;
    /// Result: both steps' µs in the high 32 bits, the small µs in the low 32 bits.
    const SHRINK_AND_COVER: u32 = WM_APP + 4;
    /// Posted to a test window: it takes the foreground itself, as a program activating itself would.
    const TAKE_FOREGROUND: u32 = WM_APP + 5;
    /// Posted by a `--keep-on-screen` helper to itself: its top back at its screen's top.
    const PUT_ON_SCREEN: u32 = WM_APP + 6;
    /// Posted: the window's thread sleeps `wParam` ms ([`TestWindow::freeze`]).
    const FREEZE: u32 = WM_APP + 7;
}

/// `--maximize-after-ms`, in this helper process (0: not given).
static MAXIMIZE_AFTER_MS: AtomicU64 = AtomicU64::new(0);
/// With `--maximize-after-ms`: when the helper began to show its window (see [`SHOWING`]).
static SHOWN: OnceLock<Instant> = OnceLock::new();
/// Where a helper says when it maximized: µs since it began showing, plus 1 (0: not yet).
const MAXIMIZED_AFTER_PROP: PCWSTR = w!("e2e-maximized-after-us");
/// Where a nudged window says when it last moved, as [`MAXIMIZED_AFTER_PROP`] does.
const MOVED_UNTIL_PROP: PCWSTR = w!("e2e-moved-until-us");
/// How often [`nudge_till`] moves a window: as an app settling its layout.
const NUDGE_EVERY: Duration = Duration::from_millis(100);
/// `--fullscreen-toggle`, in this helper process.
static FULLSCREEN_TOGGLE: AtomicBool = AtomicBool::new(false);

/// `--fullscreen-sized`, in this helper process.
static FULLSCREEN_SIZED: AtomicBool = AtomicBool::new(false);
/// Where a `--borderless-after-ms` helper says when it dropped its caption ([`say_since`]).
const BORDERLESS_AFTER_PROP: PCWSTR = w!("e2e-borderless-after-us");
/// `--no-activate`, in this helper process: it never asks for the foreground.
static NO_ACTIVATE: AtomicBool = AtomicBool::new(false);
/// `--second-maximized`, in this helper process.
static SECOND_MAXIMIZED: AtomicBool = AtomicBool::new(false);
/// `--second-fixed`, in this helper process.
static SECOND_FIXED: AtomicBool = AtomicBool::new(false);
/// The helper's title and its window's rect as it opened, for the windows it opens later.
static OPENED: OnceLock<(String, RECT)> = OnceLock::new();
/// How long a `--self-activate` helper's window stays open.
pub const SELF_CLOSE_AFTER: Duration = Duration::from_secs(10);
/// How often a `--self-activate` helper asks for the foreground until it has it.
const SELF_ACTIVATE_EVERY: Duration = Duration::from_millis(50);
/// Where a window keeps its paint colour (0xRRGGBB with [`PAINTED`] set; none: the class brush).
const COLOUR_PROP: PCWSTR = w!("e2e-colour");
/// Set in [`COLOUR_PROP`], so black is a colour too.
const PAINTED: u32 = 1 << 24;
/// A `--hang-after-ms` helper's thread sleeps this long: a hung app.
pub const HANG_FOR: Duration = Duration::from_secs(60);
/// How long [`TestWindow::shrink_and_cover`] keeps the window small: well short of `RESTORE_SETTLE`.
const RESIZED_PAUSE: Duration = Duration::from_millis(30);

/// What [`TestWindow::shrink_and_cover`] measured on the window's own thread.
#[derive(Debug, Clone, Copy)]
pub struct Transient {
    /// From the shrink to the move back.
    pub restored: Duration,
    /// From before the shrink to after the move back.
    pub took: Duration,
}

thread_local! {
    /// When [`create_window`] on this thread last began to show a window.
    static SHOWING: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// When this thread's test window last got `WM_SIZE` saying restored, and saying maximized.
    static SIZED: std::cell::Cell<(Option<Instant>, Option<Instant>)> =
        const { std::cell::Cell::new((None, None)) };
}

/// Longer `--maximize-after-ms` delays, whose timing does not matter, use a timer.
const SPIN_UP_TO: Duration = Duration::from_millis(500);

/// No timed sleep (a VM 30 ms sleep woke after 31 to 185 ms); spinning one of four CPUs is fine.
fn spin_for(pause: Duration) {
    let until = Instant::now() + pause;
    while Instant::now() < until {
        std::hint::spin_loop();
    }
}

/// Before the pump starts, no timer ([`spin_for`]): foreground, wait `after`, maximize, say when.
fn maximize_soon(hwnd: HWND, after: Duration) {
    let asking = Instant::now();
    while !take_foreground(hwnd) && asking.elapsed() < TIMEOUT {
        spin_for(Duration::from_millis(5));
    }
    spin_for(after);
    // SAFETY: a call on this thread's own window.
    let _ = unsafe { ShowWindow(hwnd, SW_MAXIMIZE) };
    say_maximized(hwnd);
}

/// Until `after` past `shown`: spun if short (timed), slept if longer (timing does not matter).
fn wait_past(shown: Instant, after: Duration) {
    let left = after.saturating_sub(shown.elapsed());
    if left <= SPIN_UP_TO {
        spin_for(left);
    } else {
        thread::sleep(left);
    }
}

/// A pixel down and back, every [`NUDGE_EVERY`], till `till` past `shown`; maximized all along.
fn nudge_till(hwnd: HWND, shown: Instant, till: Duration) {
    let mut rect = RECT::default();
    // SAFETY: plain query on this thread's own window; `rect` outlives it.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return;
    }
    let mut down = false;
    while shown.elapsed() < till || down {
        thread::sleep(NUDGE_EVERY);
        down = !down;
        // SAFETY: a move of this thread's own window; `SetWindowPos` keeps it maximized.
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                HWND::default(),
                rect.left,
                rect.top + i32::from(down),
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            )
        };
        say_since(hwnd, MOVED_UNTIL_PROP, shown);
    }
}

/// Puts the µs since `shown`, plus 1 (0: not yet), in the window's property `prop`.
fn say_since(hwnd: HWND, prop: PCWSTR, shown: Instant) {
    let us = shown.elapsed().as_micros() as usize;
    // SAFETY: a property of this thread's own window; the value is a number, not a handle.
    let _ = unsafe { SetPropW(hwnd, prop, HANDLE((us + 1) as *mut _)) };
}

// Pauses and resumes every thread of a process at once; ntdll's, not in the `windows` crate.
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DisplayPath {
    adapter: [u32; 2],
    source: u32,
    rest: [u32; 15],
}

#[repr(C)]
struct DisplayQuery {
    kind: i32,
    size: u32,
    adapter: [u32; 2],
    source: u32,
}

#[repr(C)]
struct SourceName {
    query: DisplayQuery,
    device: [u16; 32],
}

/// Steps from the screen's recommended scaling.
#[repr(C)]
struct ScaleSteps {
    query: DisplayQuery,
    least: i32,
    now: i32,
    most: i32,
}

#[repr(C)]
struct SetScale {
    query: DisplayQuery,
    step: i32,
}

// The calls Settings changes a screen's scaling with (kinds -3 and -4 are not documented).
#[link(name = "user32")]
unsafe extern "system" {
    fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        paths: *mut u32,
        path: *mut DisplayPath,
        modes: *mut u32,
        mode: *mut [u64; 8],
        topology: *mut u32,
    ) -> i32;
    fn DisplayConfigGetDeviceInfo(query: *mut DisplayQuery) -> i32;
    fn DisplayConfigSetDeviceInfo(query: *mut DisplayQuery) -> i32;
}

/// Windows' scalings, in percent; a [`ScaleSteps`] counts along them.
const SCALES: [i32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

fn display_query<T>(path: &DisplayPath, kind: i32) -> DisplayQuery {
    DisplayQuery {
        kind,
        size: size_of::<T>() as u32,
        adapter: path.adapter,
        source: path.source,
    }
}

fn display_path(device: &str) -> Result<DisplayPath, String> {
    const ACTIVE: u32 = 2;
    let (mut paths, mut modes) = (0, 0);
    // SAFETY: Windows writes at most the counts it is given, into vectors that long; `name` outlives its query.
    unsafe {
        let sizes = GetDisplayConfigBufferSizes(ACTIVE, &mut paths, &mut modes);
        ensure!(sizes == 0, "GetDisplayConfigBufferSizes: {sizes}");
        let mut path = vec![DisplayPath::default(); paths as usize];
        let mut mode = vec![[0u64; 8]; modes as usize];
        let read = QueryDisplayConfig(
            ACTIVE,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            std::ptr::null_mut(),
        );
        ensure!(read == 0, "QueryDisplayConfig: {read}");
        path.truncate(paths as usize);
        path.into_iter()
            .find(|p| {
                let mut name = SourceName {
                    query: display_query::<SourceName>(p, 1),
                    device: [0; 32],
                };
                DisplayConfigGetDeviceInfo(&raw mut name.query) == 0
                    && String::from_utf16_lossy(&name.device).trim_end_matches('\0') == device
            })
            .ok_or_else(|| format!("no active screen {device}"))
    }
}

/// A screen's scaling now and the most it offers, in percent.
pub fn scaling(device: &str) -> Result<(i32, i32), String> {
    let path = display_path(device)?;
    let mut steps = ScaleSteps {
        query: display_query::<ScaleSteps>(&path, -3),
        least: 0,
        now: 0,
        most: 0,
    };
    // SAFETY: `steps` is as long as its query says and outlives the call.
    let read = unsafe { DisplayConfigGetDeviceInfo(&raw mut steps.query) };
    ensure!(read == 0, "scaling of {device}: {read}");
    let percent = |step: i32| {
        SCALES
            .get((step - steps.least) as usize)
            .copied()
            .ok_or_else(|| format!("scaling of {device}: step {step} from {}", steps.least))
    };
    Ok((
        percent(steps.now.clamp(steps.least, steps.most))?,
        percent(steps.most)?,
    ))
}

fn set_scaling(device: &str, percent: i32) -> Result<(), String> {
    let path = display_path(device)?;
    let mut steps = ScaleSteps {
        query: display_query::<ScaleSteps>(&path, -3),
        least: 0,
        now: 0,
        most: 0,
    };
    let at = SCALES.iter().position(|&s| s == percent);
    let at = at.ok_or_else(|| format!("{percent} % is no scaling of Windows'"))? as i32;
    // SAFETY: both are as long as their queries say and outlive the calls.
    let set = unsafe {
        let read = DisplayConfigGetDeviceInfo(&raw mut steps.query);
        ensure!(read == 0, "scaling of {device}: {read}");
        let mut to = SetScale {
            query: display_query::<SetScale>(&path, -4),
            step: at + steps.least,
        };
        DisplayConfigSetDeviceInfo(&raw mut to.query)
    };
    ensure!(set == 0, "set {device} to {percent} %: {set}");
    Ok(())
}

/// A screen's scaling changed as Settings does; the old one again when dropped, even in a panic.
pub struct Scaled {
    device: String,
    was: i32,
}

impl Scaled {
    pub fn to(device: &str, percent: i32) -> Result<Scaled, String> {
        let (was, _) = scaling(device)?;
        let scaled = Scaled {
            device: device.to_owned(),
            was,
        };
        if was != percent {
            set_scaling(device, percent)?;
        }
        Ok(scaled)
    }
}

impl Drop for Scaled {
    fn drop(&mut self) {
        if let Err(e) = set_scaling(&self.device, self.was) {
            println!("e2e: {e}");
        }
    }
}

/// A whole process paused, as a stalled guest holds it; resumed when dropped, even in a panic.
pub struct Suspended {
    /// `None` once resumed.
    process: Option<HANDLE>,
    since: Instant,
}

impl Suspended {
    /// Every thread of process `pid` paused at once (`NtSuspendProcess`).
    pub fn process(pid: u32) -> Result<Suspended, String> {
        // SAFETY: plain call; the handle is closed by `go_on`, or below.
        let process = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, false, pid) }
            .map_err(|e| format!("open process {pid} to pause it: {e}"))?;
        // SAFETY: a process handle with the right to pause it.
        let status = unsafe { NtSuspendProcess(process) };
        if status < 0 {
            // SAFETY: the handle opened above.
            let _ = unsafe { CloseHandle(process) };
            return Err(format!("pause process {pid}: NTSTATUS {status:#010x}"));
        }
        Ok(Suspended {
            process: Some(process),
            since: Instant::now(),
        })
    }

    /// Going on now; how long it was paused.
    pub fn resume(mut self) -> Result<Duration, String> {
        let held = self.since.elapsed();
        match self.go_on() {
            status if status < 0 => Err(format!("resume: NTSTATUS {status:#010x}")),
            _ => Ok(held),
        }
    }

    fn go_on(&mut self) -> i32 {
        let Some(process) = self.process.take() else {
            return 0;
        };
        // SAFETY: the handle `process` opened and paused; closed last.
        unsafe {
            let status = NtResumeProcess(process);
            let _ = CloseHandle(process);
            status
        }
    }
}

impl Drop for Suspended {
    fn drop(&mut self) {
        self.go_on();
    }
}

/// Says how long after it began to show its window it maximized ([`TestWindow::maximized_after`]).
fn say_maximized(hwnd: HWND) {
    if let Some(shown) = SHOWN.get() {
        let us = shown.elapsed().as_micros() as usize;
        // SAFETY: a property of this thread's own window; the value is a number, not a handle.
        let _ = unsafe { SetPropW(hwnd, MAXIMIZED_AFTER_PROP, HANDLE((us + 1) as *mut _)) };
    }
}

/// The rect a maximize gives it, if it covers its monitor without being maximized.
fn uncovering(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: plain queries of this thread's own window; `rect` outlives the call.
    let normal = unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
        !IsZoomed(hwnd).as_bool()
    };
    let screen = screen_of(hwnd)?;
    (normal && crate::checks::covers(rect, screen.rect)).then_some(RECT {
        left: screen.work.left - 8,
        top: screen.work.top - 8,
        right: screen.work.right + 8,
        bottom: screen.work.bottom + 8,
    })
}

fn undo_cover(hwnd: HWND) {
    let Some(to) = uncovering(hwnd).filter(|_| UNDO_COVER.load(Ordering::Relaxed) > 0) else {
        return;
    };
    UNDO_COVER.fetch_sub(1, Ordering::Relaxed);
    // SAFETY: plain query.
    let at = unsafe { GetTickCount() };
    let (width, height) = (to.right - to.left, to.bottom - to.top);
    // SAFETY: calls on this thread's own window; the properties are numbers, no handles.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            to.left,
            to.top,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        // Before the count: whoever sees that has this one's time.
        let _ = SetPropW(hwnd, UNDONE_AT_PROP, HANDLE(at as usize as *mut _));
        let times = GetPropW(hwnd, UNDONE_PROP).0 as usize + 1;
        let _ = SetPropW(hwnd, UNDONE_PROP, HANDLE(times as *mut _));
    }
}

/// `--busy-in`: what a busy app does by chance. The event is one Windows sends too, so that wingspan looks now.
fn busy_in(hwnd: HWND) {
    let mut rect = RECT::default();
    // SAFETY: plain queries of this thread's own window; `rect` outlives the calls.
    let (zoomed, nowhere) = unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
        let nowhere = MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).is_invalid();
        let iconic = IsIconic(hwnd).as_bool();
        (IsZoomed(hwnd).as_bool(), nowhere && !iconic)
    };
    let Some(on) = screen_of(hwnd) else { return };
    let at = if zoomed && crate::checks::covers(rect, on.rect) {
        BusyIn::Leave
    } else if !zoomed && crate::checks::covers(rect, on.work) {
        BusyIn::Restore
    } else if nowhere {
        BusyIn::Unminimize
    } else {
        return;
    };
    let point = at as i32;
    if BUSY_IN
        .compare_exchange(point, 0, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    // SAFETY: a property of this thread's own window; an event about it.
    unsafe {
        let _ = SetPropW(hwnd, BUSY_PROP, HANDLE(std::ptr::dangling_mut()));
        NotifyWinEvent(EVENT_OBJECT_LOCATIONCHANGE, hwnd, OBJID_WINDOW.0, 0);
    }
    let began = Instant::now();
    let mut msg = MSG::default();
    while began.elapsed() < BUSY_FOR {
        // SAFETY: only looks, removing nothing: other threads' calls run meanwhile, as in any app that peeks.
        let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
        thread::sleep(Duration::from_millis(5));
    }
}

/// `--window <title> [flags]`: hosts one test window until it is closed.
pub fn host_window(title: &str, flags: &HelperFlags) -> i32 {
    FULLSCREEN_TOGGLE.store(flags.fullscreen_toggle, Ordering::Relaxed);
    FULLSCREEN_SIZED.store(flags.fullscreen_sized, Ordering::Relaxed);
    OWN_CAPTION.store(flags.own_caption, Ordering::Relaxed);
    MENU.store(flags.menu, Ordering::Relaxed);
    KEEP_ON_SCREEN.store(flags.keep_on_screen, Ordering::Relaxed);
    if let Some(within) = flags.remaximize {
        REMAXIMIZE_MS.store(within.as_millis().max(1) as u64, Ordering::Relaxed);
    }
    if let Some(busy) = flags.slow_double_click {
        SLOW_DOUBLE_CLICK_MS.store(busy.as_millis() as u64, Ordering::Relaxed);
    }
    BUSY_IN.store(flags.busy_in.map_or(0, |b| b as i32), Ordering::Relaxed);
    UNDO_COVER.store(flags.undo_cover, Ordering::Relaxed);
    MAX_SIZE.store(flags.max_size.unwrap_or(0), Ordering::Relaxed);
    MAX_WORK_AREA.store(flags.max_work_area, Ordering::Relaxed);
    CUSTOM_FRAME.store(flags.custom_frame, Ordering::Relaxed);
    POPUP.store(flags.popup, Ordering::Relaxed);
    EMPTY.store(flags.empty, Ordering::Relaxed);
    SIZE_STEP.store(flags.size_step.unwrap_or(0), Ordering::Relaxed);
    let captionless = flags.custom_frame && flags.captionless;
    CAPTIONLESS.store(captionless, Ordering::Relaxed);
    if let Some(late) = flags.hit_test {
        HIT_TEST_MS.store(late.as_millis().max(1) as u64, Ordering::Relaxed);
    }
    if let Some(after) = flags.resize_after {
        RESIZE_AFTER_MS.store(after.as_millis().max(1) as u64, Ordering::Relaxed);
    }
    if let Some(after) = flags.maximize_again_after {
        MAXIMIZE_AGAIN_MS.store(after.as_millis().max(1) as u64, Ordering::Relaxed);
    }
    NO_ACTIVATE.store(flags.no_activate, Ordering::Relaxed);
    SECOND_MAXIMIZED.store(flags.second_maximized, Ordering::Relaxed);
    SECOND_FIXED.store(flags.second_fixed, Ordering::Relaxed);
    let show = if flags.show_maximized || flags.borderless_after.is_some() {
        SW_SHOWMAXIMIZED
    } else if flags.no_activate || flags.activate_after.is_some() {
        SW_SHOWNOACTIVATE
    } else {
        SW_SHOWNORMAL
    };
    if let Some(dpi) = flags.dpi {
        // SAFETY: plain call for this thread, before its window, which takes it on.
        unsafe {
            SetThreadDpiAwarenessContext(match dpi {
                Dpi::Unaware => DPI_AWARENESS_CONTEXT_UNAWARE,
                Dpi::System => DPI_AWARENESS_CONTEXT_SYSTEM_AWARE,
            })
        };
    }
    match create_helper_window(title, show, flags) {
        Ok(hwnd) => {
            if flags.custom_frame || flags.size_step.is_some() {
                own_frame(hwnd, flags.custom_frame, captionless);
            }
            if let Some(after) = flags.borderless_after {
                // A timer, not a spin: the window must pump meanwhile, as wingspan's Fill lands.
                let ms = u32::try_from(after.as_millis()).unwrap_or(u32::MAX).max(1);
                // SAFETY: a window of this thread; WM_TIMER comes through its pump.
                unsafe { SetTimer(hwnd, BORDERLESS_TIMER, ms, None) };
            }
            if flags.menu
                && let Err(e) = add_menu(hwnd)
            {
                println!("e2e --window: menu: {e}");
            }
            if flags.own_caption {
                // SAFETY: a window of this thread; its frame is measured again with the new rule.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        0,
                        0,
                        SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            if let Some(rgb) = flags.colour {
                // SAFETY: a property (a number, no handle) of this thread's window; then a repaint.
                unsafe {
                    let _ = SetPropW(
                        hwnd,
                        COLOUR_PROP,
                        HANDLE((rgb | PAINTED) as usize as *mut _),
                    );
                    let _ = InvalidateRect(hwnd, None, true);
                }
            }
            if let Some(after) = flags.hang_after {
                // The driver cannot click a hung window to the front.
                let asking = Instant::now();
                while !take_foreground(hwnd) && asking.elapsed() < TIMEOUT {
                    spin_for(Duration::from_millis(5));
                }
                // SAFETY: a window of this thread; WM_TIMER comes through its pump.
                unsafe { SetTimer(hwnd, HANG_TIMER, after.as_millis().max(1) as u32, None) };
            }
            let mut rect = RECT::default();
            // SAFETY: plain query on this thread's own window; `rect` outlives it.
            let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
            let _ = OPENED.set((title.to_owned(), rect));
            for (after, timer) in [
                (flags.owned_after, OWNED_TIMER),
                (flags.second_after, SECOND_TIMER),
            ] {
                if let Some(after) = after {
                    // SAFETY: a window of this thread; WM_TIMER comes through its pump.
                    unsafe { SetTimer(hwnd, timer, after.as_millis().max(1) as u32, None) };
                }
            }
            if let Some(after) = flags.maximize_after {
                if let Some(showing) = SHOWING.get() {
                    let _ = SHOWN.set(showing);
                }
                if after <= SPIN_UP_TO {
                    maximize_soon(hwnd, after);
                } else {
                    MAXIMIZE_AFTER_MS.store(after.as_millis().max(1) as u64, Ordering::Relaxed);
                    // As a new program: asks for the foreground, then by timer until it has it.
                    take_foreground(hwnd);
                    // SAFETY: a window of this thread; WM_TIMER comes through its pump.
                    unsafe { SetTimer(hwnd, FOREGROUND_TIMER, 10, None) };
                }
            }
            if let Some(after) = flags.activate_after {
                if after.is_zero() {
                    take_foreground(hwnd);
                }
                let ms = after.as_millis().max(1) as u32;
                // SAFETY: a window of this thread; the timer runs till it is in front.
                unsafe { SetTimer(hwnd, SELF_ACTIVATE_TIMER, ms, None) };
            }
            if flags.self_activate {
                take_foreground(hwnd);
                // SAFETY: as above.
                unsafe {
                    SetTimer(
                        hwnd,
                        SELF_ACTIVATE_TIMER,
                        SELF_ACTIVATE_EVERY.as_millis() as u32,
                        None,
                    );
                    SetTimer(
                        hwnd,
                        SELF_CLOSE_TIMER,
                        flags
                            .self_close_after
                            .unwrap_or(SELF_CLOSE_AFTER)
                            .as_millis() as u32,
                        None,
                    );
                }
            }
            pump_messages();
            0
        }
        Err(e) => {
            println!("e2e --window: {e}");
            1
        }
    }
}

/// `--custom-frame` sets up its frame, `--size-step` its size, before the driver looks.
fn own_frame(hwnd: HWND, custom: bool, captionless: bool) {
    let mut rect = RECT::default();
    // SAFETY: calls on this thread's own window; `rect` and the margins outlive them.
    unsafe {
        if captionless {
            // As a caption-less app: the frame the next `SWP_FRAMECHANGED` applies.
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & !WS_CAPTION.0;
            SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        }
        if custom {
            // A one-pixel glass edge, as Terminal and Chrome keep, so DWM still draws a shadow.
            let edge = MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &edge);
            let _ = SetPropW(hwnd, CUSTOM_FRAME_PROP, HANDLE(std::ptr::dangling_mut()));
        }
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return;
        }
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// `--custom-frame`'s hit-test: resize edges (none while maximized), the caption band, then client.
fn custom_hit(hwnd: HWND, lparam: LPARAM) -> u32 {
    // Screen x in the low word, y in the high word, both signed.
    let (x, y) = (
        i32::from(lparam.0 as u16 as i16),
        i32::from((lparam.0 >> 16) as u16 as i16),
    );
    let mut r = RECT::default();
    // SAFETY: plain queries on this thread's own window; `r` outlives them.
    let zoomed = unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
        IsZoomed(hwnd).as_bool()
    };
    let edge = if zoomed { 0 } else { CUSTOM_EDGE };
    let (left, right) = (x < r.left + edge, x >= r.right - edge);
    let (top, bottom) = (y < r.top + edge, y >= r.bottom - edge);
    match (top, bottom, left, right) {
        (true, _, true, _) => HTTOPLEFT,
        (true, _, _, true) => HTTOPRIGHT,
        (true, ..) => HTTOP,
        (_, true, true, _) => HTBOTTOMLEFT,
        (_, true, _, true) => HTBOTTOMRIGHT,
        (_, true, ..) => HTBOTTOM,
        (_, _, true, _) => HTLEFT,
        (_, _, _, true) => HTRIGHT,
        _ if y < r.top + CUSTOM_CAPTION => HTCAPTION,
        _ => HTCLIENT,
    }
}

/// `--custom-frame`: its caption band dark, the rest as the class paints it, for recordings.
fn paint_caption_band(hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    let mut client = RECT::default();
    // SAFETY: this thread's own window; BeginPaint and EndPaint pair up, the brush is deleted.
    unsafe {
        let dc = BeginPaint(hwnd, &mut paint);
        let _ = GetClientRect(hwnd, &mut client);
        let band = RECT {
            bottom: client.top + CUSTOM_CAPTION,
            ..client
        };
        let brush = CreateSolidBrush(COLORREF(0x0030_6030));
        FillRect(dc, &band, brush);
        let _ = DeleteObject(brush);
        let _ = EndPaint(hwnd, &paint);
    }
}

/// `--size-step`: a normal window's new size is cut to whole steps, as a terminal's to its cells.
fn in_steps(hwnd: HWND, lparam: LPARAM, step: i32) {
    // SAFETY: WM_WINDOWPOSCHANGING's lParam is the WINDOWPOS about to apply, ours to change.
    let pos = unsafe { &mut *(lparam.0 as *mut WINDOWPOS) };
    // SAFETY: plain queries on this thread's own window.
    let normal = unsafe { !IsZoomed(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
    if normal && pos.flags.0 & SWP_NOSIZE.0 == 0 {
        pos.cx -= pos.cx % step;
        pos.cy -= pos.cy % step;
    }
}

/// `--menu`: "File" with "Close" in it, as a classic app's menu bar.
fn add_menu(hwnd: HWND) -> Result<(), String> {
    // SAFETY: plain calls on this thread's own window; the window owns the menu from here on.
    unsafe {
        let bar = CreateMenu().map_err(|e| format!("CreateMenu: {e}"))?;
        let file = CreatePopupMenu().map_err(|e| format!("CreatePopupMenu: {e}"))?;
        AppendMenuW(file, MF_STRING, MENU_CLOSE, w!("&Close"))
            .map_err(|e| format!("AppendMenuW Close: {e}"))?;
        AppendMenuW(bar, MF_POPUP, file.0 as usize, w!("&File"))
            .map_err(|e| format!("AppendMenuW File: {e}"))?;
        SetMenu(hwnd, bar).map_err(|e| format!("SetMenu: {e}"))
    }
}

/// The window's rect and its screen's, if Windows says.
fn rect_and_screen(hwnd: HWND) -> Option<(RECT, RECT)> {
    let mut rect = RECT::default();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries on this thread's own window; `rect` and `info` outlive them.
    let read = unsafe {
        GetWindowRect(hwnd, &mut rect).is_ok()
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                .as_bool()
    };
    read.then_some((rect, info.rcMonitor))
}

/// As wingspan: an empty mouse event first, since only the last input's sender gets the foreground.
fn take_foreground(hwnd: HWND) -> bool {
    if NO_ACTIVATE.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: plain query.
    if unsafe { GetForegroundWindow() } == hwnd {
        return true;
    }
    send_empty_input();
    // SAFETY: plain call on this thread's own window; a refusal changes nothing.
    unsafe { SetForegroundWindow(hwnd) }.as_bool()
}

/// Windows lets the last input's sender set the foreground: an empty mouse event makes this process it.
fn send_empty_input() {
    let empty = INPUT {
        r#type: INPUT_MOUSE,
        ..Default::default()
    };
    // SAFETY: plain call; the input outlives it.
    unsafe { SendInput(&[empty], size_of::<INPUT>() as i32) };
}

/// `--owned-after-ms` and `--second-window-after-ms`: another window of the helper, on its thread.
fn open_later(first: HWND, timer: usize) {
    let Some((title, rect)) = OPENED.get() else {
        return;
    };
    let show = if NO_ACTIVATE.load(Ordering::Relaxed) {
        SW_SHOWNOACTIVATE
    } else {
        SW_SHOWNORMAL
    };
    let made = if timer == OWNED_TIMER {
        let owned = format!("{title} owned");
        create_window_styled(
            TEST_CLASS,
            &owned,
            show,
            (WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE::default()),
            None,
            first,
        )
    } else {
        let place = RECT {
            left: rect.left + 40,
            top: rect.top + 40,
            right: rect.right + 40,
            bottom: rect.bottom + 40,
        };
        let second = format!("{title} 2");
        let show = if SECOND_MAXIMIZED.load(Ordering::Relaxed) {
            SW_SHOWMAXIMIZED
        } else {
            show
        };
        let style = if SECOND_FIXED.load(Ordering::Relaxed) {
            WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 & !(WS_THICKFRAME.0 | WS_MAXIMIZEBOX.0))
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let made = create_window_styled(
            TEST_CLASS,
            &second,
            show,
            (style, WINDOW_EX_STYLE::default()),
            Some(place),
            HWND::default(),
        );
        // As an app's Ctrl+N: the new window comes in front.
        if let Ok(hwnd) = made {
            take_foreground(hwnd);
        }
        made
    };
    if let Err(e) = made {
        println!("e2e --window: a later window: {e}");
    }
}

/// While fullscreen: its style, rectangle, and whether it was maximized before.
static BEFORE_FULLSCREEN: Mutex<Option<(isize, RECT, bool)>> = Mutex::new(None);

/// As Chromium (`OnBackgroundFullscreen`): fullscreen, it gives up its bottom pixel row while another window has the focus.
fn behind(hwnd: HWND, inactive: bool) {
    let fullscreen = BEFORE_FULLSCREEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: calls on this thread's own window; `info` outlives them.
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if fullscreen && GetMonitorInfoW(monitor, &mut info).as_bool() {
            let m = info.rcMonitor;
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                m.left,
                m.top,
                m.right - m.left,
                m.bottom - m.top - i32::from(inactive),
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
            );
        }
    }
}

/// Maximized: restored, frameless, monitor-sized (only rule 5 keeps it); restored: maximized popup, or sized too.
fn toggle_fullscreen(hwnd: HWND) {
    let sized = FULLSCREEN_SIZED.load(Ordering::Relaxed);
    let saved = BEFORE_FULLSCREEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    // SAFETY: calls on this thread's own window; `rect` and `info` outlive them.
    unsafe {
        match saved {
            None => {
                let zoomed = IsZoomed(hwnd).as_bool();
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                    .as_bool()
                {
                    return;
                }
                if zoomed {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                // The style and rectangle of the restored window.
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let mut rect = RECT::default();
                if GetWindowRect(hwnd, &mut rect).is_err() {
                    return;
                }
                *BEFORE_FULLSCREEN
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some((style, rect, zoomed));
                if zoomed || sized {
                    let full = style as u32 & !(WS_CAPTION.0 | WS_THICKFRAME.0);
                    SetWindowLongPtrW(hwnd, GWL_STYLE, full as isize);
                    let m = info.rcMonitor;
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        m.left,
                        m.top,
                        m.right - m.left,
                        m.bottom - m.top,
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER,
                    );
                } else {
                    let full =
                        (style as u32 & !WS_OVERLAPPEDWINDOW.0) | WS_POPUP.0 | WS_MAXIMIZEBOX.0;
                    SetWindowLongPtrW(hwnd, GWL_STYLE, full as isize);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
            Some((style, rect, zoomed)) => {
                if zoomed || sized {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER,
                    );
                    if zoomed {
                        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    }
                } else {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE
                            | SWP_NOSIZE
                            | SWP_NOZORDER
                            | SWP_NOOWNERZORDER
                            | SWP_FRAMECHANGED,
                    );
                }
            }
        }
    }
}

/// Each new one opens a little lower and to the right of the last, so they are told apart.
fn create_window(title: &str, show: SHOW_WINDOW_CMD) -> Result<HWND, String> {
    create_window_of(TEST_CLASS, title, show, HWND::default())
}

/// A process's first test window's normal rect; each next one steps right and down.
pub const FIRST_PLACE: RECT = RECT {
    left: 160,
    top: 120,
    right: 800,
    bottom: 540,
};

/// [`create_window`] with the static window class `class`, registered on first use, and `owner`.
fn create_window_of(
    class: PCWSTR,
    title: &str,
    show: SHOW_WINDOW_CMD,
    owner: HWND,
) -> Result<HWND, String> {
    let style = (WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE::default());
    create_window_styled(class, title, show, style, None, owner)
}

/// A `--window` helper's window: `--kind`, `--borderless` and `--frame` say its style and place.
fn create_helper_window(
    title: &str,
    show: SHOW_WINDOW_CMD,
    flags: &HelperFlags,
) -> Result<HWND, String> {
    let plain = WINDOW_EX_STYLE::default();
    let style = match flags.kind {
        Some(Kind::Dialog) => (WS_OVERLAPPEDWINDOW, WS_EX_DLGMODALFRAME),
        Some(Kind::Tool) => (WS_OVERLAPPEDWINDOW, WS_EX_TOOLWINDOW),
        Some(Kind::Popup) => (WS_POPUP, plain),
        // With `--captionless`, an app's main window, which can be maximized.
        None if flags.borderless && flags.captionless => (WS_POPUP | WS_MAXIMIZEBOX, plain),
        None if flags.borderless => (WS_POPUP, plain),
        None => match flags.scroll_bars {
            Some(side) => (
                WS_OVERLAPPEDWINDOW | WS_VSCROLL | WS_HSCROLL,
                if side == Side::Left {
                    WS_EX_LEFTSCROLLBAR
                } else {
                    plain
                },
            ),
            None => (WS_OVERLAPPEDWINDOW, plain),
        },
    };
    let popup = RECT {
        right: FIRST_PLACE.left + 300,
        bottom: FIRST_PLACE.top + 200,
        ..FIRST_PLACE
    };
    let place = flags
        .frame
        .or((flags.kind == Some(Kind::Popup)).then_some(popup));
    let owner = HWND(flags.owned_by.unwrap_or(0) as *mut _);
    let hwnd = create_window_styled(TEST_CLASS, title, show, style, place, owner)?;
    if let Some(want) = flags.frame.filter(|_| !flags.borderless) {
        fit_frame(hwnd, want);
    }
    Ok(hwnd)
}

/// Moves the window once by the measured difference between its visible frame and `want`.
fn fit_frame(hwnd: HWND, want: RECT) {
    let (mut window, mut frame) = (RECT::default(), RECT::default());
    // SAFETY: calls on this thread's own window; both rectangles outlive them.
    unsafe {
        let measured = GetWindowRect(hwnd, &mut window).is_ok()
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut frame as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_ok();
        if !measured {
            return;
        }
        let left = want.left + window.left - frame.left;
        let top = want.top + window.top - frame.top;
        let right = want.right + window.right - frame.right;
        let bottom = want.bottom + window.bottom - frame.bottom;
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            left,
            top,
            right - left,
            bottom - top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// [`create_window_of`] with `style` (and extended style), at `place` (window rect) or the next stepped place.
fn create_window_styled(
    class: PCWSTR,
    title: &str,
    show: SHOW_WINDOW_CMD,
    (style, ex): (WINDOW_STYLE, WINDOW_EX_STYLE),
    place: Option<RECT>,
    owner: HWND,
) -> Result<HWND, String> {
    static OFFSET: AtomicI32 = AtomicI32::new(0);
    // SAFETY: static class name; `test_window_proc` matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        // Registered again for every window: a class that exists already just fails.
        let registration = WNDCLASSW {
            lpfnWndProc: Some(test_window_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as isize as *mut _),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&registration);
        let step = OFFSET.fetch_add(1, Ordering::Relaxed) % 8;
        let empty = EMPTY.load(Ordering::Relaxed);
        let rect = place.unwrap_or(RECT {
            left: FIRST_PLACE.left + 40 * step,
            top: FIRST_PLACE.top + 30 * step,
            right: FIRST_PLACE.right + 40 * step,
            bottom: FIRST_PLACE.bottom + 30 * step,
        });
        let hwnd = CreateWindowExW(
            ex,
            class,
            &HSTRING::from(title),
            if empty {
                WS_POPUP
            } else if POPUP.load(Ordering::Relaxed) {
                style | WS_POPUP
            } else {
                style
            },
            rect.left,
            rect.top,
            if empty { 0 } else { rect.right - rect.left },
            if empty { 0 } else { rect.bottom - rect.top },
            owner,
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create window: {e}"))?;
        SHOWING.set(Some(Instant::now()));
        let _ = ShowWindow(hwnd, show);
        Ok(hwnd)
    }
}

/// `--remaximize-ms`: posted, so the maximize comes once the restore is over, as an app's would.
fn fight_restore(hwnd: HWND, maximized: Option<Instant>, restored: Instant) {
    let within = Duration::from_millis(REMAXIMIZE_MS.load(Ordering::Relaxed));
    let soon = maximized.is_some_and(|at| restored.duration_since(at) <= within);
    if !within.is_zero() && soon && !REMAXIMIZED.swap(true, Ordering::Relaxed) {
        // SAFETY: posting to this thread's own window.
        let _ = unsafe { PostMessageW(hwnd, REMAXIMIZE, WPARAM(0), LPARAM(0)) };
    }
}

/// `--resize-after-ms` and `--maximize-again-after-ms`: their timers start at the first restore.
fn after_first_restore(hwnd: HWND) {
    for (ms, timer) in [
        (&RESIZE_AFTER_MS, RESIZE_TIMER),
        (&MAXIMIZE_AGAIN_MS, MAXIMIZE_AGAIN_TIMER),
    ] {
        let ms = ms.load(Ordering::Relaxed);
        if ms > 0 {
            // SAFETY: a timer of this thread's own window; WM_TIMER comes through its pump.
            unsafe { SetTimer(hwnd, timer, ms as u32, None) };
        }
    }
}

pub fn pump_messages() {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call; 0 is WM_QUIT, -1 an error.
    while unsafe { GetMessageW(&mut msg, HWND::default(), 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

extern "system" fn test_window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: plain calls on the window's own thread; removing a missing property does nothing.
        unsafe {
            let _ = RemovePropW(hwnd, MAXIMIZED_AFTER_PROP);
            let _ = RemovePropW(hwnd, MOVED_UNTIL_PROP);
            let _ = RemovePropW(hwnd, REMAXIMIZED_PROP);
            let _ = RemovePropW(hwnd, AWAKE_PROP);
            let _ = RemovePropW(hwnd, CUSTOM_FRAME_PROP);
            let _ = RemovePropW(hwnd, BORDERLESS_AFTER_PROP);
            let _ = RemovePropW(hwnd, SENT_HIT_TESTS_PROP);
            let _ = RemovePropW(hwnd, CLICKS_PROP);
            let _ = RemovePropW(hwnd, RESIZED_PROP);
            let _ = RemovePropW(hwnd, MAXIMIZED_AGAIN_PROP);
            let _ = RemovePropW(hwnd, BUSY_PROP);
            let _ = RemovePropW(hwnd, UNDONE_PROP);
            let _ = RemovePropW(hwnd, UNDONE_AT_PROP);
            let _ = RemovePropW(hwnd, KEYS_PROP);
            let _ = RemovePropW(hwnd, COLOUR_PROP);
            let _ = RemovePropW(hwnd, FROZEN_PROP);
            PostQuitMessage(0);
        }
        forget_moves(hwnd);
        return LRESULT(0);
    }
    if msg == WM_WINDOWPOSCHANGED {
        note_move(hwnd);
        if UNDO_COVER.load(Ordering::Relaxed) > 0 && uncovering(hwnd).is_some() {
            // SAFETY: a timer of this thread's own window, started again by each move.
            let _ = unsafe { SetTimer(hwnd, UNDO_TIMER, UNDO_AFTER_MS, None) };
        }
    }
    if msg == WM_TIMER && wparam.0 == UNDO_TIMER {
        // SAFETY: a timer of this thread's own window.
        let _ = unsafe { KillTimer(hwnd, UNDO_TIMER) };
        undo_cover(hwnd);
        return LRESULT(0);
    }
    if msg == WM_NCHITTEST {
        answer_late(hwnd);
    }
    if CUSTOM_FRAME.load(Ordering::Relaxed) {
        match msg {
            // Zero, the rectangles untouched: the client area is the whole window, frame and all.
            WM_NCCALCSIZE => return LRESULT(0),
            WM_NCHITTEST => return LRESULT(custom_hit(hwnd, lparam) as isize),
            WM_NCLBUTTONDBLCLK
                if wparam.0 == HTCAPTION as usize && CAPTIONLESS.load(Ordering::Relaxed) =>
            {
                // SAFETY: calls on this thread's own window; not DefWindowProc's, which may want `WS_CAPTION`.
                unsafe {
                    let zoomed = IsZoomed(hwnd).as_bool();
                    let _ = ShowWindow(hwnd, if zoomed { SW_RESTORE } else { SW_MAXIMIZE });
                }
                return LRESULT(0);
            }
            WM_PAINT => {
                paint_caption_band(hwnd);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    if msg == WM_WINDOWPOSCHANGING {
        let step = SIZE_STEP.load(Ordering::Relaxed);
        if step > 0 {
            in_steps(hwnd, lparam, step);
        }
        busy_in(hwnd);
    }
    let max = MAX_SIZE.load(Ordering::Relaxed);
    if msg == WM_GETMINMAXINFO && max > 0 {
        // SAFETY: its lParam is the MINMAXINFO to fill in, ours to change.
        let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
        info.ptMaxSize = POINT { x: max, y: max };
        info.ptMaxTrackSize = info.ptMaxSize;
        return LRESULT(0);
    }
    if msg == WM_GETMINMAXINFO && MAX_WORK_AREA.load(Ordering::Relaxed) {
        let mut on = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: a query about this thread's own window, `on` outlives it; its lParam is the MINMAXINFO to fill in, ours to change.
        unsafe {
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(monitor, &mut on).as_bool() {
                let (work, whole, info) =
                    (on.rcWork, on.rcMonitor, &mut *(lparam.0 as *mut MINMAXINFO));
                info.ptMaxPosition = POINT {
                    x: work.left - whole.left,
                    y: work.top - whole.top,
                };
                info.ptMaxSize = POINT {
                    x: work.right - work.left,
                    y: work.bottom - work.top,
                };
            }
        }
        return LRESULT(0);
    }
    if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR | WM_SYSCHAR) {
        // SAFETY: a property of this thread's own window; the value is a count, not a handle.
        unsafe {
            let keys = GetPropW(hwnd, KEYS_PROP).0 as usize;
            let _ = SetPropW(hwnd, KEYS_PROP, HANDLE((keys + 1) as *mut _));
        }
    }
    if msg == WM_NCCALCSIZE && wparam.0 != 0 && OWN_CAPTION.load(Ordering::Relaxed) {
        // As Chromium: the frame's left, right and bottom stay; the client starts at the very top.
        let params = lparam.0 as *mut NCCALCSIZE_PARAMS;
        // SAFETY: with wParam TRUE, lParam points at this window's NCCALCSIZE_PARAMS for the call.
        unsafe {
            let top = (*params).rgrc[0].top;
            let result = DefWindowProcW(hwnd, msg, wparam, lparam);
            (*params).rgrc[0].top = top;
            return result;
        }
    }
    if msg == WM_NCHITTEST && OWN_CAPTION.load(Ordering::Relaxed) {
        // SAFETY: default handling first; then a plain conversion on this thread's own window.
        unsafe {
            let hit = DefWindowProcW(hwnd, msg, wparam, lparam);
            let mut at = POINT {
                x: i32::from((lparam.0 & 0xFFFF) as u16 as i16),
                y: i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16),
            };
            let in_strip = ScreenToClient(hwnd, &mut at).as_bool() && at.y < OWN_CAPTION_HEIGHT;
            if hit.0 == HTCLIENT as isize && in_strip {
                return LRESULT(HTCAPTION as isize);
            }
            return hit;
        }
    }
    if msg == WM_WINDOWPOSCHANGED
        && KEEP_ON_SCREEN.load(Ordering::Relaxed)
        && rect_and_screen(hwnd).is_some_and(|(rect, screen)| rect.top < screen.top)
    {
        // SAFETY: posting to this thread's own window, as an app laying itself out after a move.
        let _ = unsafe { PostMessageW(hwnd, PUT_ON_SCREEN, WPARAM(0), LPARAM(0)) };
    }
    if msg == FREEZE {
        // SAFETY: a property of this thread's own window; a flag (non-null), no handle.
        let _ = unsafe { SetPropW(hwnd, FROZEN_PROP, HANDLE(std::ptr::dangling_mut())) };
        // Nothing of this thread runs meanwhile: no message, no posted move.
        thread::sleep(Duration::from_millis(wparam.0 as u64));
        // SAFETY: as above.
        let _ = unsafe { RemovePropW(hwnd, FROZEN_PROP) };
        return LRESULT(0);
    }
    if msg == PUT_ON_SCREEN {
        if let Some((rect, screen)) = rect_and_screen(hwnd)
            && rect.top < screen.top
        {
            // SAFETY: a move of this thread's own window.
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    HWND::default(),
                    rect.left,
                    screen.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }
        return LRESULT(0);
    }
    if msg == WM_CONTEXTMENU && MENU.load(Ordering::Relaxed) {
        // SAFETY: a menu of this thread, shown for its own window until chosen or escaped, then destroyed.
        unsafe {
            if let Ok(popup) = CreatePopupMenu() {
                let _ = AppendMenuW(popup, MF_STRING, MENU_CLOSE + 1, w!("&Nothing"));
                let x = i32::from((lparam.0 & 0xFFFF) as u16 as i16);
                let y = i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16);
                let _ = TrackPopupMenu(popup, TPM_RIGHTBUTTON, x, y, 0, hwnd, None);
                let _ = DestroyMenu(popup);
            }
        }
        return LRESULT(0);
    }
    if msg == WM_COMMAND && wparam.0 & 0xFFFF == MENU_CLOSE {
        // SAFETY: posting to this thread's own window.
        let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN
        && wparam.0 == usize::from(VK_F11.0)
        && FULLSCREEN_TOGGLE.load(Ordering::Relaxed)
    {
        toggle_fullscreen(hwnd);
        return LRESULT(0);
    }
    if msg == WM_ACTIVATE && FULLSCREEN_TOGGLE.load(Ordering::Relaxed) {
        behind(hwnd, wparam.0 as u32 & 0xFFFF == WA_INACTIVE);
    }
    if msg == WM_LBUTTONDOWN {
        // SAFETY: a property of this thread's own window; the value is a count, not a handle.
        unsafe {
            let clicks = GetPropW(hwnd, CLICKS_PROP).0 as usize;
            let _ = SetPropW(hwnd, CLICKS_PROP, HANDLE((clicks + 1) as *mut _));
        }
    }
    if msg == WM_SIZE {
        let now = Instant::now();
        SIZED.with(|sized| {
            let (restored, maximized) = sized.get();
            match wparam.0 as u32 {
                SIZE_RESTORED => {
                    sized.set((Some(now), maximized));
                    fight_restore(hwnd, maximized, now);
                    let first = || !RESTORED_ONCE.swap(true, Ordering::Relaxed);
                    if maximized.is_some() && first() {
                        after_first_restore(hwnd);
                    }
                }
                SIZE_MAXIMIZED => sized.set((restored, Some(now))),
                _ => {}
            }
        });
    }
    if msg == WM_ERASEBKGND {
        // SAFETY: plain query of a property of this window.
        let colour = unsafe { GetPropW(hwnd, COLOUR_PROP) }.0 as usize as u32;
        if colour & PAINTED != 0 {
            let bgr = ((colour & 0xFF) << 16) | (colour & 0xFF00) | ((colour >> 16) & 0xFF);
            let mut client = RECT::default();
            // SAFETY: the DC this message hands over, on this window's thread; the brush is freed.
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
                let brush = CreateSolidBrush(COLORREF(bgr));
                FillRect(HDC(wparam.0 as *mut _), &client, brush);
                let _ = DeleteObject(brush);
            }
            return LRESULT(1);
        }
    }
    if msg == WM_NCLBUTTONDBLCLK && wparam.0 == HTCAPTION as usize {
        // A busy app: the maximize comes this long after the double-click.
        let busy = SLOW_DOUBLE_CLICK_MS.load(Ordering::Relaxed);
        thread::sleep(Duration::from_millis(busy));
    }
    if msg == REMAXIMIZE {
        // SAFETY: calls on this thread's own window; the property is a flag (non-null), no handle.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            let _ = SetPropW(hwnd, REMAXIMIZED_PROP, HANDLE(std::ptr::dangling_mut()));
        }
        return LRESULT(0);
    }
    if msg == SHRINK_AND_COVER {
        let started = Instant::now();
        let mut rect = RECT::default();
        // SAFETY: calls on this thread's own window; `rect` outlives them.
        unsafe {
            let _ = GetWindowRect(hwnd, &mut rect);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                800,
                600,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let small = Instant::now();
            spin_for(RESIZED_PAUSE);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let us = |d: Duration| {
                u64::try_from(d.as_micros())
                    .unwrap_or(u64::MAX)
                    .min(0xFFFF_FFFF)
            };
            return LRESULT(((us(started.elapsed()) << 32) | us(small.elapsed())) as isize);
        }
    }
    if msg == TAKE_FOREGROUND {
        if !take_foreground(hwnd) {
            // SAFETY: a timer of this thread's own window; WM_TIMER comes through its pump.
            unsafe {
                SetTimer(
                    hwnd,
                    SELF_ACTIVATE_TIMER,
                    SELF_ACTIVATE_EVERY.as_millis() as u32,
                    None,
                )
            };
        }
        return LRESULT(0);
    }
    if msg == MAXIMIZE_THEN_DESTROY {
        // SAFETY: calls on this thread's own window.
        unsafe {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            spin_for(Duration::from_micros(wparam.0 as u64));
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_TIMER {
        // SAFETY: timers of this window, set on its own thread.
        unsafe {
            match wparam.0 {
                FOREGROUND_TIMER if take_foreground(hwnd) => {
                    let _ = KillTimer(hwnd, FOREGROUND_TIMER);
                    let ms = MAXIMIZE_AFTER_MS.load(Ordering::Relaxed) as u32;
                    SetTimer(hwnd, MAXIMIZE_TIMER, ms, None);
                }
                MAXIMIZE_TIMER => {
                    let _ = KillTimer(hwnd, MAXIMIZE_TIMER);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    say_maximized(hwnd);
                }
                SELF_ACTIVATE_TIMER => {
                    if take_foreground(hwnd) {
                        let _ = KillTimer(hwnd, SELF_ACTIVATE_TIMER);
                    }
                }
                SELF_CLOSE_TIMER => {
                    let _ = KillTimer(hwnd, SELF_CLOSE_TIMER);
                    let _ = DestroyWindow(hwnd);
                }
                BORDERLESS_TIMER => {
                    let _ = KillTimer(hwnd, BORDERLESS_TIMER);
                    drop_caption(hwnd);
                }
                RESIZE_TIMER => {
                    let _ = KillTimer(hwnd, RESIZE_TIMER);
                    let _ = SetWindowPos(
                        hwnd,
                        HWND::default(),
                        0,
                        0,
                        800,
                        600,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    let _ = SetPropW(hwnd, RESIZED_PROP, HANDLE(std::ptr::dangling_mut()));
                }
                MAXIMIZE_AGAIN_TIMER => {
                    let _ = KillTimer(hwnd, MAXIMIZE_AGAIN_TIMER);
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                    let _ = SetPropW(hwnd, MAXIMIZED_AGAIN_PROP, HANDLE(std::ptr::dangling_mut()));
                }
                HANG_TIMER => {
                    let _ = KillTimer(hwnd, HANG_TIMER);
                    thread::sleep(HANG_FOR);
                }
                OWNED_TIMER | SECOND_TIMER => {
                    let _ = KillTimer(hwnd, wparam.0);
                    open_later(hwnd, wparam.0);
                }
                _ => {}
            }
        }
        return LRESULT(0);
    }
    // SAFETY: default handling, including WM_CLOSE -> DestroyWindow.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// `--hit-test-ms`: sent from another thread (wingspan's hook, the driver), it is answered late.
fn answer_late(hwnd: HWND) {
    let late = HIT_TEST_MS.load(Ordering::Relaxed);
    // SAFETY: plain query; Windows' own hit-tests of this thread's input are not sent: quick.
    let sent = unsafe { InSendMessageEx(None) } & (ISMEX_SEND | ISMEX_CALLBACK) != 0;
    if late == 0 || !sent {
        return;
    }
    let got = SENT_HIT_TESTS.fetch_add(1, Ordering::Relaxed) + 1;
    // SAFETY: a property of this thread's own window; the value is a count, not a handle.
    let _ = unsafe { SetPropW(hwnd, SENT_HIT_TESTS_PROP, HANDLE(got as *mut _)) };
    thread::sleep(Duration::from_millis(late));
}

/// `--borderless-after-ms`: the caption style goes, as an app taking over its frame; says when.
fn drop_caption(hwnd: HWND) {
    // SAFETY: calls on this thread's own window.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & !WS_CAPTION.0;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style as isize);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOOWNERZORDER
                | SWP_NOACTIVATE
                | SWP_FRAMECHANGED,
        );
    }
    if let Some(shown) = SHOWING.get() {
        say_since(hwnd, BORDERLESS_AFTER_PROP, shown);
    }
}

/// Each driver-thread test window's rects, and whether maximized, as `WM_WINDOWPOSCHANGED` saw.
static MOVES: Mutex<Vec<(isize, RECT, bool)>> = Mutex::new(Vec::new());

/// A new rectangle or maximized state of `hwnd` (see [`TestWindow::moves`]).
fn note_move(hwnd: HWND) {
    let mut rect = RECT::default();
    // SAFETY: plain queries on this thread's own window; `rect` outlives them.
    let (known, maximized) = unsafe {
        (
            GetWindowRect(hwnd, &mut rect).is_ok(),
            IsZoomed(hwnd).as_bool(),
        )
    };
    if !known {
        return;
    }
    let key = hwnd.0 as isize;
    let mut moves = MOVES.lock().unwrap_or_else(PoisonError::into_inner);
    let last = moves.iter().rev().find(|(hwnd, ..)| *hwnd == key);
    if last.is_none_or(|&(_, r, m)| (r, m) != (rect, maximized)) {
        moves.push((key, rect, maximized));
    }
}

/// A later window may get the same handle.
fn forget_moves(hwnd: HWND) {
    let key = hwnd.0 as isize;
    MOVES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|(hwnd, ..)| *hwnd != key);
}

/// `l,t,r,b`, for notes and failures.
pub fn rect_text(r: RECT) -> String {
    format!("{},{},{},{}", r.left, r.top, r.right, r.bottom)
}

/// The primary monitor's information: [`Appbar`] reserves room there.
pub fn primary_monitor() -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `info` outlives them.
    unsafe {
        GetMonitorInfoW(
            MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
            &mut info,
        )
    }
    .as_bool()
    .then_some(info)
}

/// The primary monitor's work area.
pub fn primary_work() -> Option<RECT> {
    primary_monitor().map(|m| m.rcWork)
}

/// The edge of the primary monitor an [`Appbar`] docks on.
#[derive(Debug, Clone, Copy)]
pub enum Edge {
    Left,
    Top,
}

const APPBAR_CLASS: PCWSTR = w!("wingspan-e2e-appbar");
/// The shell's news for the appbar (ignored); its own window, so any id.
const APPBAR_CALLBACK: u32 = WM_APP + 1;

/// An [`Appbar`] is up: the reset leaves the marker alone.
static APPBAR_UP: AtomicBool = AtomicBool::new(false);

/// Outside the scratch folder (emptied at start): names the appbar up and the work area before it.
fn appbar_marker() -> PathBuf {
    std::env::temp_dir().join("wingspan-e2e-appbar.txt")
}

/// A real appbar on the primary monitor; down on drop, even unwinding; a killed driver's: reset.
pub struct Appbar {
    hwnd: isize,
    pump: Option<JoinHandle<()>>,
    /// The primary monitor's work area before the bar.
    before: RECT,
}

impl Appbar {
    /// `px` wide (left) or high (top); returns once the work area has shrunk by it.
    pub fn reserve(edge: Edge, px: i32) -> Result<Appbar, String> {
        let before = primary_work().ok_or("set-up: appbar: no primary monitor")?;
        APPBAR_UP.store(true, Ordering::Relaxed);
        let (sent, received) = mpsc::channel();
        let pump = thread::spawn(move || appbar_thread(edge, px, before, &sent));
        let (hwnd, bar) = match received.recv_timeout(patient(TIMEOUT)) {
            Ok(Ok(made)) => made,
            outcome => {
                // Refused, it ends by itself; still setting up, it takes itself down once done.
                if pump.is_finished() {
                    let _ = pump.join();
                }
                APPBAR_UP.store(false, Ordering::Relaxed);
                return Err(match outcome {
                    Ok(Err(e)) => format!("set-up: appbar: {e}"),
                    _ => format!("set-up: appbar: not up within {:?}", patient(TIMEOUT)),
                });
            }
        };
        let appbar = Appbar {
            hwnd,
            pump: Some(pump),
            before,
        };
        let want = match edge {
            Edge::Left => RECT {
                left: bar.right,
                ..before
            },
            Edge::Top => RECT {
                top: bar.bottom,
                ..before
            },
        };
        let mut now = None;
        if !wait_until(TIMEOUT, || {
            now = primary_work();
            now == Some(want)
        }) {
            return Err(format!(
                "set-up: appbar {edge:?} at {}: the work area is {:?}, want {} (before {})",
                rect_text(bar),
                now.map(rect_text),
                rect_text(want),
                rect_text(before)
            ));
        }
        note(format!(
            "appbar {edge:?} at {}: work area {} (was {})",
            rect_text(bar),
            rect_text(want),
            rect_text(before)
        ));
        Ok(appbar)
    }
}

impl Drop for Appbar {
    fn drop(&mut self) {
        // Never panics: this may run while unwinding.
        if let Some(pump) = self.pump.take() {
            // SAFETY: posting to the bar's window; its thread takes the bar down and ends.
            let _ =
                unsafe { PostMessageW(HWND(self.hwnd as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            if wait_until(TIMEOUT, || pump.is_finished()) {
                let _ = pump.join();
            }
        }
        let mut now = None;
        if wait_until(TIMEOUT, || {
            now = primary_work();
            now == Some(self.before)
        }) {
            let _ = fs::remove_file(appbar_marker());
        } else {
            note(format!(
                "appbar: taken down, but the work area is {:?}, want {}; the next reset clears it",
                now.map(rect_text),
                rect_text(self.before)
            ));
        }
        APPBAR_UP.store(false, Ordering::Relaxed);
    }
}

/// Puts the bar up and says so (or why not); then pumps until its window is closed.
fn appbar_thread(
    edge: Edge,
    px: i32,
    before: RECT,
    sent: &mpsc::Sender<Result<(isize, RECT), String>>,
) {
    let made = put_up_appbar(edge, px, before);
    let hwnd = made.as_ref().ok().map(|&(hwnd, _)| HWND(hwnd as *mut _));
    if sent.send(made).is_err() {
        // The driver gave up waiting: no one else would take it down.
        if let Some(hwnd) = hwnd {
            take_down_appbar(hwnd);
        }
        return;
    }
    if hwnd.is_some() {
        pump_messages();
    }
}

/// `ABM_NEW`, then `ABM_QUERYPOS` and `ABM_SETPOS` as the docs' appbar does; the marker first.
fn put_up_appbar(edge: Edge, px: i32, before: RECT) -> Result<(isize, RECT), String> {
    let monitor = primary_monitor().ok_or("no primary monitor")?.rcMonitor;
    // SAFETY: static class name; `appbar_proc` matches WNDPROC.
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        // Registered again for every bar: a class that exists already just fails.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(appbar_proc),
            hInstance: instance.into(),
            hbrBackground: HBRUSH((COLOR_HIGHLIGHT.0 + 1) as isize as *mut _),
            lpszClassName: APPBAR_CLASS,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            APPBAR_CLASS,
            w!("e2e appbar"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create its window: {e}"))?
    };
    let marker = format!(
        "{} {} {} {} {}",
        hwnd.0 as isize, before.left, before.top, before.right, before.bottom
    );
    if let Err(e) = fs::write(appbar_marker(), marker) {
        // SAFETY: this thread's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        return Err(format!("write {}: {e}", appbar_marker().display()));
    }
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: APPBAR_CALLBACK,
        uEdge: match edge {
            Edge::Left => ABE_LEFT,
            Edge::Top => ABE_TOP,
        },
        ..Default::default()
    };
    // SAFETY: `data` outlives the call.
    if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
        // SAFETY: this thread's own window.
        let _ = unsafe { DestroyWindow(hwnd) };
        let _ = fs::remove_file(appbar_marker());
        return Err("ABM_NEW refused".to_owned());
    }
    let thick = |rc: &mut RECT| match edge {
        Edge::Left => rc.right = rc.left + px,
        Edge::Top => rc.bottom = rc.top + px,
    };
    data.rc = monitor;
    thick(&mut data.rc);
    // SAFETY: `data` outlives the calls; the shell moves `rc` off the taskbar and other bars.
    unsafe {
        SHAppBarMessage(ABM_QUERYPOS, &mut data);
        thick(&mut data.rc);
        SHAppBarMessage(ABM_SETPOS, &mut data);
    }
    let rc = data.rc;
    // SAFETY: this thread's own window; shown only for screenshots, the room is the shell's.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    };
    Ok((hwnd.0 as isize, rc))
}

/// A handle the shell does not know (or one of a window gone) changes nothing.
fn remove_appbar(hwnd: HWND) {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    // SAFETY: `data` outlives the call.
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
}

/// On the bar's own thread: its room given back, then its window gone (its pump then ends).
fn take_down_appbar(hwnd: HWND) {
    remove_appbar(hwnd);
    // SAFETY: called on the window's own thread.
    let _ = unsafe { DestroyWindow(hwnd) };
}

extern "system" fn appbar_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            take_down_appbar(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: plain call on the window's own thread.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        // SAFETY: default handling (the shell's news included).
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// A killed driver's appbar (marker left): taken down, else Explorer (which forgets it) restarted.
pub fn clear_leftover_appbar() -> Option<String> {
    if APPBAR_UP.load(Ordering::Relaxed) {
        return None;
    }
    let marker = appbar_marker();
    let text = fs::read_to_string(&marker).ok()?;
    let numbers: Vec<isize> = text
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    let [hwnd, left, top, right, bottom] = numbers[..] else {
        let _ = fs::remove_file(&marker);
        return Some(format!("removed an unreadable appbar marker {text:?}"));
    };
    let before = RECT {
        left: left as i32,
        top: top as i32,
        right: right as i32,
        bottom: bottom as i32,
    };
    let back = || primary_work() == Some(before);
    let outcome = if back() {
        format!(
            "an appbar ({hwnd:#x}) was left up; the work area is {} again",
            rect_text(before)
        )
    } else {
        remove_appbar(HWND(hwnd as *mut _));
        if wait_until(TIMEOUT, back) {
            format!("took down an appbar ({hwnd:#x}) left up")
        } else {
            match crate::scenarios_life::restart_shell() {
                Ok(shell) if wait_until(TIMEOUT, back) => {
                    format!("restarted Explorer for an appbar ({hwnd:#x}) left up: {shell}")
                }
                Ok(shell) => format!(
                    "an appbar ({hwnd:#x}) left up: the work area is {:?}, want {}, even after Explorer restarted ({shell})",
                    primary_work().map(rect_text),
                    rect_text(before)
                ),
                Err(e) => format!("an appbar ({hwnd:#x}) left up: restart Explorer: {e}"),
            }
        }
    };
    let _ = fs::remove_file(&marker);
    Some(outcome)
}

/// Outside the scratch folder (emptied at start): the taskbar's state and work area before.
fn taskbar_marker() -> PathBuf {
    std::env::temp_dir().join("wingspan-e2e-taskbar.txt")
}

/// An [`AutoHide`] is on: the reset leaves the marker alone.
static AUTOHIDE_ON: AtomicBool = AtomicBool::new(false);

/// Where Explorer keeps the taskbar across restarts: byte 8 of `Settings` is its `ABS_*` state.
const STUCK_RECTS: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StuckRects3");

/// `StuckRects3`'s `Settings`, as many bytes as it has.
fn stuck_rects() -> Result<Vec<u8>, String> {
    let mut bytes = vec![0u8; 256];
    let mut size = bytes.len() as u32;
    // SAFETY: `bytes` holds `size` bytes; both outlive the call.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            STUCK_RECTS,
            w!("Settings"),
            RRF_RT_REG_BINARY,
            None,
            Some(bytes.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .map_err(|e| format!("read StuckRects3: {e}"))?;
    if size <= 8 {
        return Err(format!("StuckRects3 Settings is {size} bytes"));
    }
    bytes.truncate(size as usize);
    Ok(bytes)
}

/// The taskbar's whole state: `ABM_GETSTATE` tells auto-hide only, the saved byte the other bits.
fn full_taskbar_state() -> Result<u32, String> {
    let live = taskbar_state(None)?;
    Ok(live | (u32::from(stuck_rects()?[8]) & !ABS_AUTOHIDE))
}

/// `state` where a new Explorer reads it: a `--fresh-explorer` kill loses an unsaved `ABM_SETSTATE`.
fn save_taskbar_state(state: u32) -> Result<(), String> {
    let mut bytes = stuck_rects()?;
    bytes[8] = state as u8;
    // SAFETY: `bytes` outlives the call.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            STUCK_RECTS,
            w!("Settings"),
            REG_BINARY.0,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
        )
    }
    .ok()
    .map_err(|e| format!("write StuckRects3: {e}"))
}

/// `ABM_GETSTATE`, or `ABM_SETSTATE` to `set`: the taskbar's `ABS_*` state (before the set).
fn taskbar_state(set: Option<u32>) -> Result<u32, String> {
    // SAFETY: plain query with a static class name.
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) }
        .map_err(|e| format!("no taskbar: {e}"))?;
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: taskbar,
        ..Default::default()
    };
    // SAFETY: `data` outlives the calls.
    let before = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
    if let Some(state) = set {
        data.lParam = LPARAM(state as isize);
        // SAFETY: as above.
        unsafe { SHAppBarMessage(ABM_SETSTATE, &mut data) };
    }
    Ok(before)
}

/// The taskbar is set to hide by itself (`ABS_AUTOHIDE`).
pub fn taskbar_auto_hides() -> bool {
    taskbar_state(None).is_ok_and(|state| state & ABS_AUTOHIDE != 0)
}

/// The taskbar set to hide by itself, so the primary's work area is its monitor; back on drop.
pub struct AutoHide {
    /// The taskbar's state (`ABS_*`) before.
    before: u32,
    /// The primary monitor's work area before.
    work: RECT,
}

impl AutoHide {
    /// Returns once the primary's work area is its whole monitor; marked for a killed driver.
    pub fn primary() -> Result<AutoHide, String> {
        let monitor = primary_monitor().ok_or("set-up: auto-hide: no primary monitor")?;
        let before = full_taskbar_state().map_err(|e| format!("set-up: auto-hide: {e}"))?;
        let work = monitor.rcWork;
        let marker = format!(
            "{before} {} {} {} {}",
            work.left, work.top, work.right, work.bottom
        );
        fs::write(taskbar_marker(), marker)
            .map_err(|e| format!("set-up: write {}: {e}", taskbar_marker().display()))?;
        AUTOHIDE_ON.store(true, Ordering::Relaxed);
        // From here on its drop puts the taskbar back, even on the errors below.
        let hiding = AutoHide { before, work };
        taskbar_state(Some(before | ABS_AUTOHIDE))
            .map_err(|e| format!("set-up: auto-hide: {e}"))?;
        let mut now = None;
        if !wait_until(TIMEOUT, || {
            now = primary_monitor();
            now.is_some_and(|m| m.rcWork == m.rcMonitor)
        }) {
            return Err(format!(
                "set-up: the taskbar set to hide (state {before} to {}): the work area is {:?}, want the monitor {}",
                before | ABS_AUTOHIDE,
                now.map(|m| rect_text(m.rcWork)),
                rect_text(monitor.rcMonitor)
            ));
        }
        note(format!(
            "taskbar hiding by itself: work area {} (was {})",
            rect_text(monitor.rcMonitor),
            rect_text(work)
        ));
        Ok(hiding)
    }
}

impl Drop for AutoHide {
    fn drop(&mut self) {
        // Never panics: this may run while unwinding.
        let back = taskbar_state(Some(self.before));
        let saved = save_taskbar_state(self.before);
        let mut now = None;
        if back.is_ok()
            && saved.is_ok()
            && wait_until(TIMEOUT, || {
                now = primary_work();
                now == Some(self.work)
            })
        {
            let _ = fs::remove_file(taskbar_marker());
        } else {
            note(format!(
                "taskbar: state {} asked back ({back:?}, saved {saved:?}), but the work area is {:?}, want {}; the next reset tries again",
                self.before,
                now.map(rect_text),
                rect_text(self.work)
            ));
        }
        AUTOHIDE_ON.store(false, Ordering::Relaxed);
    }
}

/// A killed driver's [`AutoHide`] (marker left): the taskbar's state put back.
pub fn clear_leftover_autohide() -> Option<String> {
    if AUTOHIDE_ON.load(Ordering::Relaxed) {
        return None;
    }
    let marker = taskbar_marker();
    let text = fs::read_to_string(&marker).ok()?;
    let numbers: Vec<i64> = text
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    let [state, left, top, right, bottom] = numbers[..] else {
        let _ = fs::remove_file(&marker);
        return Some(format!("removed an unreadable taskbar marker {text:?}"));
    };
    let before = RECT {
        left: left as i32,
        top: top as i32,
        right: right as i32,
        bottom: bottom as i32,
    };
    let saved = save_taskbar_state(state as u32);
    let outcome = match taskbar_state(Some(state as u32)) {
        Err(e) => format!("could not put the taskbar's state {state} back: {e}"),
        Ok(_) if saved.is_err() => {
            format!("put the taskbar's state {state} back, not saved: {saved:?}")
        }
        Ok(_) if wait_until(TIMEOUT, || primary_work() == Some(before)) => {
            format!("put the taskbar's state {state} back (left hiding by itself)")
        }
        Ok(_) => format!(
            "put the taskbar's state {state} back, but the work area is {:?}, want {}",
            primary_work().map(rect_text),
            rect_text(before)
        ),
    };
    let _ = fs::remove_file(&marker);
    Some(outcome)
}

/// The monitor at `point`, if there is one.
pub fn monitor_info_at(point: POINT) -> Option<MONITORINFO> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `info` outlives them.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONULL);
        (!monitor.is_invalid() && GetMonitorInfoW(monitor, &mut info).as_bool()).then_some(info)
    }
}

/// What [`FrameWatch`] saw of a window at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    /// Ms since the watch started.
    pub ms: u64,
    pub frame: RECT,
    pub maximized: bool,
    pub caption: bool,
    /// Visible, not minimized, not cloaked.
    pub shown: bool,
}

impl Look {
    fn same(&self, other: &Look) -> bool {
        (self.frame, self.maximized, self.caption, self.shown)
            == (other.frame, other.maximized, other.caption, other.shown)
    }
}

impl std::fmt::Display for Look {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ms: {}{}{}{}",
            self.ms,
            rect_text(self.frame),
            if self.maximized { " maximized" } else { "" },
            if self.caption { "" } else { " no caption" },
            if self.shown { "" } else { " not shown" }
        )
    }
}

/// [`TestWindow::frame`] without the panic: `None` if DWM has none (not shown yet, or gone).
pub fn frame_of(hwnd: HWND) -> Option<RECT> {
    let mut frame = RECT::default();
    // SAFETY: plain query into a RECT that outlives it; a stale handle just fails.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut frame as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .ok()
    .map(|()| frame)
}

/// One look at `hwnd`, unless DWM has no frame for it.
fn look_at(hwnd: HWND, began: Instant) -> Option<Look> {
    let frame = frame_of(hwnd)?;
    // SAFETY: plain queries; a stale handle just answers no.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        Some(Look {
            ms: began.elapsed().as_millis() as u64,
            frame,
            maximized: IsZoomed(hwnd).as_bool(),
            caption: style & WS_CAPTION.0 == WS_CAPTION.0,
            shown: IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && !is_cloaked(hwnd),
        })
    }
}

/// Each change of the test window titled `title` (once it exists), every 2 ms on its own thread.
pub struct FrameWatch {
    stop: Arc<AtomicBool>,
    watcher: Option<JoinHandle<Vec<Look>>>,
}

impl FrameWatch {
    pub fn start(title: &str) -> FrameWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let title = title.to_owned();
        let watcher = thread::spawn(move || {
            let began = Instant::now();
            let mut looks: Vec<Look> = Vec::new();
            let mut window = None;
            while !stopped.load(Ordering::Relaxed) {
                if window.is_none() {
                    window = find_test_window(&title);
                }
                if let Some(look) = window.and_then(|hwnd| look_at(hwnd, began))
                    && looks.last().is_none_or(|last| !last.same(&look))
                {
                    looks.push(look);
                }
                thread::sleep(Duration::from_millis(2));
            }
            looks
        });
        FrameWatch {
            stop,
            watcher: Some(watcher),
        }
    }

    /// Everything it saw, in order.
    pub fn stop(mut self) -> Vec<Look> {
        self.end()
    }

    fn end(&mut self) -> Vec<Look> {
        self.stop.store(true, Ordering::Relaxed);
        self.watcher
            .take()
            .and_then(|watcher| watcher.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for FrameWatch {
    fn drop(&mut self) {
        self.end();
    }
}
