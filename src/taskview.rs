//! Native Task View that came past wingspan's keyboard hook: closed with `Esc`, and Mission Control opens in its place.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Duration;

use windows::Win32::Foundation::{BOOL, CloseHandle, HLOCAL, HWND, LocalFree};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, GA_ROOT,
    GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, InternalGetWindowText,
    IsWindowVisible, KillTimer, OBJID_WINDOW, SetTimer, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS,
};
use windows::core::{s, w};

use crate::anim;
use crate::decide::ticks_ago;
use crate::desktops;
use crate::log;
use crate::overview;
use crate::triggers::{self, Chord, MARK, OnTaskView, ShellWindow, TASK_VIEW_CLASS, VK_ESCAPE};

/// On wingspan's window while a Task View is being closed (M10's timers are 50–69).
pub const TIMER: usize = 50;
/// How often that timer looks.
const TICK_MS: u32 = 20;
/// How long a shown Task View may take to come to the front: 16–265 ms from its first host's show on a slow VM.
const FRONT_WITHIN: Duration = Duration::from_millis(3000);
/// How long `Esc` may take to close it.
const GONE_WITHIN: Duration = Duration::from_millis(1500);
/// When a Task View still open gets its one more `Esc`.
const ESC_AGAIN_AFTER: Duration = Duration::from_millis(500);
/// Held, any of these would make `Esc` another chord (Win+Esc, Ctrl+Esc opens Start).
const MODIFIERS: [VIRTUAL_KEY; 5] = [VK_LWIN, VK_RWIN, VK_SHIFT, VK_CONTROL, VK_MENU];
/// The desktop's windows: the wallpaper and its icons.
const DESKTOP_CLASSES: [&str; 2] = ["Progman", "WorkerW"];

/// What tells Task View from Explorer's other popups, as read from a window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub class: String,
    pub explorer: bool,
    pub band: Option<u32>,
    pub thread: Option<String>,
    pub title: String,
}

impl Facts {
    pub fn window(&self) -> ShellWindow<'_> {
        ShellWindow {
            class: &self.class,
            explorer: self.explorer,
            band: self.band,
            thread: self.thread.as_deref(),
            title: &self.title,
        }
    }
}

/// Sends the window no message; from any thread.
pub fn facts(hwnd: HWND) -> Facts {
    let exe = desktops::exe_file_name(hwnd);
    Facts {
        class: anim::class_of(hwnd),
        explorer: exe.is_some_and(|name| name.eq_ignore_ascii_case("explorer.exe")),
        band: band(hwnd),
        thread: thread_description(hwnd),
        title: title(hwnd),
    }
}

/// A Task View being closed: one host per screen, any of which may come to the front.
#[derive(Debug, Clone, Copy)]
struct Closing {
    /// When its first host showed (`GetTickCount`, as window events are stamped).
    shown: u32,
    /// When wingspan began closing it: an event may come late.
    began: u32,
    /// Mission Control opens once it is gone; else it is only closed.
    replace: bool,
    /// When the desktop last took the foreground before it showed.
    desktop: Option<u32>,
    /// When the first `Esc` went.
    esc: Option<u32>,
    /// The one more `Esc` went.
    again: bool,
}

struct State {
    window: HWND,
    hooks: Vec<HWINEVENTHOOK>,
    /// When the desktop last took the foreground.
    desktop: Option<u32>,
    closing: Option<Closing>,
    /// The hosts of the Task View being closed, as they showed.
    hosts: Vec<HWND>,
    /// When the last Task View was dealt with: events stamped until then are that one's.
    done: Option<u32>,
}

thread_local! {
    static STATE: RefCell<State> = const {
        RefCell::new(State {
            window: HWND(std::ptr::null_mut()),
            hooks: Vec::new(),
            desktop: None,
            closing: None,
            hosts: Vec::new(),
            done: None,
        })
    };
}

/// On the main thread, which gets the events; without the hooks Task View stays Windows' own.
pub fn start(window: HWND) {
    if std::env::var_os("WINGSPAN_TEST_NO_TASK_VIEW").is_some_and(|v| v == "1") {
        log!("taskview: off: WINGSPAN_TEST_NO_TASK_VIEW is set");
        return;
    }
    STATE.with_borrow_mut(|s| s.window = window);
    if get_window_band().is_none() {
        log!("taskview: no GetWindowBand; Task View is told by its title");
    }
    for event in [
        EVENT_SYSTEM_FOREGROUND,
        EVENT_OBJECT_SHOW,
        EVENT_OBJECT_UNCLOAKED,
    ] {
        // SAFETY: `on_event` is a WINEVENTPROC; out-of-context events come via this thread's message loop.
        let hook = unsafe {
            SetWinEventHook(
                event,
                event,
                None,
                Some(on_event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if hook.is_invalid() {
            let error = windows::core::Error::from_win32();
            stop();
            log!("taskview: unavailable: SetWinEventHook {event:#x}: {error}");
            return;
        }
        STATE.with_borrow_mut(|s| s.hooks.push(hook));
    }
}

pub fn stop() {
    let (hooks, window, closing) =
        STATE.with_borrow_mut(|s| (std::mem::take(&mut s.hooks), s.window, s.closing.take()));
    for hook in hooks {
        // SAFETY: a hook this thread set.
        let _ = unsafe { UnhookWinEvent(hook) };
    }
    if closing.is_some() {
        // SAFETY: the timer set on wingspan's window for it.
        let _ = unsafe { KillTimer(window, TIMER) };
    }
}

/// [`TIMER`]: the Task View being closed is looked at again.
pub fn on_timer() {
    step();
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    time: u32,
) {
    if hwnd.is_invalid() || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let class = anim::class_of(hwnd);
    if event == EVENT_SYSTEM_FOREGROUND && DESKTOP_CLASSES.contains(&class.as_str()) {
        STATE.with_borrow_mut(|s| s.desktop = Some(time));
    } else if class == TASK_VIEW_CLASS {
        shown(hwnd, time);
    }
    step();
}

/// An Explorer popup showed or came to the front: if it is Task View, open, closing starts or it joins the one being closed.
fn shown(hwnd: HWND, time: u32) {
    let (closing, known, stale, desktop) = STATE.with_borrow(|s| {
        let stale = s.done.is_some_and(|done| !later(time, done));
        (s.closing, s.hosts.contains(&hwnd), stale, s.desktop)
    });
    if stale || !is_task_view_open(hwnd) {
        return;
    }
    if let Some(c) = closing {
        let since = if later(time, c.shown) {
            ticks_ago(time, c.shown)
        } else {
            Duration::ZERO
        };
        if triggers::same_task_view(known, since) {
            if !known {
                STATE.with_borrow_mut(|s| s.hosts.push(hwnd));
            }
            return;
        }
        if c.esc.is_some() {
            return;
        }
        log!("taskview: another Task View before the last came to the front");
        let window = STATE.with_borrow_mut(|s| {
            s.closing = None;
            s.window
        });
        // SAFETY: the timer set on wingspan's window for the last one.
        let _ = unsafe { KillTimer(window, TIMER) };
    }
    let ago = desktop.map(|at| ticks_ago(time, at));
    let replace = match triggers::on_task_view(overview::armed(), ago) {
        OnTaskView::Leave => return,
        OnTaskView::DismissOnly => false,
        OnTaskView::Replace => true,
    };
    // SAFETY: plain query.
    let began = unsafe { GetTickCount() };
    let window = STATE.with_borrow_mut(|s| {
        s.hosts = vec![hwnd];
        s.closing = Some(Closing {
            shown: time,
            began,
            replace,
            desktop,
            esc: None,
            again: false,
        });
        s.window
    });
    // SAFETY: plain call on wingspan's window, which routes the tick to `on_timer`.
    if unsafe { SetTimer(window, TIMER, TICK_MS, None) } == 0 {
        let error = windows::core::Error::from_win32();
        log!("taskview: SetTimer: {error}; only window events move it on");
    }
}

/// `Esc` once Task View is in front and no modifier is down, once more if it stays; once no host shows, Mission Control (unless only closed).
fn step() {
    let Some(closing) = STATE.with_borrow(|s| s.closing) else {
        return;
    };
    // SAFETY: plain queries.
    let (now, front) = unsafe { (GetTickCount(), GetForegroundWindow()) };
    let (open, gone_now) = STATE.with_borrow(|s| {
        let shown: Vec<bool> = s.hosts.iter().map(|&h| is_open(h)).collect();
        let open = triggers::task_view_in_front(&s.hosts, &front, is_open(front));
        (open, triggers::task_view_gone(&shown))
    });
    match closing.esc {
        None if open && !modifier_down() => esc(now, |c| c.esc = Some(now)),
        None if ticks_ago(now, closing.began) > FRONT_WITHIN => {
            finish(now);
            let why = if open {
                "a modifier still down"
            } else {
                "not in front"
            };
            log!(
                "taskview: {why} {} ms after it showed; left alone",
                FRONT_WITHIN.as_millis()
            );
        }
        Some(_) if gone_now => {
            // Before anything that may pump messages, so an event meanwhile finds it done.
            finish(now);
            gone(closing, now);
        }
        Some(sent) if ticks_ago(now, sent) > GONE_WITHIN => {
            finish(now);
            log!(
                "taskview: still open {} ms after Esc; left alone",
                GONE_WITHIN.as_millis()
            );
        }
        Some(sent)
            if open
                && !closing.again
                && ticks_ago(now, sent) > ESC_AGAIN_AFTER
                && !modifier_down() =>
        {
            log!(
                "taskview: still open {} ms after Esc; Esc again",
                ESC_AGAIN_AFTER.as_millis()
            );
            esc(now, |c| c.again = true);
        }
        _ => {}
    }
}

/// Sends `Esc` and notes it with `sent`; if Windows refuses it, Task View is left alone.
fn esc(now: u32, sent: impl FnOnce(&mut Closing)) {
    match escape() {
        Ok(()) => STATE.with_borrow_mut(|s| {
            if let Some(c) = &mut s.closing {
                sent(c);
            }
        }),
        Err(e) => {
            finish(now);
            log!("taskview: Esc refused: {e}; left alone");
        }
    }
}

fn modifier_down() -> bool {
    MODIFIERS.iter().any(|vk| {
        // SAFETY: plain query.
        let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
        // The high bit means "down now".
        state < 0
    })
}

/// Closed by its `Esc`: Mission Control opens, unless only closing it was wanted.
fn gone(closing: Closing, now: u32) {
    if !closing.replace {
        let ms = closing
            .desktop
            .map_or(0, |at| ticks_ago(closing.shown, at).as_millis());
        log!("taskview: dismissed after desktop ms={ms}");
        return;
    }
    if !overview::armed() {
        log!("taskview: dismissed; Mission Control is off now");
        return;
    }
    let ms = ticks_ago(now, closing.shown).as_millis();
    let desktop = closing.desktop.map_or(String::new(), |at| {
        format!(" desktop_ms={}", ticks_ago(closing.shown, at).as_millis())
    });
    log!("taskview: replaced ms={ms}{desktop}");
    overview::toggle(Chord::Mission, "task-view");
}

fn finish(now: u32) {
    let window = STATE.with_borrow_mut(|s| {
        s.closing = None;
        s.done = Some(now);
        s.window
    });
    // SAFETY: the timer `shown` set on wingspan's window.
    let _ = unsafe { KillTimer(window, TIMER) };
}

/// `a` is after `b` on the wrapping tick clock.
fn later(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

/// A Task View host, shown; the cheap checks first.
fn is_task_view_open(hwnd: HWND) -> bool {
    // SAFETY: plain query; only a top-level window comes to the front.
    let root = !hwnd.is_invalid() && unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
    root && anim::class_of(hwnd) == TASK_VIEW_CLASS
        && is_open(hwnd)
        && triggers::is_task_view(facts(hwnd).window())
}

fn is_open(hwnd: HWND) -> bool {
    // SAFETY: plain query; a stale handle answers false.
    unsafe { IsWindowVisible(hwnd) }.as_bool() && !anim::cloaked(hwnd)
}

/// One `Esc`, marked so wingspan's keyboard hook lets it through.
fn escape() -> windows::core::Result<()> {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_ESCAPE),
                dwFlags: flags,
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    };
    let keys = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
    // SAFETY: plain input call.
    let sent = unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
    if sent as usize == keys.len() {
        Ok(())
    } else {
        Err(windows::core::Error::from_win32())
    }
}

type GetWindowBand = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;

/// Undocumented, so looked up once: `None` where user32 lacks it.
fn get_window_band() -> Option<GetWindowBand> {
    static FOUND: OnceLock<Option<GetWindowBand>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        // SAFETY: lookups in user32, loaded in every process with windows; the type is GetWindowBand's.
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
            let found = GetProcAddress(user32, s!("GetWindowBand"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                GetWindowBand,
            >(found))
        }
    })
}

fn band(hwnd: HWND) -> Option<u32> {
    let get = get_window_band()?;
    let mut band = 0u32;
    // SAFETY: a plain query into a u32 that outlives it.
    unsafe { get(hwnd, &mut band) }.as_bool().then_some(band)
}

/// `None` if Windows does not say, or the description is empty.
fn thread_description(hwnd: HWND) -> Option<String> {
    // SAFETY: plain query; a stale handle gives thread 0.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
    if thread == 0 {
        return None;
    }
    // SAFETY: the handle is closed and the description freed (LocalFree, as Windows asks) on every path.
    unsafe {
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, thread).ok()?;
        let described = GetThreadDescription(handle);
        let _ = CloseHandle(handle);
        let text = described.ok()?;
        if text.is_null() {
            return None;
        }
        let read = text.to_string().ok();
        let _ = LocalFree(HLOCAL(text.0.cast()));
        read.filter(|t| !t.is_empty())
    }
}

/// Never sends the window a message.
fn title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { InternalGetWindowText(hwnd, &mut buffer) };
    String::from_utf16_lossy(buffer.get(..len.max(0) as usize).unwrap_or_default())
}
