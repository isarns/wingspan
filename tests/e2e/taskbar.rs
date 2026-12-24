//! Screens and their taskbars as the user sees them: which taskbar is on top of its screen.

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetWindowLongPtrW, GetWindowRect,
    IsWindowVisible, MONITORINFOF_PRIMARY, WS_EX_TOPMOST, WindowFromPoint,
};
use windows::core::{PCWSTR, w};

use crate::windows::class_name;

/// The window of a taskbar icon's tooltip or preview.
const ICON_POPUP: &str = "Xaml_WindowedPopupClass";

/// One monitor: its device name (`\\.\DISPLAY1`), its edges and its work area.
#[derive(Debug, Clone)]
pub struct Screen {
    pub device: String,
    pub monitor: RECT,
    pub work: RECT,
}

/// Every monitor, as `EnumDisplayMonitors` lists them.
pub fn screens() -> Vec<Screen> {
    all().into_iter().map(|(screen, _)| screen).collect()
}

pub fn primary() -> Option<Screen> {
    all()
        .into_iter()
        .find_map(|(screen, primary)| primary.then_some(screen))
}

/// The monitor holding (-512, 384): the VM's second screen, left of the primary.
pub fn left() -> Option<Screen> {
    // SAFETY: plain query.
    let monitor = unsafe { MonitorFromPoint(POINT { x: -512, y: 384 }, MONITOR_DEFAULTTONULL) };
    (!monitor.is_invalid())
        .then(|| info(monitor))
        .flatten()
        .map(|(screen, _)| screen)
}

/// Each monitor, and whether it is the primary.
fn all() -> Vec<(Screen, bool)> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the Vec below, alive for the whole enumeration.
        let found = unsafe { &mut *(data.0 as *mut Vec<(Screen, bool)>) };
        found.extend(info(monitor));
        BOOL(1)
    }
    let mut found: Vec<(Screen, bool)> = Vec::new();
    // SAFETY: the callback only runs during the call, while `found` lives.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(each),
            LPARAM(&mut found as *mut Vec<(Screen, bool)> as isize),
        );
    }
    found
}

fn info(monitor: HMONITOR) -> Option<(Screen, bool)> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a MONITORINFOEXW, as its cbSize says; it outlives the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let name = &info.szDevice;
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    let screen = Screen {
        device: String::from_utf16_lossy(&name[..len]),
        monitor: info.monitorInfo.rcMonitor,
        work: info.monitorInfo.rcWork,
    };
    Some((screen, info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0))
}

/// A taskbar window and the monitor it sits on.
#[derive(Debug, Clone)]
pub struct Taskbar {
    pub hwnd: HWND,
    pub class: String,
    pub rect: RECT,
    pub device: String,
}

/// The visible `Shell_TrayWnd` or `Shell_SecondaryTrayWnd` on that monitor (one Explorer has not shown yet is none).
pub fn taskbar_on(device: &str) -> Option<Taskbar> {
    let classes = [
        (w!("Shell_TrayWnd"), "Shell_TrayWnd"),
        (w!("Shell_SecondaryTrayWnd"), "Shell_SecondaryTrayWnd"),
    ];
    for (wide, class) in classes {
        let mut after = HWND::default();
        // SAFETY: plain queries with a static class name.
        while let Ok(hwnd) = unsafe { FindWindowExW(HWND::default(), after, wide, PCWSTR::null()) }
        {
            after = hwnd;
            // SAFETY: plain query; a stale handle reads as not visible.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
                continue;
            }
            let Some(monitor) = monitor_of(hwnd) else {
                continue;
            };
            if monitor.device != device {
                continue;
            }
            let mut rect = RECT::default();
            // SAFETY: plain query; `rect` outlives the call.
            if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                continue;
            }
            return Some(Taskbar {
                hwnd,
                class: class.to_owned(),
                rect,
                device: monitor.device,
            });
        }
    }
    None
}

fn monitor_of(hwnd: HWND) -> Option<Screen> {
    // SAFETY: plain query; a stale handle gives the nearest monitor or none.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    info(monitor).map(|(screen, _)| screen)
}

/// What the user sees on top in the middle of the taskbar (clipped to its monitor) is the taskbar.
pub fn shown(t: &Taskbar) -> bool {
    // A resting pointer opens an icon's tooltip or preview, whose window may reach over the taskbar.
    on_top(t).is_some_and(|w| w == t.hwnd || (topmost(t) && class_name(w) == ICON_POPUP))
}

/// The top-level window there; none if the taskbar is off its monitor.
pub fn on_top(t: &Taskbar) -> Option<HWND> {
    let monitor = monitor_of(t.hwnd)?;
    let (m, r) = (monitor.monitor, t.rect);
    let (left, top) = (r.left.max(m.left), r.top.max(m.top));
    let (right, bottom) = (r.right.min(m.right), r.bottom.min(m.bottom));
    if left >= right || top >= bottom {
        return None;
    }
    let middle = POINT {
        x: (left + right) / 2,
        y: (top + bottom) / 2,
    };
    // SAFETY: plain queries.
    Some(unsafe { GetAncestor(WindowFromPoint(middle), GA_ROOT) })
}

pub fn topmost(t: &Taskbar) -> bool {
    // SAFETY: plain query.
    let ex = unsafe { GetWindowLongPtrW(t.hwnd, GWL_EXSTYLE) } as u32;
    ex & WS_EX_TOPMOST.0 != 0
}

/// The middle of the monitor's last pixel row.
pub fn bottom_edge(s: &Screen) -> POINT {
    POINT {
        x: (s.monitor.left + s.monitor.right) / 2,
        y: s.monitor.bottom - 1,
    }
}
