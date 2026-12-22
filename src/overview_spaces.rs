//! What the overview shows and what its asks change, through wingspan's own `spaces`.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetShellWindow,
    GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText,
    IsIconic, IsWindowVisible, SW_RESTORE, ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::anim;
use crate::arrange::{self, Snapshot, WindowFacts, WindowView};
use crate::decide::Bounds;
use crate::desktops;
use crate::expose::{self, Ask, Call};
use crate::log;
use crate::motion::Rect;
use crate::overview;
use crate::spaces::{self, How, Hwnd, Kind, ScreenId, SpaceId, SpacesError};

/// Per screen, left to right; `app` (a lowercased exe path) keeps only that app's windows. Each space holds the windows `Alt+Tab` lists of those `spaces` has on it, front to back.
pub fn snapshot(app: Option<&str>, generation: u64) -> Snapshot {
    let order = z_order();
    let place = |h: Hwnd| order.iter().position(|&x| x == h).unwrap_or(usize::MAX);
    // SAFETY: plain query.
    let shell = unsafe { GetShellWindow() };
    let mut seen = Vec::new();
    let mut keep = |h: Hwnd| {
        seen.push(h);
        let listed = arrange::listed(facts(HWND(h as *mut _), &shell));
        let w = listed.then(|| view(h))?;
        app.is_none_or(|a| w.exe == a).then_some(w)
    };
    let screens: Vec<_> = spaces::screens()
        .iter()
        .map(|screen| {
            let list = spaces::list(&screen.id);
            let shown = spaces::shown(&screen.id);
            let scale = scale(screen.monitor);
            arrange::screen_view(screen, &list, shown, scale, place, &mut keep)
        })
        .collect();
    APPS.with_borrow_mut(|apps| apps.retain(|h, _| seen.contains(h)));
    Snapshot {
        generation,
        screens,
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
    let front_to_back = z_order()
        .into_iter()
        .filter(|&h| listed(h))
        .filter_map(|h| {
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
        run(call).map_err(|e| format!("{e:?}"))?;
    }
    Ok(())
}

fn run(call: Call) -> Result<(), SpacesError> {
    match call {
        // The overview holds the foreground still (`spaces::hold_focus`) while it is open.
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
        } => spaces::move_window(moved_by(hwnd, &screen), &screen, space),
        Call::NewSpace { screen, with } => {
            let made = spaces::new_space(&screen)?;
            let Some(hwnd) = with else {
                return Ok(());
            };
            let moved = spaces::move_window(moved_by(hwnd, &screen), &screen, made);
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

/// [`expose::drop_moves`], asked of `spaces`.
fn moved_by(hwnd: Hwnd, to: &ScreenId) -> Hwnd {
    let Some((on, _)) = spaces::space_of(hwnd) else {
        return hwnd;
    };
    let owners: Vec<(Hwnd, ScreenId)> = spaces::listed_owners(HWND(hwnd as *mut _))
        .into_iter()
        .filter_map(|h| Some((h, spaces::space_of(h)?.0)))
        .collect();
    expose::drop_moves(hwnd, &on, to, &owners)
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

/// The screen and space `spaces` has the window on, or its root owner on.
pub fn space_of(hwnd: Hwnd) -> Option<(ScreenId, SpaceId)> {
    // SAFETY: plain query; a stale handle answers null.
    let root = unsafe { GetAncestor(HWND(hwnd as *mut _), GA_ROOTOWNER) };
    spaces::space_of(hwnd).or_else(|| spaces::space_of(root.0 as Hwnd))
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
            shell: hwnd == *shell || arrange::shell_class(&class),
        }
    }
}
