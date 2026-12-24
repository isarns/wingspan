//! The title bar in full screen: a system caption hidden above its screen, shown at the top edge, and put back.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, GetLastError, HWND, LPARAM, POINT, RECT, SetLastError, TRUE, WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MapWindowPoints, MonitorFromRect,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::{STATE_SYSTEM_INVISIBLE, STATE_SYSTEM_OFFSCREEN};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, GetWindowDpiAwarenessContext,
    MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_MENUEND,
    EVENT_SYSTEM_MENUPOPUPEND, EVENT_SYSTEM_MENUSTART, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE,
    GUI_SYSTEMMENUMODE, GWL_STYLE, GetClientRect, GetScrollBarInfo, GetSystemMetrics,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, KillTimer, MINMAXINFO, OBJECT_IDENTIFIER, OBJID_HSCROLL,
    OBJID_MENU, OBJID_SYSMENU, OBJID_VSCROLL, OBJID_WINDOW, SCROLLBARINFO, SET_WINDOW_POS_FLAGS,
    SIZE_RESTORED, SM_CXMINTRACK, SM_CYCAPTION, SM_CYMINTRACK, SMTO_ABORTIFHUNG, SW_HIDE,
    SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOOWNERZORDER, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SendMessageTimeoutW, SetTimer,
    SetWindowPlacement, SetWindowPos, USER_TIMER_MINIMUM, WINDOWPLACEMENT, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_GETMINMAXINFO, WM_SIZE, WPF_ASYNCWINDOWPLACEMENT, WS_CAPTION,
};

use crate::anim;
use crate::decide::{
    Bar, Bounds, Caption, Concealment, Hover, PLACE_SETTLE, Placing, Pointer, SLIDE, Verdict,
    alone_vertically, bar, bottom_short, caption_of, changing_screen, contains, covers, frame_in,
    fullscreen_window, hover, journal_text, lowered, meets, moved_off, parse_journal, placed,
    recover_to, slide_offset, top_edge, with_scroll_bars, within_a_pixel,
};
use crate::desktops;
use crate::fill;
use crate::layout::Hwnd;
use crate::log;
use crate::motion::Rect;
use crate::settings;
use crate::watch;
use crate::zones;

/// Reads the pointer and moves the slides, while a show or hide is pending.
pub const TITLEBAR_TIMER: usize = 20;

/// Judges a placement once `PLACE_SETTLE` has passed with no event to do it (Ruling A).
pub const SETTLE_TIMER: usize = 21;

/// How the window class of a WPF app starts.
const WPF_CLASS: &str = "HwndWrapper[";

/// How long a WPF app gets to answer, in ms.
const WPF_MS: u32 = 5000;

/// How often [`TITLEBAR_TIMER`] fires, in ms.
const TICK: u32 = 15;

/// Every move of another app's window: no z-order or focus change, and never waiting on the app.
const MOVE: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(
    SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_NOOWNERZORDER.0 | SWP_ASYNCWINDOWPOS.0,
);

/// A hide: taller than the screen, past Windows' max-track clamp and the app's veto.
const HIDE: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(MOVE.0 | SWP_NOSENDCHANGING.0);

/// A put-back: the app sees the move and may adjust it, so it lands where the app accepts it.
const PUT_BACK: SET_WINDOW_POS_FLAGS = MOVE;

/// A slide step: the top only, so the app does not lay out again.
const STEP: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(HIDE.0 | SWP_NOSIZE.0);

/// The bottom pixel (Ruling M): the size only, so it composes with any slide step.
const RESIZE: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(HIDE.0 | SWP_NOMOVE.0);

/// A window whose caption wingspan holds above its screen.
#[derive(Debug, Clone, Copy)]
struct Held {
    hwnd: isize,
    pid: u32,
    monitor: Bounds,
    /// The window's scaling when it was last placed ([`changing_screen`]).
    dpi: u32,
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
    /// Where its bar is in the show/hide cycle; a system caption's only.
    hover: Hover,
    slide: Option<Slide>,
    /// The client's bottom a pixel short, so Explorer shows that screen's taskbar (Ruling M).
    uncovered: bool,
    /// Its own menu bar or system menu is open (Ruling R): `EVENT_SYSTEM_MENUSTART` said so.
    own_menu: bool,
    /// Seen minimized: no zone, and its restore is placed again (I2).
    iconic: bool,
    /// Since when it is off its screen, not dragged: only an app's moment till [`watch::RESTORE_SETTLE`] is over.
    off: Option<Instant>,
}

/// The bar sliding down or up: one top-only move at a time, each once the last has landed.
#[derive(Debug, Clone, Copy)]
struct Slide {
    bar: Bar,
    from: i32,
    to: i32,
    start: Instant,
    /// `SLIDE`, or nothing when animation is off: what the log says (Ruling D).
    planned: Duration,
    /// The top last asked for, or `from`.
    asked: i32,
    /// When the last move was asked, or the slide began.
    posted: Instant,
    steps: u32,
}

#[derive(Default)]
struct State {
    /// wingspan's window: the settle timer's.
    window: HWND,
    held: Vec<Held>,
    /// Windows that fought back, left alone for the rest of that full screen (R7).
    fought: Vec<isize>,
    /// Let go by the user's move or drag; Windows may give `set` back later (Ruling L).
    watched: Vec<Concealment>,
    /// Set while any window is held or watched.
    hooks: Vec<HWINEVENTHOOK>,
    /// [`TITLEBAR_TIMER`] runs.
    ticking: bool,
    /// The published zones: per screen, the window whose bar it shows and the strip.
    zoned: Vec<(isize, Bounds)>,
    /// The hold let go at a move loop's first move, judged again when the loop ends (minor 5, Ruling AF).
    moving: Option<Held>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Puts back what a crashed run left above its screen, before M8 maximizes its full screens back; nothing else is set up.
pub fn start(window: HWND) {
    recover();
    zones::set_target(window);
    STATE.with_borrow_mut(|s| s.window = window);
}

/// No more events, zones or timers; moves nothing.
pub fn stop() {
    let (window, hooks) = STATE.with_borrow_mut(|s| {
        s.ticking = false;
        s.zoned.clear();
        (s.window, std::mem::take(&mut s.hooks))
    });
    unhook(hooks);
    zones::set(zones::TITLEBAR, &[]);
    // SAFETY: wingspan's own window; a timer that is not set just fails.
    unsafe {
        let _ = KillTimer(window, SETTLE_TIMER);
        let _ = KillTimer(window, TITLEBAR_TIMER);
    }
}

/// Whether [`conceal`] will take a system caption off the screen, asked while the window is still maximized.
pub fn will_hide(hwnd: HWND) -> bool {
    let key = hwnd.0 as isize;
    fill::hook_running()
        && desktops::runs_above(hwnd).is_none()
        && !STATE.with_borrow(|s| s.fought.contains(&key))
        && measure(hwnd).is_some_and(|m| {
            // Maximized, its top border is off the screen: less of it is seen than `SM_CYCAPTION` may say.
            match caption_of(m.frame, m.client, m.has_caption, m.min / 2) {
                Caption::System { height } => alone_vertically(m.monitor, height, &screens()),
                Caption::Own => false,
            }
        })
}

/// Places the window so its client is its screen (a system caption goes above it), journaled first; `back` as M8's, in workspace coordinates.
pub fn conceal(key: Hwnd, back: Bounds) -> Result<Caption, String> {
    let hwnd = HWND(key as *mut _);
    if let Some(held) = find(key) {
        return Ok(held.caption);
    }
    STATE.with_borrow_mut(|s| s.moving.take_if(|m| m.hwnd == key));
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
        dpi: m.dpi,
        caption,
        set: fullscreen_window(m.monitor, m.window, m.client),
        plain: m.window,
        back: fill::to_screen(back),
        placing: Placing::Placed,
        tries: 0,
        moved: false,
        hover: Hover::Hidden,
        slide: None,
        uncovered: false,
        own_menu: false,
        iconic: false,
        off: None,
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
    // Review Focus 4: a pointer already resting at the top edge starts the tick.
    publish();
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

/// Ruling M: the client's bottom a pixel short (`on`), so Explorer shows that screen's taskbar; false if not held.
pub fn uncover_bottom(key: Hwnd, on: bool) -> bool {
    let Some(held) = find(key) else {
        // Let go for a move loop: held again as asked last.
        STATE.with_borrow_mut(|s| {
            if let Some(m) = s.moving.as_mut().filter(|m| m.hwnd == key) {
                m.uncovered = on;
            }
        });
        return false;
    };
    if held.uncovered == on {
        return true;
    }
    update(key, |h| {
        h.uncovered = on;
        h.placing = Placing::Asked(Instant::now());
        h.moved = false;
    });
    // A failed write leaves the last journal: the same window, a pixel off, still recovered.
    if let Err(e) = write_journal(&entries()) {
        log!("caption journal: {e}");
    }
    let to = find(key).map_or(held.set, |h| target(&h));
    if let Err(e) = place(HWND(key as *mut _), to, RESIZE) {
        log!("caption: {e}");
    }
    arm();
    log!(
        "caption bottom hwnd={key:#x} on={} to={},{},{},{}",
        u8::from(on),
        to.left,
        to.top,
        to.right,
        to.bottom
    );
    true
}

/// The window's rect is wingspan's to set while its caption is held, unless the user moved it off or drags it (Ruling AC).
pub fn owns_geometry(hwnd: Hwnd) -> bool {
    let window = HWND(hwnd as *mut _);
    find(hwnd).is_some_and(|held| moved_by_user(window, &held, place_of(window)).is_none())
}

/// M8's leave: the hold ends where the window is, for M8 to put back; a user's move is let go as `check` would (Ruling AC).
pub fn forget(key: Hwnd) {
    STATE.with_borrow_mut(|s| {
        s.fought.retain(|&f| f != key);
        s.moving.take_if(|m| m.hwnd == key);
    });
    let Some(held) = find(key) else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    // M8's hook saw the move first: let go and watched, the same in either order.
    if let Some((reason, to)) = moved_by_user(hwnd, &held, place_of(hwnd)) {
        let_go(key, reason, to, true);
        // M8 left: the loop's end is no longer the hold's to judge.
        STATE.with_borrow_mut(|s| {
            s.moving.take_if(|m| m.hwnd == key);
        });
        return;
    }
    take(key);
    // SAFETY: plain query. Ruling B: M8 moves no hidden window (closed to it), so its caption comes back first.
    if exists(key) && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        uncover(key, held.plain, "letgo");
    }
    log!("caption letgo hwnd={key:#x} reason=forget");
    after_change();
}

/// Quit: every held caption back at `plain`, and a watched one still above its screen; never waits.
pub fn release_all() {
    let (held, watched) = STATE.with_borrow_mut(|s| {
        s.fought.clear();
        s.moving = None;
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
    // Ruling AD: a live run's journal is its own, never recovered.
    if STATE.with_borrow(|s| !s.held.is_empty() || !s.watched.is_empty()) {
        return;
    }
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

/// Screens changed: a caption whose screen or scaling changed, or that got a screen above or below it, comes back.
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
        // SAFETY: plain query; 0 for a stale handle.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let rescaled = dpi != 0 && dpi != held.dpi;
        if screen == Some(held.monitor) && alone && !rescaled {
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

/// A zone crossing, or the last button let go: the tick reads the pointer itself.
pub fn on_zone(wparam: WPARAM, _lparam: LPARAM) {
    if wparam.0 >> 8 == usize::from(zones::TITLEBAR) {
        start_tick();
    }
}

/// Each zoned window's bar follows the pointer, each slide moves a step; stops once nothing is pending.
pub fn on_timer() {
    let now = Instant::now();
    // The hook's point while fresh (a crossing it posts arrives before the cursor moves), else the cursor.
    let cursor = zones::pointer();
    zones::unstick();
    let zoned = STATE.with_borrow(|s| s.zoned.clone());
    let mut changed = false;
    for (key, zone) in zoned {
        let Some(held) = find(key) else {
            continue;
        };
        let hwnd = HWND(key as *mut _);
        let gui = fill::gui_info(hwnd);
        let flags = gui.map_or(0, |g| g.flags.0);
        let any_menu = flags & (GUI_INMENUMODE.0 | GUI_POPUPMENUMODE.0 | GUI_SYSTEMMENUMODE.0) != 0;
        if held.own_menu && !any_menu {
            // A missed MENUEND.
            update(key, |h| h.own_menu = false);
        }
        // Ruling R: its menu bar or system menu shows the bar; any menu only keeps it.
        let own_menu = gui.is_some_and(|g| g.hwndMenuOwner == hwnd)
            && (flags & GUI_SYSTEMMENUMODE.0 != 0
                || held.own_menu && flags & GUI_INMENUMODE.0 != 0);
        let pointer = Pointer {
            inside: cursor.is_some_and(|p| contains(zone, p.x, p.y)),
            pressed: zones::pressed() || flags & GUI_INMOVESIZE.0 != 0,
            menu: own_menu || bar_down(&held) && any_menu,
        };
        let (next, motion) = hover(held.hover, pointer, now);
        if next != held.hover {
            changed = true;
            update(key, |h| h.hover = next);
        }
        if let Some(motion) = motion {
            begin(key, motion, now);
        }
    }
    let sliding: Vec<isize> = STATE.with_borrow(|s| {
        s.held
            .iter()
            .filter(|h| h.slide.is_some())
            .map(|h| h.hwnd)
            .collect()
    });
    for key in sliding {
        step(key, now);
    }
    if changed {
        publish();
    }
    keep_ticking();
}

/// Judges each placement asked `PLACE_SETTLE` ago whose window moved since (Ruling A), and each window still off its screen.
pub fn on_settle() {
    let now = Instant::now();
    let due: Vec<isize> = STATE.with_borrow_mut(|s| {
        s.held
            .iter_mut()
            // A sliding window is judged once its slide ends.
            .filter(|h| {
                h.off.is_some_and(|at| off_left(at, now).is_zero())
                    || h.slide.is_none() && h.moved && settled(h.placing, now)
            })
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

/// How much of [`watch::RESTORE_SETTLE`] a window off its screen since `at` still has to come back.
fn off_left(at: Instant, now: Instant) -> Duration {
    watch::RESTORE_SETTLE.saturating_sub(now.saturating_duration_since(at))
}

/// Runs while a placement or a window off its screen waits to be judged, firing when the first one is due; else killed.
fn arm() {
    let now = Instant::now();
    let (window, next) = STATE.with_borrow(|s| {
        let next = s
            .held
            .iter()
            .filter(|h| h.slide.is_none())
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
            .chain(s.held.iter().filter_map(|h| Some(off_left(h.off?, now))))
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
    dpi: u32,
    pid: u32,
}

/// Where a window is, all read at one moment.
#[derive(Clone, Copy)]
struct Place {
    window: Bounds,
    /// With the scroll bars of the window's own frame.
    client: Bounds,
    frame: Bounds,
    monitor: Bounds,
}

/// `None` if a rect can't be read, the window kept moving, or it stands on no screen, as a minimized one does till its restore is through: that move's event comes later.
fn place_of(hwnd: HWND) -> Option<Place> {
    let place = (0..3).find_map(|_| {
        let window = window_rect(hwnd)?;
        let client = with_scroll_bars(
            window,
            client_on_screen(hwnd)?,
            scroll_bar(hwnd, OBJID_VSCROLL),
            scroll_bar(hwnd, OBJID_HSCROLL),
        );
        let frame = frame_in(window, anim::frame_bounds(hwnd).map(bounds));
        let monitor = anim::monitor_of(hwnd).map(bounds)?;
        (window_rect(hwnd)? == window).then_some(Place {
            window,
            client,
            frame,
            monitor,
        })
    });
    place.filter(|p| meets(p.frame, p.monitor))
}

/// The scaling of the screen at `monitor`; 0 if Windows does not say.
fn dpi_of(monitor: Bounds) -> u32 {
    let rect = to_win(monitor);
    let (mut x, mut y) = (0, 0);
    // SAFETY: plain queries; the rect and both numbers outlive them.
    let asked = unsafe {
        let screen = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &mut x, &mut y)
    };
    if asked.is_ok() { x } else { 0 }
}

/// `None` if a rect can't be read, or the client is not inside the window.
fn measure(hwnd: HWND) -> Option<Measured> {
    let Place {
        window,
        client,
        frame,
        monitor,
    } = place_of(hwnd)?;
    let inside = client.left >= window.left
        && client.top >= window.top
        && client.right <= window.right
        && client.bottom <= window.bottom;
    if !inside {
        return None;
    }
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
        dpi,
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

/// That scroll bar of the window's own frame shows; Windows answers, not the app.
fn scroll_bar(hwnd: HWND, which: OBJECT_IDENTIFIER) -> bool {
    let mut bar = SCROLLBARINFO {
        cbSize: size_of::<SCROLLBARINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `bar` outlives it.
    let read = unsafe { GetScrollBarInfo(hwnd, which, &mut bar) }.is_ok();
    // Not its rect: that is off for a window at another scaling than the primary screen's.
    read && bar.rgstate[0] & (STATE_SYSTEM_INVISIBLE.0 | STATE_SYSTEM_OFFSCREEN.0) == 0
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

/// Destroy, hide (and show), location, menu, move-loop and cloak changes of every window; ours are skipped.
fn hook() -> Result<(), String> {
    if STATE.with_borrow(|s| !s.hooks.is_empty()) {
        return Ok(());
    }
    let mut hooks = Vec::new();
    for (first, last) in [
        (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        (EVENT_SYSTEM_MENUSTART, EVENT_SYSTEM_MENUPOPUPEND),
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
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
    thread: u32,
    _time: u32,
) {
    if (EVENT_SYSTEM_MENUSTART..=EVENT_SYSTEM_MENUPOPUPEND).contains(&event) {
        return on_menu(event, hwnd, object, thread);
    }
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let key = hwnd.0 as isize;
    if event == EVENT_OBJECT_DESTROY {
        STATE.with_borrow_mut(|s| {
            s.fought.retain(|&f| f != key);
            s.moving.take_if(|m| m.hwnd == key);
        });
        if unwatch(key) {
            after_change();
        }
    }
    if event == EVENT_SYSTEM_MOVESIZEEND {
        return move_ended(hwnd);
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
        // Another space: no zone, and a bar on screen goes straight back up.
        EVENT_OBJECT_CLOAKED | EVENT_OBJECT_UNCLOAKED => {
            publish();
            keep_ticking();
        }
        _ => {}
    }
}

/// A menu of a zoned window's thread opened or closed: the tick shows, keeps or hides its bar.
fn on_menu(event: u32, hwnd: HWND, object: i32, thread: u32) {
    let key = hwnd.0 as isize;
    // Ruling R: a menu bar or system menu says OBJID_MENU or OBJID_SYSMENU; a context menu OBJID_WINDOW.
    match event {
        EVENT_SYSTEM_MENUSTART if object == OBJID_MENU.0 || object == OBJID_SYSMENU.0 => {
            update(key, |h| h.own_menu = true);
        }
        EVENT_SYSTEM_MENUEND => update(key, |h| h.own_menu = false),
        _ => {}
    }
    let zoned = STATE.with_borrow(|s| s.zoned.clone());
    let ours = zoned.iter().any(|&(k, _)| {
        // SAFETY: plain query.
        k == key || unsafe { GetWindowThreadProcessId(HWND(k as *mut _), None) } == thread
    });
    if ours {
        start_tick();
    }
}

/// The bar is on screen: shown, or about to hide (Ruling F).
fn bar_down(h: &Held) -> bool {
    matches!(h.hover, Hover::Shown | Hover::Leaving(_))
}

fn height_of(h: &Held) -> i32 {
    match h.caption {
        Caption::System { height } => height,
        Caption::Own => 0,
    }
}

/// The window rect wanted now: `set`, lowered while the bar is down, a pixel short while uncovered.
fn target(h: &Held) -> Bounds {
    let set = bottom_short(h.set, h.uncovered);
    if bar_down(h) {
        lowered(set, height_of(h))
    } else {
        set
    }
}

/// The client wanted now (Rulings F and M).
fn wanted_client(h: &Held) -> Bounds {
    let client = bottom_short(h.monitor, h.uncovered);
    if bar_down(h) {
        lowered(client, height_of(h))
    } else {
        client
    }
}

/// Per screen, the last held window on screen, a system caption, gets a zone; any other bar goes straight up.
fn publish() {
    let held = STATE.with_borrow(|s| s.held.clone());
    let mut taken: Vec<Bounds> = Vec::new();
    let mut picked: Vec<Held> = Vec::new();
    for h in held.iter().rev() {
        if taken.contains(&h.monitor) || !on_screen(HWND(h.hwnd as *mut _)) {
            continue;
        }
        taken.push(h.monitor);
        if matches!(h.caption, Caption::System { .. }) {
            picked.push(*h);
        }
    }
    for h in &held {
        if !picked.iter().any(|p| p.hwnd == h.hwnd) {
            straight_up(h.hwnd);
        }
    }
    let zoned: Vec<(isize, Bounds)> = picked
        .iter()
        .map(|h| {
            let zone = if bar_down(h) {
                bar(h.monitor, height_of(h))
            } else {
                top_edge(h.monitor)
            };
            (h.hwnd, zone)
        })
        .collect();
    if STATE.with_borrow(|s| s.zoned == zoned) {
        return;
    }
    let rects: Vec<Bounds> = zoned.iter().map(|&(_, zone)| zone).collect();
    STATE.with_borrow_mut(|s| s.zoned = zoned);
    zones::set(zones::TITLEBAR, &rects);
    // A move the hook saw before the zones were set crossed nothing: one tick reads the pointer.
    start_tick();
}

/// Neither cloaked (another space), minimized nor hidden.
fn on_screen(hwnd: HWND) -> bool {
    // SAFETY: plain queries.
    let shown = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
    shown && !anim::cloaked(hwnd)
}

/// Hidden at once, no slide; a bar on screen or on its way goes back to `set`, a minimized one's by its restore rect.
fn straight_up(key: isize) {
    let Some(held) = find(key) else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    // SAFETY: plain query.
    let iconic = unsafe { IsIconic(hwnd) }.as_bool();
    let moving = bar_down(&held) || held.slide.is_some();
    update(key, |h| {
        h.hover = Hover::Hidden;
        h.slide = None;
        h.own_menu = false;
        h.iconic |= iconic;
    });
    if !moving {
        return;
    }
    let Some(held) = find(key) else {
        return;
    };
    if iconic {
        // I2: its restore comes back hidden, not as a fight.
        if let Err(e) = restore_rect(hwnd, target(&held)) {
            log!("caption: {e}");
        }
        return;
    }
    place_again(key);
}

/// To the rect wanted now with the hide flags, not counted as a try: wingspan's own change or the user's.
fn place_again(key: isize) {
    let Some(held) = find(key) else {
        return;
    };
    if let Err(e) = place(HWND(key as *mut _), target(&held), HIDE) {
        log!("caption: {e}");
    }
    update(key, |h| {
        h.placing = Placing::Asked(Instant::now());
        h.moved = false;
    });
    arm();
}

/// A slide toward the bar's end; one under way turns around from the top it last asked for.
fn begin(key: isize, motion: Bar, now: Instant) {
    let Some(held) = find(key) else {
        return;
    };
    let height = height_of(&held);
    let (from, to) = match motion {
        Bar::Reveal => (held.set.top, held.set.top + height),
        Bar::Conceal => (held.set.top + height, held.set.top),
    };
    let planned = if watch::animates() && anim::windows_animates().effects {
        SLIDE
    } else {
        Duration::ZERO
    };
    let slide = match held.slide {
        Some(old) => Slide {
            bar: motion,
            from: old.asked,
            to,
            start: now,
            planned,
            steps: 0,
            ..old
        },
        // Not there yet (a hide still landing): the first step waits for it.
        None => Slide {
            bar: motion,
            from,
            to,
            start: now,
            planned,
            asked: from,
            posted: now,
            steps: 0,
        },
    };
    update(key, |h| h.slide = Some(slide));
}

/// The next step once the last landed; the end once the last is asked and the time is up.
fn step(key: isize, now: Instant) {
    let Some(held) = find(key) else {
        return;
    };
    let Some(mut slide) = held.slide else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    // SAFETY: plain query.
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return check(key);
    }
    if held.off.is_some() {
        // Perhaps snapped just now: no step moves it.
        return;
    }
    let Some(top) = window_rect(hwnd).map(|r| r.top) else {
        return;
    };
    // Within a pixel: DPI rounding.
    if top.abs_diff(slide.asked) > 1 {
        // Not landed in time (a hung app, or one that moved itself): asked for the end rect, judged as any placement.
        if now.saturating_duration_since(slide.posted) >= PLACE_SETTLE {
            update(key, |h| h.slide = None);
            // Ruling T: a hung app that wakes lands there, not on a step judged as a fight.
            place_again(key);
        }
        return;
    }
    let elapsed = now.saturating_duration_since(slide.start);
    let want = if slide.planned.is_zero() {
        slide.to
    } else {
        slide.from + slide_offset(slide.to - slide.from, elapsed)
    };
    if want != slide.asked {
        let to = lowered(held.set, want - held.set.top);
        if let Err(e) = place(hwnd, to, STEP) {
            log!("caption: {e}");
            return;
        }
        slide.asked = want;
        slide.posted = now;
        slide.steps += 1;
        // A location change from here on is this step's or someone else's.
        update(key, |h| h.moved = false);
    }
    if elapsed < slide.planned || slide.asked != slide.to {
        return update(key, |h| h.slide = Some(slide));
    }
    // Ruling A: a last step still on its way is judged by its landing's event, so a slow app is no fighter.
    let landed = top.abs_diff(slide.asked) <= 1;
    update(key, |h| {
        h.slide = None;
        h.placing = Placing::Asked(now);
        h.moved = landed;
    });
    let what = match slide.bar {
        Bar::Reveal => "reveal",
        Bar::Conceal => "hide",
    };
    log!(
        "caption {what} hwnd={key:#x} slide_ms={} steps={}",
        slide.planned.as_millis(),
        slide.steps
    );
    // Judged now if it landed, else by its landing's event (a mismatch once settled).
    check(key);
    arm();
}

/// Starts [`TITLEBAR_TIMER`] if it is not running.
fn start_tick() {
    let (window, ticking) = STATE.with_borrow(|s| (s.window, s.ticking));
    if ticking {
        return;
    }
    // SAFETY: a timer of wingspan's own window, on its thread.
    let set = unsafe { SetTimer(window, TITLEBAR_TIMER, TICK, None) } != 0;
    if set {
        STATE.with_borrow_mut(|s| s.ticking = true);
    } else {
        log!("caption: SetTimer: {}", windows::core::Error::from_win32());
    }
}

/// Killed once no window is waiting, leaving or sliding.
fn keep_ticking() {
    let (window, stop) = STATE.with_borrow_mut(|s| {
        let pending = s
            .held
            .iter()
            .any(|h| h.slide.is_some() || matches!(h.hover, Hover::Waiting(_) | Hover::Leaving(_)));
        let stop = s.ticking && !pending;
        if stop {
            s.ticking = false;
        }
        (s.window, stop)
    });
    if stop {
        // SAFETY: a timer of wingspan's own window, on its thread.
        let _ = unsafe { KillTimer(window, TITLEBAR_TIMER) };
    }
}

/// A held window moved: the user's move lets go (R8); an app's undo is placed again (R7).
fn check(key: isize) {
    let Some(held) = find(key) else {
        return;
    };
    let hwnd = HWND(key as *mut _);
    let now = place_of(hwnd);
    if let Some((reason, to)) = moved_by_user(hwnd, &held, now) {
        let now = Instant::now();
        let since = held.off.unwrap_or(now);
        // An app that shrinks for a moment comes back: looked at again by the timer, as M8 does.
        if reason == "moved" && !off_left(since, now).is_zero() {
            return update(key, |h| h.off = Some(since));
        }
        return let_go(key, reason, to, true);
    }
    update(key, |h| h.off = None);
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
        // I2: no bar and no zone while minimized.
        if !held.iconic || bar_down(&held) || held.slide.is_some() {
            straight_up(key);
            publish();
            keep_ticking();
        }
        // Judged at its next move, not by the timer.
        return update(key, |h| h.moved = false);
    }
    // Its own steps land one by one: judged once the slide ends.
    if held.slide.is_some() {
        return;
    }
    let Some(Place { client, .. }) = now else {
        return;
    };
    let matches = within_a_pixel(client, wanted_client(&held));
    // SAFETY: plain query.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    // Judged at its next move: Windows rescales it on its way to another screen.
    if !matches && changing_screen(held.dpi, dpi, dpi_of(held.monitor)) {
        return update(key, |h| h.moved = false);
    }
    if held.iconic {
        // Restored: its zone back; the user's restore, so placed again if needed, not counted (I2).
        update(key, |h| h.iconic = false);
        publish();
        if !matches {
            return place_again(key);
        }
    }
    let (placing, verdict) = placed(held.placing, matches, held.tries, Instant::now());
    let landed = verdict == Verdict::Fine && held.placing != Placing::Placed;
    if landed && height_of(&held) > 0 && desktops::class_name(hwnd).starts_with(WPF_CLASS) {
        show_whole(key);
    }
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

/// A WPF window lays its content out no taller than Windows' largest window, which a hidden caption goes past: told of a larger one, then to lay out again.
fn show_whole(key: isize) {
    // On a thread of its own: a busy app never holds up wingspan.
    let told = thread::Builder::new()
        .name("wpf layout".to_owned())
        .spawn(move || {
            let hwnd = HWND(key as *mut _);
            let large = POINT {
                x: i16::MAX.into(),
                y: i16::MAX.into(),
            };
            // SAFETY: the window's own awareness, for this thread only; plain queries.
            let min = unsafe {
                SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(hwnd));
                POINT {
                    x: GetSystemMetrics(SM_CXMINTRACK),
                    y: GetSystemMetrics(SM_CYMINTRACK),
                }
            };
            let mut info = MINMAXINFO {
                ptMaxSize: large,
                ptMinTrackSize: min,
                ptMaxTrackSize: large,
                ..Default::default()
            };
            let send = |message, wparam, lparam| {
                // SAFETY: `info` outlives the call, and Windows copies it across processes for its message.
                unsafe {
                    SendMessageTimeoutW(
                        hwnd,
                        message,
                        WPARAM(wparam),
                        LPARAM(lparam),
                        SMTO_ABORTIFHUNG,
                        WPF_MS,
                        None,
                    )
                }
                .0 != 0
            };
            let heard = send(WM_GETMINMAXINFO, 0, &raw mut info as isize);
            let mut client = RECT::default();
            // SAFETY: plain queries; `client` outlives them.
            let normal = unsafe {
                GetClientRect(hwnd, &mut client).is_ok()
                    && !IsZoomed(hwnd).as_bool()
                    && !IsIconic(hwnd).as_bool()
            };
            let size = (client.bottom << 16 | client.right) as isize;
            let laid = heard && normal && send(WM_SIZE, SIZE_RESTORED as usize, size);
            log!("caption whole hwnd={key:#x} laid_out={laid}");
        });
    if let Err(e) = told {
        log!("caption: no thread for a WPF window: {e}");
    }
}

/// The user drags it (R8), or moved it off its screen (a snap, another screen): the let-go's reason and rect.
fn moved_by_user(
    hwnd: HWND,
    held: &Held,
    now: Option<Place>,
) -> Option<(&'static str, Option<Bounds>)> {
    if fill::in_move_size(hwnd) {
        return Some(("drag", None));
    }
    // SAFETY: plain queries. A minimized or maximized window is judged by `check`, not here.
    if unsafe { IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() } {
        return None;
    }
    let now = now?;
    moved_off(now.frame, held.monitor, fill::screen_of(hwnd))
        .then(|| ("moved", back_on_screen(now)))
}

/// The move loop ended: a frame still over its screen (M8's `covers`, ±1 px) was no move, so it is held again; a watched one gets its `look`.
fn move_ended(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let kept = STATE.with_borrow_mut(|s| s.moving.take_if(|m| m.hwnd == key));
    if let Some(held) = kept
        && place_of(hwnd).is_some_and(|now| covers(now.frame, held.monitor))
    {
        return hold_again(held);
    }
    if let Some(watched) = watching(key) {
        look(hwnd, &watched);
    }
}

/// Minor 5, Ruling AF: M8 keeps it full screen, so the hold comes back as it was, the window put back at `target`.
fn hold_again(held: Held) {
    let key = held.hwnd;
    unwatch(key);
    let held = Held {
        own_menu: false,
        moved: false,
        placing: Placing::Asked(Instant::now()),
        ..held
    };
    STATE.with_borrow_mut(|s| s.held.push(held));
    if let Err(e) = place(HWND(key as *mut _), target(&held), HIDE) {
        log!("caption: {e}");
    }
    log!("caption keep hwnd={key:#x} reason=unmoved");
    after_change();
    // One tick reads the pointer: a bar left down goes up with the pointer away.
    start_tick();
}

/// Ruling Z14 (K under M8): a caption moved with the window comes down onto its screen at the window's own size; M8 judges the move.
fn back_on_screen(now: Place) -> Option<Bounds> {
    let above = now.monitor.top - now.frame.top;
    (above > 0).then(|| lowered(now.window, above))
}

/// Ruling L: Windows gave a watched window its `set` back (an un-snap), so the caption comes back; only the top is matched (max-track clamps the height).
fn look(hwnd: HWND, watched: &Concealment) {
    // Ruling N: never mid-drag; nor while its move loop's end is still to be judged (Ruling AF).
    if fill::in_move_size(hwnd)
        || STATE.with_borrow(|s| s.moving.is_some_and(|m| m.hwnd == watched.hwnd))
    {
        return;
    }
    let Some(now) = place_of(hwnd) else {
        return;
    };
    if now.frame.top >= now.monitor.top || now.window.top.abs_diff(watched.set.top) > 1 {
        return;
    }
    unwatch(watched.hwnd);
    uncover(watched.hwnd, watched.plain, "letgo");
    after_change();
}

/// The app undid the placement: measured and placed again, journaled first.
fn again(hwnd: HWND, held: &Held) {
    // Off its screen since `check` read it: that move's event judges it.
    let Some(m) =
        measure(hwnd).filter(|m| !moved_off(m.frame, held.monitor, fill::screen_of(hwnd)))
    else {
        return;
    };
    // The insets are the same uncovered or lowered: `set` stays the covered, hidden rect.
    let set = fullscreen_window(held.monitor, m.window, m.client);
    // A scale change gives the caption another height: the bar and its zone follow.
    let caption = caption_of(m.frame, m.client, m.has_caption, m.min);
    let tries = held.tries + 1;
    update(held.hwnd, |h| {
        h.set = set;
        h.caption = caption;
        h.dpi = m.dpi;
        h.tries = tries;
        h.moved = false;
    });
    // A failed write leaves the last journal, which names the same window, process and rects.
    if let Err(e) = write_journal(&entries()) {
        log!("caption journal: {e}");
    }
    let to = find(held.hwnd).map_or(set, |h| target(&h));
    if let Err(e) = place(hwnd, to, HIDE) {
        log!("caption: {e}");
    }
    update(held.hwnd, |h| h.placing = Placing::Asked(Instant::now()));
    log!("caption again hwnd={:#x} n={tries}", held.hwnd);
    if caption != held.caption {
        publish();
    }
}

/// No longer held; a caption above its screen first comes back, the window to `to`. `watch`: Ruling L.
fn let_go(key: isize, reason: &str, to: Option<Bounds>, watch: bool) {
    let Some(held) = take(key) else {
        return;
    };
    if let Some(to) = to {
        uncover(key, to, "letgo");
    }
    STATE.with_borrow_mut(|s| {
        if watch {
            s.watched.push(entry(&held));
        }
        // Judged again when the loop ends: still over its screen, it was no move.
        if reason == "drag" {
            s.moving = Some(held);
        }
    });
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

/// The journal and the zones follow the held and watched windows; with none left, no events and no timers.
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
    publish();
    keep_ticking();
}

fn place(hwnd: HWND, to: Bounds, flags: SET_WINDOW_POS_FLAGS) -> Result<(), String> {
    let place = |to: Bounds| {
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
    };
    fill::in_its_pixels(hwnd, to, place)
        .unwrap_or_else(|| place(to))
        .map_err(|e| format!("SetWindowPos: {e}"))
}

/// Its restore rect becomes `to`; minimized, maximized or hidden, it stays so.
fn restore_rect(hwnd: HWND, to: Bounds) -> Result<(), String> {
    let set = |to| set_restore_rect(hwnd, to);
    fill::in_its_pixels(hwnd, to, set).unwrap_or_else(|| set(to))
}

fn set_restore_rect(hwnd: HWND, to: Bounds) -> Result<(), String> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `placement` outlives it.
    unsafe { GetWindowPlacement(hwnd, &mut placement) }
        .map_err(|e| format!("GetWindowPlacement: {e}"))?;
    placement.rcNormalPosition = to_win(fill::to_workspace(to));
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
    Some(fill::to_screen(from_win(placement.rcNormalPosition)))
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
        set: bottom_short(held.set, held.uncovered),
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

fn to_win(b: Bounds) -> RECT {
    RECT {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}
