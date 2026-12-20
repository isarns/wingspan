//! What the overview shows and what its asks change, through `spaces` (a fake over `layout` until M8 lands).

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetShellWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText, IsIconic,
    IsWindowVisible, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};

use crate::anim;
use crate::arrange::{self, ScreenView, Snapshot, SpaceView, WindowFacts, WindowView};
use crate::decide::Bounds;
use crate::desktops;
use crate::expose::{self, Ask, Call};
use crate::layout::{How, Hwnd, Kind, Screen, ScreenId, SpaceId, SpacesError};
use crate::log;
use crate::motion::Rect;
use crate::overview;

// Task 11 makes this `crate::spaces` and deletes `fake`.
use fake as spaces;

/// Per screen, left to right; `app` (a lowercased exe path) keeps only that app's windows.
pub fn snapshot(app: Option<&str>, generation: u64) -> Snapshot {
    let screens = spaces::screens();
    let order = z_order();
    let place = |h: &Hwnd| order.iter().position(|x| x == h).unwrap_or(usize::MAX);
    let mut seen = Vec::new();
    let views = screens
        .iter()
        .map(|screen| {
            let list = spaces::list(&screen.id);
            let shown = spaces::shown(&screen.id);
            let shown = list.iter().position(|s| Some(s.id) == shown).unwrap_or(0);
            let spaces = list
                .into_iter()
                .map(|space| {
                    let mut hwnds = space.windows.clone();
                    hwnds.sort_by_key(place);
                    seen.extend(hwnds.iter().copied());
                    let windows = hwnds
                        .into_iter()
                        .map(view)
                        .filter(|w| app.is_none_or(|a| w.exe == a))
                        .collect();
                    SpaceView {
                        id: space.id,
                        kind: space.kind,
                        windows,
                    }
                })
                .collect();
            ScreenView {
                device: screen.id.0.clone(),
                monitor: rect(screen.monitor),
                work: rect(screen.work),
                scale: scale(screen.monitor),
                spaces,
                shown,
            }
        })
        .collect();
    APPS.with_borrow_mut(|apps| apps.retain(|h, _| seen.contains(h)));
    Snapshot {
        generation,
        screens: views,
    }
}

/// The app after `current_exe` (before it if `back`) by the z-order of each app's frontmost listed window; one whose windows are all full-screen spaces is skipped.
pub fn next_app(current_exe: &str, back: bool) -> Option<String> {
    let mut known: Vec<(Hwnd, bool)> = Vec::new();
    for screen in spaces::screens() {
        for space in spaces::list(&screen.id) {
            let full = space.kind != Kind::Normal;
            known.extend(space.windows.iter().map(|&h| (h, full)));
        }
    }
    let front_to_back = z_order().into_iter().filter_map(|h| {
        let &(_, full) = known.iter().find(|k| k.0 == h)?;
        Some((exe_of(h), full))
    });
    arrange::app_after(&front_to_back.collect::<Vec<_>>(), current_exe, back)
}

/// Logs the ask, then makes its calls of `spaces` in order, stopping at the first refused; indices are `of`'s. A restore is App windows' own.
pub fn apply(ask: &Ask, of: &Snapshot) -> Result<(), String> {
    log!("overview: {}", expose::ask_text(ask, of));
    if let Ask::Restore { hwnd } = *ask {
        return restore(hwnd);
    }
    for call in expose::calls(ask, of)? {
        run(call, of).map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}

fn run(call: Call, of: &Snapshot) -> Result<(), SpacesError> {
    match call {
        Call::Show { screen, space } => {
            if spaces::shown(&screen) == Some(space) {
                return Ok(());
            }
            spaces::show(&screen, space, How::Instant)
        }
        Call::MoveWindow {
            hwnd,
            screen,
            space,
        } => move_window(hwnd, &screen, space, of),
        Call::NewSpace { screen, with } => {
            let made = spaces::new_space(&screen)?;
            let Some(hwnd) = with else {
                return Ok(());
            };
            let moved = move_window(hwnd, &screen, made, of);
            if moved.is_err() {
                // No empty desktop left behind by a refused move.
                let list = spaces::list(&screen);
                let normal = list.iter().find(|s| s.kind == Kind::Normal && s.id != made);
                let removed = normal.map(|to| spaces::remove_space(&screen, made, to.id));
                if let Some(Err(e)) = removed {
                    log!("overview: the new desktop stays: {e:?}");
                }
            }
            moved
        }
        Call::RemoveSpace { screen, space, to } => spaces::remove_space(&screen, space, to),
        Call::MoveSpace { screen, space, to } => spaces::move_space(&screen, space, to),
        Call::LeaveFullScreen { hwnd } => spaces::leave_full_screen(hwnd, How::Instant),
    }
}

/// Un-minimized without waiting on its app, then given the foreground: the one change App windows makes itself; one restored meanwhile (say from the taskbar) keeps its state.
fn restore(hwnd: Hwnd) -> Result<(), String> {
    let h = HWND(hwnd as *mut _);
    // SAFETY: plain queries; async, so a hung app cannot hold wingspan up.
    if unsafe { IsIconic(h).as_bool() && !ShowWindowAsync(h, SW_RESTORE).as_bool() } {
        return Err(format!(
            "ShowWindowAsync: {}",
            windows::core::Error::from_win32()
        ));
    }
    if !overview::focus(h) {
        return Err("restored, but not given the foreground".to_owned());
    }
    Ok(())
}

/// Into that space; to another screen the window itself goes first, to the same place in that screen's work area.
fn move_window(
    hwnd: Hwnd,
    to: &ScreenId,
    space: SpaceId,
    of: &Snapshot,
) -> Result<(), SpacesError> {
    let from = spaces::space_of(hwnd).map(|(screen, _)| screen);
    if let Some(from) = from.filter(|from| from != to) {
        let work = |id: &ScreenId| of.screens.iter().find(|s| s.device == id.0).map(|s| s.work);
        let (Some(from_work), Some(to_work)) = (work(&from), work(to)) else {
            return Err(SpacesError::NoScreen);
        };
        // ponytail: stub move; Task 12 hands it to spaces::move_window
        let h = HWND(hwnd as *mut _);
        // SAFETY: plain query; its rect would be the iconic stub's, far off screen.
        if unsafe { IsIconic(h) }.as_bool() {
            return Err(SpacesError::Refused("minimized".into()));
        }
        let at = arrange::land_on(window_rect(h), from_work, to_work);
        let (width, height) = (at.right - at.left, at.bottom - at.top);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        // SAFETY: plain call; async, so a hung app's window cannot hold wingspan up.
        unsafe { SetWindowPos(h, None, at.left, at.top, width, height, flags) }
            .map_err(|e| SpacesError::Refused(format!("SetWindowPos: {e}")))?;
        fake::sent(hwnd, to);
    }
    spaces::move_window(hwnd, to, space)
}

thread_local! {
    /// Each window's `(app, exe)`, read once (the version resource is a file read).
    static APPS: RefCell<HashMap<Hwnd, (String, String)>> = RefCell::new(HashMap::new());
}

/// The window's `(app, exe)`, read once.
fn app_of(hwnd: Hwnd) -> (String, String) {
    APPS.with_borrow_mut(|apps| {
        apps.entry(hwnd)
            .or_insert_with(|| {
                let h = HWND(hwnd as *mut _);
                let exe = desktops::exe_path(h).unwrap_or_default().to_lowercase();
                (desktops::app_name(h), exe)
            })
            .clone()
    })
}

/// The window's app process's full path, lowercased, as [`snapshot`] filters by; empty if unknown.
pub fn exe_of(hwnd: Hwnd) -> String {
    app_of(hwnd).1
}

fn view(hwnd: Hwnd) -> WindowView {
    let h = HWND(hwnd as *mut _);
    let (app, exe) = app_of(hwnd);
    WindowView {
        hwnd,
        frame: frame(h),
        title: title(h),
        app,
        exe,
        // SAFETY: plain query.
        minimized: unsafe { IsIconic(h) }.as_bool(),
    }
}

/// The window's extended frame bounds, else its rect; never sends it a message.
pub fn frame(hwnd: HWND) -> Rect {
    anim::frame_bounds(hwnd).unwrap_or_else(|| window_rect(hwnd))
}

/// Never sends the window a message.
fn title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { InternalGetWindowText(hwnd, &mut buffer) };
    String::from_utf16_lossy(buffer.get(..len.max(0) as usize).unwrap_or_default())
}

fn window_rect(hwnd: HWND) -> Rect {
    let mut r = RECT::default();
    // SAFETY: plain query into a RECT that outlives it; a stale handle leaves it empty.
    let _ = unsafe { GetWindowRect(hwnd, &mut r) };
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn rect(b: Bounds) -> Rect {
    Rect {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}

fn bounds(r: RECT) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// DPI / 96 of the monitor; 1 if Windows does not say.
fn scale(monitor: Bounds) -> f32 {
    let centre = POINT {
        x: (monitor.left + monitor.right) / 2,
        y: (monitor.top + monitor.bottom) / 2,
    };
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: plain queries into two u32 that outlive them.
    let asked = unsafe {
        GetDpiForMonitor(
            MonitorFromPoint(centre, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut x,
            &mut y,
        )
    };
    match asked {
        Ok(()) if x > 0 => x as f32 / 96.0,
        _ => 1.0,
    }
}

/// Every top-level window, front to back.
fn z_order() -> Vec<Hwnd> {
    let mut all: Vec<Hwnd> = Vec::new();
    // SAFETY: `all` outlives the call, which runs `push_window` on this thread only.
    let _ = unsafe { EnumWindows(Some(push_window), LPARAM(&raw mut all as isize)) };
    all
}

unsafe extern "system" fn push_window(hwnd: HWND, all: LPARAM) -> BOOL {
    // SAFETY: `z_order` passes its `Vec<Hwnd>`, alive and unborrowed during the call.
    let all = unsafe { &mut *(all.0 as *mut Vec<Hwnd>) };
    all.push(hwnd.0 as isize);
    TRUE
}

/// The shown top-level windows, front to back: a cheap look for new ones, from any thread.
pub fn shown_windows() -> Vec<isize> {
    let all = z_order().into_iter();
    // SAFETY: plain query; a stale handle answers false.
    let shown = |h: &isize| unsafe { IsWindowVisible(HWND(*h as *mut _)) }.as_bool();
    all.filter(shown).collect()
}

/// `Alt+Tab` lists it; off the main thread `spaces` knows no window, so any cloaked one is not listed.
pub fn listed(hwnd: isize) -> bool {
    // SAFETY: plain query.
    let shell = unsafe { GetShellWindow() };
    arrange::listed(facts(HWND(hwnd as *mut _), &shell))
}

/// Those `Alt+Tab` lists, front to back.
fn listed_windows() -> Vec<HWND> {
    // SAFETY: plain query.
    let shell = unsafe { GetShellWindow() };
    z_order()
        .into_iter()
        .map(|h| HWND(h as *mut _))
        .filter(|&h| arrange::listed(facts(h, &shell)))
        .collect()
}

/// The shell's own classes, never listed (with `GetShellWindow`'s window).
const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

fn facts(hwnd: HWND, shell: &HWND) -> WindowFacts {
    // SAFETY: plain queries; a stale handle answers no.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let r = window_rect(hwnd);
        let class = anim::class_of(hwnd);
        WindowFacts {
            visible: IsWindowVisible(hwnd).as_bool(),
            root: GetAncestor(hwnd, GA_ROOT) == hwnd,
            own: pid == std::process::id(),
            empty: r.right <= r.left || r.bottom <= r.top,
            tool: ex & WS_EX_TOOLWINDOW.0 != 0,
            app_window: ex & WS_EX_APPWINDOW.0 != 0,
            owned: GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()),
            no_activate: ex & WS_EX_NOACTIVATE.0 != 0,
            cloaked_by_other: arrange::cloaked_by_other(
                anim::cloaked(hwnd),
                spaces::space_of(hwnd.0 as Hwnd).is_some(),
            ),
            shell: hwnd == *shell || SHELL_CLASSES.contains(&class.as_str()),
        }
    }
}

/// Attached monitors: device name, `rcMonitor`, `rcWork`, and whether it is the primary.
fn monitors() -> Vec<(Screen, bool)> {
    let mut found: Vec<(Screen, bool)> = Vec::new();
    // SAFETY: `found` outlives the call, which runs `push_monitor` on this thread only.
    let _ = unsafe {
        EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(push_monitor),
            LPARAM(&raw mut found as isize),
        )
    };
    found.sort_by_key(|(s, _)| (s.monitor.left, s.monitor.top));
    found
}

unsafe extern "system" fn push_monitor(
    monitor: HMONITOR,
    _dc: HDC,
    _clip: *mut RECT,
    found: LPARAM,
) -> BOOL {
    // SAFETY: `monitors` passes its Vec, alive and unborrowed during the call.
    let found = unsafe { &mut *(found.0 as *mut Vec<(Screen, bool)>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: an extended info struct whose size says so; it outlives the call.
    let ok = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) };
    if ok.as_bool() {
        let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
        let device = String::from_utf16_lossy(&info.szDevice[..len]);
        let screen = Screen {
            id: ScreenId(device),
            monitor: bounds(info.monitorInfo.rcMonitor),
            work: bounds(info.monitorInfo.rcWork),
        };
        // MONITORINFOF_PRIMARY.
        found.push((screen, info.monitorInfo.dwFlags & 1 != 0));
    }
    TRUE
}

/// `spaces`' functions over a `layout::Layout` that follows the real windows; it moves nothing.
#[allow(dead_code)] // The whole contract, used or not, so Task 11 swaps one line.
mod fake {
    use std::cell::RefCell;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::IsZoomed;

    use super::{bounds, listed_windows, monitors, window_rect};
    use crate::decide::Bounds;
    use crate::layout::{How, Hwnd, Kind, Layout, Screen, ScreenId, Space, SpaceId, SpacesError};

    /// How long a window the stub sent to another screen may take to get there.
    const LANDS_WITHIN: Duration = Duration::from_secs(5);

    struct Fake {
        layout: Layout,
        screens: Vec<Screen>,
        /// Windows sent to another screen and not there yet (the move is async), with where and when.
        sent: Vec<(Hwnd, ScreenId, Instant)>,
    }

    thread_local! {
        static FAKE: RefCell<Fake> = RefCell::new(Fake {
            layout: Layout::new(&[]),
            screens: Vec::new(),
            sent: Vec::new(),
        });
    }

    /// The stub moved `hwnd` to `to`: till it lands there, it is not taken back for being elsewhere.
    pub fn sent(hwnd: Hwnd, to: &ScreenId) {
        with(|f| {
            f.sent.retain(|s| s.0 != hwnd);
            f.sent.push((hwnd, to.clone(), Instant::now()));
        });
    }

    fn with<T>(f: impl FnOnce(&mut Fake) -> T) -> T {
        FAKE.with_borrow_mut(f)
    }

    /// Follows the system first: screens, new and gone windows, the full-screen seam.
    pub fn screens() -> Vec<Screen> {
        let found = monitors();
        let windows: Vec<(Hwnd, ScreenId, bool)> = listed_windows()
            .into_iter()
            .map(|h| {
                let (device, monitor) = monitor_of(h);
                let full = covers(window_rect(h), monitor)
                    // SAFETY: plain query.
                    && !unsafe { IsZoomed(h) }.as_bool();
                (h.0 as isize, ScreenId(device), full)
            })
            .collect();
        with(|f| {
            let ids: Vec<ScreenId> = found.iter().map(|(s, _)| s.id.clone()).collect();
            let primary = found.iter().find(|(_, p)| *p).or(found.first());
            if let Some((fallback, _)) = primary {
                let _ = f.layout.set_screens(&ids, &fallback.id);
            }
            f.screens = found.into_iter().map(|(s, _)| s).collect();
            let known: Vec<Hwnd> = f
                .layout
                .strips()
                .iter()
                .flat_map(|s| s.spaces.iter().flat_map(|x| x.windows.iter().copied()))
                .collect();
            for gone in known.iter().filter(|h| !windows.iter().any(|w| w.0 == **h)) {
                if f.layout.end_full_screen(*gone, true).is_err() {
                    f.layout.remove_window(*gone);
                }
            }
            let on_way = |h: &Hwnd, to: &ScreenId| windows.iter().any(|w| w.0 == *h && w.1 != *to);
            f.sent
                .retain(|(h, to, at)| at.elapsed() < LANDS_WITHIN && on_way(h, to));
            for (hwnd, screen, full) in &windows {
                match f.layout.space_of(*hwnd) {
                    None => {
                        f.layout.add_window(*hwnd, screen);
                    }
                    Some(_) if f.sent.iter().any(|s| s.0 == *hwnd) => {}
                    // Moved to another screen by hand: that screen's shown space.
                    Some((on, _)) if on != *screen => {
                        if let Some(to) = f.layout.strip(screen).map(|s| s.shown) {
                            let _ = f.layout.move_window(*hwnd, screen, to);
                        }
                    }
                    Some(_) => {}
                }
                let own = f
                    .layout
                    .space_of(*hwnd)
                    .and_then(|(s, id)| f.layout.strip(&s)?.spaces.iter().find(|x| x.id == id))
                    .is_some_and(|x| x.kind == Kind::FullScreen(*hwnd));
                if *full && !own {
                    let _ = f.layout.enter_full_screen(*hwnd);
                } else if !*full && own {
                    let _ = f.layout.end_full_screen(*hwnd, false);
                }
            }
            f.screens.clone()
        })
    }

    pub fn list(screen: &ScreenId) -> Vec<Space> {
        with(|f| f.layout.strip(screen).map(|s| s.spaces.clone())).unwrap_or_default()
    }

    pub fn shown(screen: &ScreenId) -> Option<SpaceId> {
        with(|f| f.layout.strip(screen).map(|s| s.shown))
    }

    pub fn show(screen: &ScreenId, space: SpaceId, _how: How) -> Result<(), SpacesError> {
        with(|f| f.layout.show(screen, space).map(|_| ()))
    }

    pub fn move_window(hwnd: Hwnd, screen: &ScreenId, space: SpaceId) -> Result<(), SpacesError> {
        with(|f| f.layout.move_window(hwnd, screen, space).map(|_| ()))
    }

    pub fn new_space(screen: &ScreenId) -> Result<SpaceId, SpacesError> {
        with(|f| f.layout.new_space(screen))
    }

    pub fn remove_space(screen: &ScreenId, space: SpaceId, to: SpaceId) -> Result<(), SpacesError> {
        with(|f| f.layout.remove_space(screen, space, to).map(|_| ()))
    }

    pub fn move_space(
        screen: &ScreenId,
        space: SpaceId,
        to_index: usize,
    ) -> Result<(), SpacesError> {
        with(|f| f.layout.move_space(screen, space, to_index))
    }

    /// Only the ask's log line: the stub leaves no full screen.
    pub fn leave_full_screen(_hwnd: Hwnd, _how: How) -> Result<(), SpacesError> {
        Ok(())
    }

    pub fn space_of(hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
        with(|f| f.layout.space_of(hwnd))
    }

    /// The nearest monitor's device name and `rcMonitor`.
    fn monitor_of(hwnd: HWND) -> (String, Bounds) {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: plain queries; an extended info struct whose size says so.
        let ok = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                (&raw mut info).cast(),
            )
        };
        if !ok.as_bool() {
            let none = Bounds {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            return (String::new(), none);
        }
        let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
        (
            String::from_utf16_lossy(&info.szDevice[..len]),
            bounds(info.monitorInfo.rcMonitor),
        )
    }

    /// The window's rect holds the whole monitor.
    fn covers(r: crate::motion::Rect, m: Bounds) -> bool {
        m.right > m.left
            && r.left <= m.left
            && r.top <= m.top
            && r.right >= m.right
            && r.bottom >= m.bottom
    }
}
