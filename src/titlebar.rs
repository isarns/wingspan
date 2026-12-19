//! The title bar in full screen: a system caption hidden above its screen, and put back.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, GetLastError, HWND, LPARAM, POINT, RECT, SetLastError, TRUE, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MapWindowPoints, MonitorFromPoint,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE,
    GUI_INMOVESIZE, GUITHREADINFO, GWL_STYLE, GetClientRect, GetGUIThreadInfo, GetWindowLongPtrW,
    GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, KillTimer, OBJID_WINDOW, SET_WINDOW_POS_FLAGS, SM_CYCAPTION,
    SW_HIDE, SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOZORDER, SetTimer, SetWindowPlacement,
    SetWindowPos, USER_TIMER_MINIMUM, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WPF_ASYNCWINDOWPLACEMENT, WS_CAPTION,
};

use crate::anim;
use crate::decide::{
    Bounds, Caption, Concealment, PLACE_SETTLE, Placing, Verdict, alone_vertically, caption_of,
    covers_most, fullscreen_window, journal_text, lowered, parse_journal, placed, recover_to,
    within_a_pixel,
};
use crate::desktops;
use crate::fill;
use crate::layout::Hwnd;
use crate::log;
use crate::motion::Rect;
use crate::settings;

/// Test hand-over (`WINGSPAN_TEST_TITLEBAR=1` only): `wParam` a window, `lParam` 1 hides, 0 releases.
pub const WM_TITLEBAR_TEST: u32 = WM_APP + 21;

/// Judges a placement once `PLACE_SETTLE` has passed with no event to do it (Ruling A).
pub const SETTLE_TIMER: usize = 21;

/// Every move of another app's window: no z-order or focus change, and never waiting on the app.
const MOVE: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(
    SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0 | SWP_ASYNCWINDOWPOS.0,
);

/// A hide: taller than the screen, past Windows' max-track clamp and the app's veto.
const HIDE: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(MOVE.0 | SWP_NOSENDCHANGING.0);

/// A put-back: the app sees the move and may adjust it, so it lands where the app accepts it.
const PUT_BACK: SET_WINDOW_POS_FLAGS = MOVE;

/// A window whose caption wingspan holds above its screen.
#[derive(Debug, Clone, Copy)]
struct Held {
    hwnd: isize,
    pid: u32,
    monitor: Bounds,
    caption: Caption,
    /// The window rect that puts the client on `monitor`.
    set: Bounds,
    /// The window rect with the caption on screen, put back on release.
    plain: Bounds,
    /// Where a later run puts it after a crash ([`Concealment::back`]).
    back: Bounds,
    placing: Placing,
    tries: u32,
    /// A location change came since the last ask (Ruling A).
    moved: bool,
}

#[derive(Default)]
struct State {
    /// wingspan's window: the settle timer's.
    window: HWND,
    /// `WINGSPAN_TEST_TITLEBAR=1`: [`on_test`] obeys.
    test: bool,
    held: Vec<Held>,
    /// Windows that fought back, left alone for the rest of that full screen (R7).
    fought: Vec<isize>,
    /// Let go by the user's move or drag; Windows may give `set` back later (Ruling L).
    watched: Vec<Concealment>,
    /// Set while any window is held or watched.
    hooks: Vec<HWINEVENTHOOK>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Puts back what a crashed run left above its screen, then reads the test flag; nothing else is set up.
pub fn start(window: HWND) {
    recover();
    let test = std::env::var_os("WINGSPAN_TEST_TITLEBAR").is_some_and(|v| v == "1");
    STATE.with_borrow_mut(|s| {
        s.window = window;
        s.test = test;
    });
    if test {
        log!("caption: test hand-over on: WINGSPAN_TEST_TITLEBAR is set");
    }
}

/// No more events and no timer; moves nothing.
pub fn stop() {
    let (window, hooks) = STATE.with_borrow_mut(|s| (s.window, std::mem::take(&mut s.hooks)));
    unhook(hooks);
    // SAFETY: wingspan's own window; a timer that is not set just fails.
    let _ = unsafe { KillTimer(window, SETTLE_TIMER) };
}

/// Places the window so its client is its screen: a system caption goes above it. Journaled first.
pub fn conceal(key: Hwnd, back: Bounds) -> Result<Caption, String> {
    let hwnd = HWND(key as *mut _);
    if let Some(held) = find(key) {
        return Ok(held.caption);
    }
    if unwatch(key) {
        after_change();
    }
    if !fill::hook_running() {
        return skip(key, "no-hook");
    }
    if desktops::runs_above(hwnd).is_some() {
        return skip(key, "above");
    }
    if !normal(hwnd) {
        return skip(key, "not-normal");
    }
    let Some(m) = measure(hwnd) else {
        return skip(key, "measure");
    };
    let caption = caption_of(m.frame, m.client, m.has_caption, m.min);
    if let Caption::System { height } = caption
        && !alone_vertically(m.monitor, height, &screens())
    {
        return skip(key, "screen-near");
    }
    if STATE.with_borrow(|s| s.fought.contains(&key)) {
        return skip(key, "fought");
    }
    let mut held = Held {
        hwnd: key,
        pid: m.pid,
        monitor: m.monitor,
        caption,
        set: fullscreen_window(m.monitor, m.window, m.client),
        plain: m.window,
        back,
        placing: Placing::Placed,
        tries: 0,
        moved: false,
    };
    let mut journal = entries();
    journal.push(entry(&held));
    if let Err(e) = write_journal(&journal) {
        log!("caption journal: {e}");
        return skip(key, "journal");
    }
    let app = desktops::app_name(hwnd);
    // Before the move, so the move's own event is seen.
    if let Err(e) = hook() {
        log!("caption: {e}");
        after_change();
        return skip(key, "no-hook");
    }
    if let Err(e) = place(hwnd, held.set, HIDE) {
        log!("caption: {e}");
        after_change();
        return skip(key, "measure");
    }
    held.placing = Placing::Asked(Instant::now());
    STATE.with_borrow_mut(|s| s.held.push(held));
    arm();
    let to = held.set;
    match caption {
        Caption::System { height } => log!(
            "caption conceal hwnd={key:#x} app={app} height={height} to={},{},{},{}",
            to.left,
            to.top,
            to.right,
            to.bottom
        ),
        Caption::Own => log!(
            "caption conceal hwnd={key:#x} app={app} own to={},{},{},{}",
            to.left,
            to.top,
            to.right,
            to.bottom
        ),
    }
    Ok(caption)
}

/// The caption back at `plain`, and the window no longer held; it may hide again (Ruling C).
pub fn release(key: Hwnd) {
    STATE.with_borrow_mut(|s| s.fought.retain(|&f| f != key));
    let watched = unwatch(key);
    let held = take(key);
    if let Some(held) = held {
        uncover(key, held.plain, "release");
    }
    if watched || held.is_some() {
        after_change();
    }
}

/// The window's rect is wingspan's to set while its caption is held.
pub fn owns_geometry(hwnd: Hwnd) -> bool {
    find(hwnd).is_some()
}

/// M8's leave: no longer managed, left where it is; it may hide again (Ruling C).
pub fn forget(key: Hwnd) {
    STATE.with_borrow_mut(|s| s.fought.retain(|&f| f != key));
    let watched = unwatch(key);
    let held = take(key).is_some();
    if held {
        log!("caption letgo hwnd={key:#x} reason=forget");
    }
    if watched || held {
        after_change();
    }
}

/// Quit: every held caption back at `plain`, and a watched one still above its screen; never waits.
pub fn release_all() {
    let (held, watched) = STATE.with_borrow_mut(|s| {
        s.fought.clear();
        (std::mem::take(&mut s.held), std::mem::take(&mut s.watched))
    });
    for h in held.iter().filter(|h| exists(h.hwnd)) {
        uncover(h.hwnd, h.plain, "quit");
    }
    for w in watched
        .iter()
        .filter(|w| reading(w.hwnd).is_some_and(|r| r.above()))
    {
        uncover(w.hwnd, w.plain, "quit");
    }
    // Also with nothing held: the journal goes, the events and the timer stop.
    after_change();
}

/// After a crash, also from another process: each journaled window left as wingspan left it goes back.
pub fn recover() {
    let path = journal_path();
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => return log!("caption journal: {e}"),
    };
    for entry in parse_journal(&text) {
        let Some(r) = reading(entry.hwnd) else {
            continue;
        };
        let Some(to) = recover_to(&entry, r.pid, r.window, r.frame_top, r.monitor_top) else {
            continue;
        };
        let key = entry.hwnd;
        match put_back(HWND(key as *mut _), to) {
            Ok(()) => log!(
                "caption recover hwnd={key:#x} to={},{},{},{}",
                to.left,
                to.top,
                to.right,
                to.bottom
            ),
            Err(e) => log!("caption recover hwnd={key:#x} failed: {e}"),
        }
    }
    if let Err(e) = fs::remove_file(&path)
        && e.kind() != io::ErrorKind::NotFound
    {
        log!("caption journal: {e}");
    }
}

/// Screens changed: a caption whose screen changed, or that got a screen above or below it, comes back.
pub fn on_display_change() {
    let all = screens();
    let keys: Vec<isize> = STATE.with_borrow(|s| s.held.iter().map(|h| h.hwnd).collect());
    let mut changed = false;
    for key in keys {
        let Some(held) = find(key) else {
            continue;
        };
        let hwnd = HWND(key as *mut _);
        let screen = anim::monitor_of(hwnd).map(bounds);
        let alone = match held.caption {
            Caption::System { height } => alone_vertically(held.monitor, height, &all),
            Caption::Own => true,
        };
        if screen == Some(held.monitor) && alone {
            // A display change restarts the count; placed again if the client moved.
            update(key, |h| {
                h.tries = 0;
                h.moved = true;
            });
            check(key);
            continue;
        }
        if let Some(held) = take(key) {
            uncover(key, display_target(&held, screen), "display");
            changed = true;
        }
    }
    if changed {
        after_change();
    }
    arm();
}

/// `WM_TITLEBAR_TEST`, obeyed only when wingspan started with `WINGSPAN_TEST_TITLEBAR=1`.
pub fn on_test(wparam: WPARAM, lparam: LPARAM) {
    if !STATE.with_borrow(|s| s.test) {
        return;
    }
    let key = wparam.0 as isize;
    match lparam.0 {
        0 => release(key),
        1 => {
            let _ = match window_rect(HWND(key as *mut _)) {
                Some(back) => conceal(key, back),
                None => skip(key, "measure"),
            };
        }
        _ => {}
    }
}

/// Judges each placement asked `PLACE_SETTLE` ago whose window moved since (Ruling A).
pub fn on_settle() {
    let now = Instant::now();
    let due: Vec<isize> = STATE.with_borrow_mut(|s| {
        s.held
            .iter_mut()
            .filter(|h| h.moved && settled(h.placing, now))
            .map(|h| {
                h.moved = false;
                h.hwnd
            })
            .collect()
    });
    for key in due {
        check(key);
    }
    arm();
}

/// Asked at least `PLACE_SETTLE` ago.
fn settled(placing: Placing, now: Instant) -> bool {
    matches!(placing, Placing::Asked(at) if now.saturating_duration_since(at) >= PLACE_SETTLE)
}

/// Runs while a placement waits to be judged, firing when the first one is due; else killed.
fn arm() {
    let now = Instant::now();
    let (window, next) = STATE.with_borrow(|s| {
        let next = s
            .held
            .iter()
            .filter_map(|h| match h.placing {
                Placing::Asked(at) => {
                    let left = at
                        .checked_add(PLACE_SETTLE)
                        .map_or(Duration::ZERO, |due| due.saturating_duration_since(now));
                    // Past due and unmoved: its app is busy, and its landing will be an event.
                    (!left.is_zero() || h.moved).then_some(left)
                }
                Placing::Placed => None,
            })
            .min();
        (s.window, next)
    });
    // SAFETY: a timer of wingspan's own window, on its thread; killing an unset one just fails.
    unsafe {
        match next {
            Some(left) => {
                let ms = u32::try_from(left.as_millis()).unwrap_or(u32::MAX);
                SetTimer(
                    window,
                    SETTLE_TIMER,
                    ms.saturating_add(1).max(USER_TIMER_MINIMUM),
                    None,
                );
            }
            None => {
                let _ = KillTimer(window, SETTLE_TIMER);
            }
        }
    }
}

/// `plain` on its own unchanged screen; else where Windows left it, its caption lowered onto its screen (Ruling K).
fn display_target(held: &Held, screen: Option<Bounds>) -> Bounds {
    if screen == Some(held.monitor) {
        return held.plain;
    }
    // A minimized or maximized window by its restore rect, so a restore lands on a screen.
    match reading(held.hwnd) {
        Some(r) if r.above() => lowered(r.window, r.monitor_top - r.frame_top),
        Some(r) => r.window,
        None => held.plain,
    }
}

/// What a put-back is judged by: a minimized or maximized window by its restore rect.
struct Reading {
    pid: u32,
    window: Bounds,
    frame_top: i32,
    monitor_top: i32,
}

impl Reading {
    /// The caption is above its screen's top.
    fn above(&self) -> bool {
        self.frame_top < self.monitor_top
    }
}

/// `None` if the window is gone or can't be read; needs no state.
fn reading(key: isize) -> Option<Reading> {
    let hwnd = HWND(key as *mut _);
    if !exists(key) {
        return None;
    }
    let mut pid = 0;
    // SAFETY: plain queries; `pid` outlives them.
    let by_placement = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool()
    };
    let (window, frame_top) = if by_placement {
        // A minimized window has no frame to read; its restore rect's top stands for it.
        let normal = restore_rect_of(hwnd)?;
        (normal, normal.top)
    } else {
        let window = window_rect(hwnd)?;
        (
            window,
            anim::frame_bounds(hwnd).map_or(window.top, |f| f.top),
        )
    };
    // For a minimized window, the screen of its restore rect.
    let monitor_top = anim::monitor_of(hwnd)?.top;
    Some(Reading {
        pid,
        window,
        frame_top,
        monitor_top,
    })
}

fn exists(key: isize) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindow(HWND(key as *mut _)) }.as_bool()
}

/// Logs why, returns it as the error.
fn skip<T>(key: isize, reason: &str) -> Result<T, String> {
    log!("caption skip hwnd={key:#x} reason={reason}");
    Err(reason.to_owned())
}

fn find(key: isize) -> Option<Held> {
    STATE.with_borrow(|s| s.held.iter().find(|h| h.hwnd == key).copied())
}

fn take(key: isize) -> Option<Held> {
    STATE.with_borrow_mut(|s| {
        let at = s.held.iter().position(|h| h.hwnd == key)?;
        Some(s.held.remove(at))
    })
}

/// No longer watched; whether it was.
fn unwatch(key: isize) -> bool {
    STATE.with_borrow_mut(|s| {
        let before = s.watched.len();
        s.watched.retain(|w| w.hwnd != key);
        s.watched.len() != before
    })
}

fn watching(key: isize) -> Option<Concealment> {
    STATE.with_borrow(|s| s.watched.iter().find(|w| w.hwnd == key).copied())
}

fn update(key: isize, change: impl FnOnce(&mut Held)) {
    STATE.with_borrow_mut(|s| {
        if let Some(held) = s.held.iter_mut().find(|h| h.hwnd == key) {
            change(held);
        }
    });
}

/// Visible, neither minimized nor maximized.
fn normal(hwnd: HWND) -> bool {
    // SAFETY: plain queries.
    unsafe {
        IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && !IsZoomed(hwnd).as_bool()
    }
}

/// What wingspan reads of a window to hide its caption; nothing is sent to the app.
struct Measured {
    window: Bounds,
    client: Bounds,
    frame: Bounds,
    has_caption: bool,
    /// `SM_CYCAPTION` at the window's DPI.
    min: i32,
    monitor: Bounds,
    pid: u32,
}

/// `None` if a rect can't be read, or the client is not inside the window.
fn measure(hwnd: HWND) -> Option<Measured> {
    let window = window_rect(hwnd)?;
    let client = client_on_screen(hwnd)?;
    let inside = client.left >= window.left
        && client.top >= window.top
        && client.right <= window.right
        && client.bottom <= window.bottom;
    if !inside {
        return None;
    }
    let frame = anim::frame_bounds(hwnd).map_or(window, bounds);
    let monitor = anim::monitor_of(hwnd).map(bounds)?;
    let mut pid = 0;
    // SAFETY: plain queries; `pid` outlives them.
    let (style, dpi) = unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            GetDpiForWindow(hwnd),
        )
    };
    let dpi = if dpi == 0 { 96 } else { dpi };
    // SAFETY: plain query.
    let min = unsafe { GetSystemMetricsForDpi(SM_CYCAPTION, dpi) };
    Some(Measured {
        window,
        client,
        frame,
        has_caption: style & WS_CAPTION.0 == WS_CAPTION.0,
        min,
        monitor,
        pid,
    })
}

fn window_rect(hwnd: HWND) -> Option<Bounds> {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    Some(from_win(rect))
}

fn client_on_screen(hwnd: HWND) -> Option<Bounds> {
    let mut client = RECT::default();
    // SAFETY: plain query; `client` outlives it.
    unsafe { GetClientRect(hwnd, &mut client) }.ok()?;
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
    // SAFETY: plain calls; `corners` outlives them. 0 is also an answer; the last error tells.
    let mapped = unsafe {
        SetLastError(WIN32_ERROR(0));
        MapWindowPoints(hwnd, HWND::default(), &mut corners) != 0 || GetLastError().0 == 0
    };
    mapped.then(|| Bounds {
        left: corners[0].x,
        top: corners[0].y,
        right: corners[1].x,
        bottom: corners[1].y,
    })
}

/// Every screen's rect.
fn screens() -> Vec<Bounds> {
    let mut found: Vec<Bounds> = Vec::new();
    // SAFETY: `found` outlives the call, which runs `add_screen` on this thread only.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(add_screen),
            LPARAM(&raw mut found as isize),
        );
    }
    found
}

unsafe extern "system" fn add_screen(
    _monitor: HMONITOR,
    _dc: HDC,
    rect: *mut RECT,
    found: LPARAM,
) -> BOOL {
    // SAFETY: `screens` passes its `Vec<Bounds>`, alive and unborrowed during the call.
    let found = unsafe { &mut *(found.0 as *mut Vec<Bounds>) };
    // SAFETY: with no device context, Windows passes the screen's rect, valid during the call.
    if let Some(rect) = unsafe { rect.as_ref() } {
        found.push(from_win(*rect));
    }
    TRUE
}

/// Destroy, hide (and show) and location changes of every window; ours are skipped.
fn hook() -> Result<(), String> {
    if STATE.with_borrow(|s| !s.hooks.is_empty()) {
        return Ok(());
    }
    let mut hooks = Vec::new();
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ] {
        // SAFETY: `on_event` is a WINEVENTPROC; out-of-context events come via our message loop.
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            let error = windows::core::Error::from_win32();
            unhook(hooks);
            return Err(format!("SetWinEventHook {first:#x}..{last:#x}: {error}"));
        }
        hooks.push(hook);
    }
    STATE.with_borrow_mut(|s| s.hooks = hooks);
    Ok(())
}

fn unhook(hooks: Vec<HWINEVENTHOOK>) {
    for hook in hooks {
        // SAFETY: a hook this thread set.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
}

/// On the main thread, from its message loop; acts only on held and watched windows.
unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let key = hwnd.0 as isize;
    if event == EVENT_OBJECT_DESTROY {
        STATE.with_borrow_mut(|s| s.fought.retain(|&f| f != key));
        if unwatch(key) {
            after_change();
        }
    }
    if event == EVENT_OBJECT_LOCATIONCHANGE
        && let Some(watched) = watching(key)
    {
        return look(hwnd, &watched);
    }
    let Some(held) = find(key) else {
        return;
    };
    match event {
        EVENT_OBJECT_DESTROY => let_go(key, "gone", None, false),
        // SAFETY: plain query. Ruling B: an app may show it again, so the caption comes back first.
        EVENT_OBJECT_HIDE => let_go(
            key,
            "gone",
            unsafe { IsWindow(hwnd) }.as_bool().then_some(held.plain),
            false,
        ),
        EVENT_OBJECT_LOCATIONCHANGE => {
            update(key, |h| h.moved = true);
            check(key);
            arm();
        }
        _ => {}
    }
}

/// A held window moved: the user's move lets go (R8); an app's undo is placed again (R7).
fn check(key: isize) {
    let Some(held) = find(key) else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    if in_move_size(hwnd) {
        return let_go(key, "drag", None, true);
    }
    // SAFETY: plain query.
    if unsafe { IsZoomed(hwnd) }.as_bool() {
        // Its restore rect becomes the caption-visible one, so a restore can't put the caption above.
        if let Some(held) = take(key) {
            uncover(key, held.plain, "maximized");
            after_change();
        }
        return;
    }
    // SAFETY: plain query.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        // Judged at its next move, not by the timer.
        return update(key, |h| h.moved = false);
    }
    let Some(window) = window_rect(hwnd) else {
        return;
    };
    let frame = anim::frame_bounds(hwnd).map_or(window, bounds);
    if !covers_most(frame, held.monitor) {
        return let_go(
            key,
            "moved",
            back_on_screen(hwnd, &held, window, frame),
            true,
        );
    }
    let Some(client) = client_on_screen(hwnd) else {
        return;
    };
    let matches = within_a_pixel(client, held.monitor);
    let (placing, verdict) = placed(held.placing, matches, held.tries, Instant::now());
    match verdict {
        Verdict::Fine | Verdict::Wait => update(key, |h| h.placing = placing),
        Verdict::Again => again(hwnd, &held),
        Verdict::GiveUp => {
            if let Some(held) = take(key) {
                uncover(key, held.plain, "fights");
                STATE.with_borrow_mut(|s| s.fought.push(key));
                after_change();
            }
        }
    }
}

/// Ruling K: a caption Windows moved with the window stays above its screen; at `plain` on its own, lowered on another.
fn back_on_screen(hwnd: HWND, held: &Held, window: Bounds, frame: Bounds) -> Option<Bounds> {
    let screen = anim::monitor_of(hwnd).map(bounds)?;
    (frame.top < screen.top).then(|| {
        if screen == held.monitor {
            held.plain
        } else {
            lowered(window, screen.top - frame.top)
        }
    })
}

/// Ruling L: Windows gave a watched window its `set` back (an un-snap, a cancelled move), so the caption comes back.
/// Only the top is matched: Windows clamps the height it gives back to the screen's max-track size.
fn look(hwnd: HWND, watched: &Concealment) {
    let Some(window) = window_rect(hwnd) else {
        return;
    };
    let frame = anim::frame_bounds(hwnd).map_or(window, bounds);
    let Some(screen) = anim::monitor_of(hwnd).map(bounds) else {
        return;
    };
    if frame.top >= screen.top || window.top.abs_diff(watched.set.top) > 1 {
        return;
    }
    unwatch(watched.hwnd);
    uncover(watched.hwnd, watched.plain, "letgo");
    after_change();
}

/// The user drags it: Windows' move loop runs on its thread for this window.
fn in_move_size(hwnd: HWND) -> bool {
    let mut gui = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `gui` outlives them.
    let read = unsafe {
        let thread = GetWindowThreadProcessId(hwnd, None);
        thread != 0 && GetGUIThreadInfo(thread, &mut gui).is_ok()
    };
    read && gui.flags.0 & GUI_INMOVESIZE.0 != 0 && gui.hwndMoveSize == hwnd
}

/// The app undid the placement: measured and placed again, journaled first.
fn again(hwnd: HWND, held: &Held) {
    let Some(m) = measure(hwnd) else {
        return;
    };
    let set = fullscreen_window(held.monitor, m.window, m.client);
    let tries = held.tries + 1;
    update(held.hwnd, |h| {
        h.set = set;
        h.tries = tries;
        h.moved = false;
    });
    // A failed write leaves the last journal, which names the same window, process and rects.
    if let Err(e) = write_journal(&entries()) {
        log!("caption journal: {e}");
    }
    if let Err(e) = place(hwnd, set, HIDE) {
        log!("caption: {e}");
    }
    update(held.hwnd, |h| h.placing = Placing::Asked(Instant::now()));
    log!("caption again hwnd={:#x} n={tries}", held.hwnd);
}

/// No longer held; a caption above its screen first comes back, the window to `to`. `watch`: Ruling L.
fn let_go(key: isize, reason: &str, to: Option<Bounds>, watch: bool) {
    let Some(held) = take(key) else {
        return;
    };
    if let Some(to) = to {
        uncover(key, to, "letgo");
    }
    if watch {
        STATE.with_borrow_mut(|s| s.watched.push(entry(&held)));
    }
    log!("caption letgo hwnd={key:#x} reason={reason}");
    after_change();
}

/// The window to `to`, its caption on screen; a minimized or maximized one through its placement.
fn uncover(key: isize, to: Bounds, reason: &str) {
    match put_back(HWND(key as *mut _), to) {
        Ok(()) => log!(
            "caption uncover hwnd={key:#x} reason={reason} to={},{},{},{}",
            to.left,
            to.top,
            to.right,
            to.bottom
        ),
        Err(e) => log!("caption uncover hwnd={key:#x} reason={reason} failed: {e}"),
    }
}

/// To `to` with the put-back flags; a minimized or maximized window through its placement.
fn put_back(hwnd: HWND, to: Bounds) -> Result<(), String> {
    // SAFETY: plain queries.
    let by_placement = unsafe { IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() };
    if by_placement {
        restore_rect(hwnd, to)
    } else {
        place(hwnd, to, PUT_BACK)
    }
}

/// The journal follows the held and watched windows; with none left, no events and no timer.
fn after_change() {
    let journal = entries();
    if let Err(e) = write_journal(&journal) {
        log!("caption journal: {e}");
    }
    if journal.is_empty() {
        let hooks = STATE.with_borrow_mut(|s| std::mem::take(&mut s.hooks));
        unhook(hooks);
    }
    arm();
}

fn place(hwnd: HWND, to: Bounds, flags: SET_WINDOW_POS_FLAGS) -> Result<(), String> {
    // SAFETY: plain call; posted to the window's thread, never waited on.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND::default(),
            to.left,
            to.top,
            to.right - to.left,
            to.bottom - to.top,
            flags,
        )
    }
    .map_err(|e| format!("SetWindowPos: {e}"))
}

/// Its restore rect becomes `to`; minimized, maximized or hidden, it stays so.
fn restore_rect(hwnd: HWND, to: Bounds) -> Result<(), String> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .map_err(|e| format!("GetWindowPlacement: {e}"))?;
    let (dx, dy) = workspace_offset();
    placement.rcNormalPosition = RECT {
        left: to.left - dx,
        top: to.top - dy,
        right: to.right - dx,
        bottom: to.bottom - dy,
    };
    // SAFETY: plain query.
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        // Hidden by its app (to the tray), it stays hidden.
        placement.showCmd = SW_HIDE.0 as u32;
    } else if placement.showCmd == SW_SHOWMINIMIZED.0 as u32 {
        // Minimized still, but not activated.
        placement.showCmd = SW_SHOWMINNOACTIVE.0 as u32;
    }
    // Posted to the window's thread: a busy or hung app never holds up wingspan.
    placement.flags |= WPF_ASYNCWINDOWPLACEMENT;
    // SAFETY: plain call; `placement` outlives it.
    unsafe { SetWindowPlacement(hwnd, &placement) }.map_err(|e| format!("SetWindowPlacement: {e}"))
}

/// Its restore rect, on screen.
fn restore_rect_of(hwnd: HWND) -> Option<Bounds> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }.ok()?;
    let (dx, dy) = workspace_offset();
    let r = placement.rcNormalPosition;
    Some(Bounds {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right + dx,
        bottom: r.bottom + dy,
    })
}

/// `WINDOWPLACEMENT` is in workspace coordinates: screen ones less the primary monitor's taskbar.
fn workspace_offset() -> (i32, i32) {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `info` outlives them.
    let found = unsafe {
        GetMonitorInfoW(
            MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
            &mut info,
        )
        .as_bool()
    };
    if !found {
        return (0, 0);
    }
    (
        info.rcWork.left - info.rcMonitor.left,
        info.rcWork.top - info.rcMonitor.top,
    )
}

/// `titlebar.journal`, beside `settings.ini`.
fn journal_path() -> PathBuf {
    settings::path().with_file_name("titlebar.journal")
}

/// Held, then watched: a restart puts back either if its caption is still above the screen.
fn entries() -> Vec<Concealment> {
    STATE.with_borrow(|s| {
        s.held
            .iter()
            .map(entry)
            .chain(s.watched.iter().copied())
            .collect()
    })
}

fn entry(held: &Held) -> Concealment {
    Concealment {
        hwnd: held.hwnd,
        pid: held.pid,
        set: held.set,
        height: match held.caption {
            Caption::System { height } => height,
            Caption::Own => 0,
        },
        plain: held.plain,
        back: held.back,
    }
}

/// The whole file through a temporary one, renamed onto it; none held removes it.
fn write_journal(journal: &[Concealment]) -> io::Result<()> {
    let path = journal_path();
    if journal.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let temporary = path.with_file_name("titlebar.journal.tmp");
    fs::write(&temporary, journal_text(journal))?;
    fs::rename(&temporary, &path)
}

fn bounds(r: Rect) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn from_win(r: RECT) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}
