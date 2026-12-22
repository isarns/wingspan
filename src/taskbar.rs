//! A full-screen screen's own taskbar: lowered by a mark, popped back at the bottom edge, journaled (M9).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFOEXW,
    MonitorFromWindow,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, ITaskbarList2, SHAppBarMessage, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, DispatchMessageW, FindWindowExW, GWL_STYLE, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetPropW, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindow, KillTimer, MSG, MSGFLT_ALLOW, PM_REMOVE, PeekMessageW,
    RegisterWindowMessageW, RemovePropW, SetPropW, SetTimer, WM_DISPLAYCHANGE, WM_TIMER,
    WS_CAPTION, WS_THICKFRAME,
};
use windows::core::{PCWSTR, w};

use crate::decide::{Bounds, STORE_FRAME_CLASS, bottom_edge_counts};
use crate::dock::{self, Change, Marked, Reveal};
use crate::layout::{Entry, Hwnd, ScreenId, SpacesEvent};
use crate::{desktops, log, overview, spaces, titlebar, tray};

/// The reveal poll, every [`dock::POLL`] while a screen is hidden (ids 91–99 are M9's).
pub const REVEAL_TIMER: usize = 91;
/// Marks again after an Explorer restart, every [`tray::RETRY_EVERY`], [`tray::RETRIES`] times.
pub const REMARK_TIMER: usize = 92;

/// How long [`stop`] waits for the worker.
const STOP_WAIT: Duration = Duration::from_secs(1);
/// How long M8's keeper waits for the journal's replay.
const KEEPER_RECOVERY: Duration = Duration::from_secs(2);
/// How often the idle worker lets its apartment's messages through.
const WORKER_PUMP: Duration = Duration::from_millis(500);
/// More foreground handles than this and the exe cache starts again.
const EXES_KEPT: usize = 64;

/// An app's "never full screen" on its window (Notepad, File Explorer): Explorer then ignores a mark, so it comes off while marked.
const NON_RUDE: PCWSTR = w!("NonRudeHWND");

/// Explorer ignores the mark of a Store app's frame window without this property.
const TREAT_AS_FULL: PCWSTR = w!("TreatAsDesktopFullscreen");

/// The worker thread could not start: every call does nothing (today's taskbar).
static UNAVAILABLE: AtomicBool = AtomicBool::new(false);
/// The user's taskbar auto-hides (M9-R5): no marks, no reveal; read on the worker.
static AUTO_HIDE: AtomicBool = AtomicBool::new(false);

/// What the worker does, in order; every COM and `SHAppBarMessage` call is the worker's.
enum Job {
    /// Journaled first, its [`NON_RUDE`] taken off, then marked; skipped while the taskbar auto-hides; `note` is logged with the outcome.
    Mark {
        hwnd: Hwnd,
        pid: u32,
        note: Option<String>,
    },
    /// Its [`NON_RUDE`] put back, then unmarked.
    Unmark {
        hwnd: Hwnd,
    },
    /// Unmarked, its journal line kept: it is still the screen's full-screen window.
    Reveal {
        hwnd: Hwnd,
    },
    /// Marked again under the line it has.
    Conceal {
        hwnd: Hwnd,
    },
    Recover,
    /// A new `ITaskbarList2` for the next call (Explorer restarted).
    Reset,
    Quit,
}

/// A screen whose taskbar is lowered behind its full-screen window.
struct Hidden {
    window: Hwnd,
    pid: u32,
    reveal: Reveal,
}

/// The main thread's side.
#[derive(Default)]
struct Glue {
    window: HWND,
    jobs: Option<Sender<Job>>,
    done: Option<Receiver<()>>,
    taskbar_created: u32,
    /// By device name.
    hidden: HashMap<String, Hidden>,
    /// `rcMonitor` by device name.
    monitors: HashMap<String, Bounds>,
    polling: bool,
    /// Ticks left on [`REMARK_TIMER`] while it runs.
    remarks_left: Option<u32>,
    /// The foreground's exe file name, by handle.
    exes: HashMap<isize, String>,
}

thread_local! {
    static GLUE: RefCell<Glue> = RefCell::new(Glue::default());
}

/// Registers this module's `spaces` hooks; `main.rs` calls it before anything can raise one.
pub fn wire() {
    spaces::subscribe(follow);
    spaces::before_show_all(at_show_all);
    spaces::after_replay(after_replay);
}

/// Each screen's taskbar follows the full-screen space it shows; a screen gone gives its taskbar back.
fn follow(event: &SpacesEvent) {
    let screen = match event {
        SpacesEvent::SpaceShown { screen, .. } | SpacesEvent::SpacesChanged { screen } => screen,
        SpacesEvent::FullScreenSettled { .. } => return,
    };
    set_fullscreen(screen, spaces::fullscreen_shown(screen));
    if matches!(event, SpacesEvent::SpacesChanged { .. }) {
        let present: Vec<ScreenId> = spaces::screens().into_iter().map(|s| s.id).collect();
        screens_now(&present);
    }
}

/// The process ends after these; after `"menu"` or `"shell restart"` the leaves give the taskbar back.
fn at_show_all(why: &str) {
    if matches!(why, "quit" | "session end" | "update") {
        stop();
    }
}

/// Only in M8's keeper (no worker there): wingspan's own start queued [`recover`] already.
fn after_replay(_: &[Entry]) {
    if !running() {
        recover_within(KEEPER_RECOVERY);
    }
}

/// `window` (wingspan's) carries the timers and must pass messages to [`handle`] first.
pub fn start(window: HWND) {
    if UNAVAILABLE.load(Ordering::Relaxed) || GLUE.with_borrow(|g| g.jobs.is_some()) {
        return;
    }
    // SAFETY: a static, NUL-terminated name.
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if taskbar_created == 0 {
        log!(
            "taskbar: no TaskbarCreated message: {}; marks are not made again after Explorer restarts",
            windows::core::Error::from_win32()
        );
    } else if desktops::runs_elevated() {
        // SAFETY: our own window; Explorer runs as the user and would be filtered out.
        if let Err(e) =
            unsafe { ChangeWindowMessageFilterEx(window, taskbar_created, MSGFLT_ALLOW, None) }
        {
            log!("taskbar: cannot let TaskbarCreated through: {e}");
        }
    }
    let (jobs, received) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("taskbar".to_owned())
        .spawn(move || work(&received, &finished));
    if let Err(e) = spawned {
        UNAVAILABLE.store(true, Ordering::Relaxed);
        log!("taskbar: unavailable: {e}");
        return;
    }
    GLUE.with_borrow_mut(|g| {
        g.window = window;
        g.taskbar_created = taskbar_created;
        g.jobs = Some(jobs);
        g.done = Some(done);
    });
}

/// Unmarks every journaled window, stops both timers, ends the worker (1 s at most); twice is fine.
pub fn stop() {
    let taken = GLUE.with_borrow_mut(|g| {
        let jobs = g.jobs.take()?;
        g.polling = false;
        g.remarks_left = None;
        g.exes.clear();
        Some((g.window, jobs, g.done.take(), std::mem::take(&mut g.hidden)))
    });
    let Some((window, jobs, done, hidden)) = taken else {
        return;
    };
    for (device, h) in hidden {
        titlebar::uncover_bottom(h.window, false);
        let _ = jobs.send(Job::Unmark { hwnd: h.window });
        log!("taskbar: back screen={device}");
    }
    // SAFETY: timers this thread set on its own window; one not running just fails.
    unsafe {
        let _ = KillTimer(window, REVEAL_TIMER);
        let _ = KillTimer(window, REMARK_TIMER);
    }
    let _ = jobs.send(Job::Quit);
    if let Some(done) = done
        && let Err(RecvTimeoutError::Timeout) = done.recv_timeout(STOP_WAIT)
    {
        log!(
            "taskbar: the worker did not end within {} s",
            STOP_WAIT.as_secs()
        );
    }
}

/// True for its two timers; acts on `TaskbarCreated` and `WM_DISPLAYCHANGE` but returns false, so others see them too.
pub fn handle(window: HWND, msg: u32, wparam: WPARAM) -> bool {
    let (own, taskbar_created) = GLUE.with_borrow(|g| (g.window, g.taskbar_created));
    // A new resolution moves a screen's bottom row, and `spaces` raises no event for it.
    if msg == WM_DISPLAYCHANGE && window == own && running() {
        refresh_monitors();
    }
    if msg == WM_TIMER && window == own && wparam.0 == REVEAL_TIMER {
        poll();
        return true;
    }
    if msg == WM_TIMER && window == own && wparam.0 == REMARK_TIMER {
        remark_tick();
        return true;
    }
    if taskbar_created != 0 && msg == taskbar_created {
        marks_again();
    }
    false
}

/// `window` is the full-screen window `screen` shows now (`None`: none); idempotent, returns at once.
pub fn set_fullscreen(screen: &ScreenId, window: Option<Hwnd>) {
    if !running() {
        return;
    }
    let device = &screen.0;
    let window = window.filter(|&w| is_window(w));
    let old = GLUE.with_borrow(|g| g.hidden.get(device).map(|h| h.window));
    if old == window {
        return;
    }
    refresh_monitors();
    if let Some(old) = old {
        titlebar::uncover_bottom(old, false);
        unmark_unless_held(device, old);
    }
    match window {
        Some(hwnd) => {
            let pid = window_pid(hwnd);
            let note = format!(
                "screen={device} hwnd={hwnd:#x} app={}",
                desktops::app_name(handle_of(hwnd))
            );
            send(Job::Mark {
                hwnd,
                pid,
                note: Some(note),
            });
            GLUE.with_borrow_mut(|g| {
                g.hidden.insert(
                    device.clone(),
                    Hidden {
                        window: hwnd,
                        pid,
                        reveal: Reveal::Hidden,
                    },
                )
            });
        }
        None => {
            GLUE.with_borrow_mut(|g| g.hidden.remove(device));
            log!("taskbar: back screen={device}");
        }
    }
    poll_or_not();
}

/// Every hidden screen not in `present` goes back.
pub fn screens_now(present: &[ScreenId]) {
    if !running() {
        return;
    }
    refresh_monitors();
    let gone: Vec<String> = GLUE.with_borrow(|g| {
        g.hidden
            .keys()
            .filter(|device| !present.iter().any(|p| &p.0 == *device))
            .cloned()
            .collect()
    });
    for device in gone {
        set_fullscreen(&ScreenId(device), None);
    }
}

/// Queues a journal replay on the worker (a crash's leftovers) and returns at once.
pub fn recover() {
    if running() {
        send(Job::Recover);
    }
}

/// For M8's watchdog: replays the journal on a thread of its own, `limit` at most; how many it unmarked.
pub fn recover_within(limit: Duration) -> usize {
    let (answer, answered) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("taskbar recovery".to_owned())
        .spawn(move || {
            // SAFETY: this thread's own apartment, for as long as it runs.
            let n = match unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
                Ok(()) => Worker::new().recover(),
                Err(e) => {
                    log!("taskbar: recovery: CoInitializeEx: {e}");
                    0
                }
            };
            let _ = answer.send(n);
        });
    if let Err(e) = spawned {
        log!("taskbar: no recovery thread: {e}");
        return 0;
    }
    answered.recv_timeout(limit).unwrap_or_else(|_| {
        log!("taskbar: recovery not done within {} ms", limit.as_millis());
        0
    })
}

/// `%LOCALAPPDATA%\wingspan\taskbar.journal` (the temp folder without `LOCALAPPDATA`).
pub fn journal_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("wingspan")
        .join("taskbar.journal")
}

fn running() -> bool {
    !UNAVAILABLE.load(Ordering::Relaxed) && GLUE.with_borrow(|g| g.jobs.is_some())
}

fn send(job: Job) {
    GLUE.with_borrow(|g| {
        if let Some(jobs) = &g.jobs {
            let _ = jobs.send(job);
        }
    });
}

/// No unmark while another screen still shows that window.
fn unmark_unless_held(device: &str, hwnd: Hwnd) {
    let held = GLUE.with_borrow(|g| {
        g.hidden
            .iter()
            .any(|(d, h)| d != device && h.window == hwnd)
    });
    if !held {
        send(Job::Unmark { hwnd });
    }
}

/// The poll runs while a screen is hidden.
fn poll_or_not() {
    let (window, want, polling) = GLUE.with_borrow(|g| (g.window, !g.hidden.is_empty(), g.polling));
    if want == polling {
        return;
    }
    if want {
        // SAFETY: a window of this thread; no callback, so `WM_TIMER` comes through its loop.
        let set = unsafe { SetTimer(window, REVEAL_TIMER, dock::POLL.as_millis() as u32, None) };
        if set == 0 {
            log!(
                "taskbar: no reveal timer: {}; the taskbar stays lowered",
                windows::core::Error::from_win32()
            );
            return;
        }
    } else {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, REVEAL_TIMER) };
    }
    GLUE.with_borrow_mut(|g| {
        g.polling = want;
        if !want {
            g.exes.clear();
        }
    });
}

/// A lowered window that carries [`NON_RUDE`] again (File Explorer's own F11 ended) is marked again.
pub fn window_moved(hwnd: HWND) {
    let hwnd = hwnd.0 as Hwnd;
    let lowered = GLUE.with_borrow(|g| {
        g.hidden
            .values()
            .find(|h| h.window == hwnd && matches!(h.reveal, Reveal::Hidden | Reveal::Dwelling(_)))
            .map(|h| h.pid)
    });
    if let Some(pid) = lowered
        && non_rude(hwnd) != 0
    {
        send(Job::Mark {
            hwnd,
            pid,
            note: None,
        });
    }
}

/// One tick of the reveal: the pointer on each hidden screen's bottom row, or on its taskbar.
fn poll() {
    if AUTO_HIDE.load(Ordering::Relaxed) || !running() {
        return;
    }
    let mut point = POINT::default();
    // SAFETY: plain query into a POINT that outlives it.
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return;
    }
    let now = Instant::now();
    let screens: Vec<(String, Hwnd, Reveal, Option<Bounds>)> = GLUE.with_borrow(|g| {
        g.hidden
            .iter()
            .map(|(d, h)| (d.clone(), h.window, h.reveal, g.monitors.get(d).copied()))
            .collect()
    });
    for (device, window, reveal, monitor) in screens {
        // A closed window's screen goes back (Explorer shows its taskbar already).
        if !is_window(window) {
            set_fullscreen(&ScreenId(device), None);
            continue;
        }
        let Some(monitor) = monitor else {
            continue;
        };
        let up = matches!(reveal, Reveal::Shown | Reveal::Leaving(_));
        let at_edge = bottom_edge_counts(
            dock::at_bottom_edge(point.x, point.y, monitor),
            up,
            overview::is_open(),
        );
        let keep = up
            && !at_edge
            && (taskbar_rect(&device).is_some_and(|r| dock::inside(point.x, point.y, r))
                || foreground_keeps());
        let (next, change) = dock::step(reveal, at_edge, keep, now);
        GLUE.with_borrow_mut(|g| {
            if let Some(h) = g.hidden.get_mut(&device) {
                h.reveal = next;
            }
        });
        match change {
            Some(Change::Show) => {
                titlebar::uncover_bottom(window, true);
                send(Job::Reveal { hwnd: window });
                log!("taskbar: reveal screen={device}");
            }
            Some(Change::Hide) => {
                send(Job::Conceal { hwnd: window });
                titlebar::uncover_bottom(window, false);
                log!("taskbar: reveal over screen={device}");
            }
            None => {}
        }
    }
}

/// A wingspan window or a shell surface opened from the taskbar is in front (M9-R4).
fn foreground_keeps() -> bool {
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    if front.is_invalid() {
        return false;
    }
    let key = front.0 as isize;
    // SAFETY: plain query.
    if window_pid(key) == unsafe { GetCurrentProcessId() } {
        return true;
    }
    let cached = GLUE.with_borrow(|g| g.exes.get(&key).cloned());
    let exe = cached.unwrap_or_else(|| {
        let exe = desktops::exe_file_name(front).unwrap_or_default();
        GLUE.with_borrow_mut(|g| {
            if g.exes.len() >= EXES_KEPT {
                g.exes.clear();
            }
            g.exes.insert(key, exe.clone());
        });
        exe
    });
    dock::keeps_taskbar(&exe, &class_name(front))
}

/// Explorer made the taskbar again: a fresh object, every hidden screen marked now and on each tick.
fn marks_again() {
    if !running() {
        return;
    }
    send(Job::Reset);
    let marks = GLUE.with_borrow_mut(|g| {
        g.hidden
            .values_mut()
            .map(|h| {
                h.reveal = Reveal::Hidden;
                (h.window, h.pid)
            })
            .collect::<Vec<_>>()
    });
    if marks.is_empty() {
        return;
    }
    for (hwnd, pid) in marks {
        titlebar::uncover_bottom(hwnd, false);
        send(Job::Mark {
            hwnd,
            pid,
            note: None,
        });
    }
    let (window, again) =
        GLUE.with_borrow_mut(|g| (g.window, g.remarks_left.replace(tray::RETRIES).is_some()));
    // SAFETY: a window of this thread; the same id restarts the timer.
    let set = unsafe {
        SetTimer(
            window,
            REMARK_TIMER,
            tray::RETRY_EVERY.as_millis() as u32,
            None,
        )
    };
    if set == 0 {
        GLUE.with_borrow_mut(|g| g.remarks_left = None);
    }
    if !again {
        log!("taskbar: marked again after Explorer restarted");
    }
}

/// The shell ignores marks for its first seconds (G8): a fresh object each tick, as G8 measured.
fn remark_tick() {
    let left = GLUE.with_borrow_mut(|g| {
        let left = g.remarks_left.as_mut()?;
        *left = left.saturating_sub(1);
        Some(*left)
    });
    let Some(left) = left else {
        return;
    };
    let marks: Vec<(Hwnd, u32)> = GLUE.with_borrow(|g| {
        g.hidden
            .values()
            .filter(|h| matches!(h.reveal, Reveal::Hidden | Reveal::Dwelling(_)))
            .map(|h| (h.window, h.pid))
            .collect()
    });
    if left == 0 || GLUE.with_borrow(|g| g.hidden.is_empty()) {
        let window = GLUE.with_borrow_mut(|g| {
            g.remarks_left = None;
            g.window
        });
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, REMARK_TIMER) };
    }
    if marks.is_empty() || !running() {
        return;
    }
    send(Job::Reset);
    for (hwnd, pid) in marks {
        send(Job::Mark {
            hwnd,
            pid,
            note: None,
        });
    }
}

/// The worker thread: an STA with one `ITaskbarList2`, made when needed.
fn work(jobs: &Receiver<Job>, done: &Sender<()>) {
    // SAFETY: this thread's own apartment, for as long as it runs.
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
        UNAVAILABLE.store(true, Ordering::Relaxed);
        log!("taskbar: unavailable: CoInitializeEx: {e}");
        let _ = done.send(());
        return;
    }
    let mut worker = Worker::new();
    loop {
        let job = match jobs.recv_timeout(WORKER_PUMP) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                pump();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => Job::Quit,
        };
        match job {
            Job::Mark { hwnd, pid, note } => worker.mark(hwnd, pid, note.as_deref()),
            Job::Unmark { hwnd } => worker.unmark(hwnd),
            Job::Reveal { hwnd } => worker.set(hwnd, false, "reveal"),
            Job::Conceal { hwnd } => worker.set(hwnd, true, "conceal"),
            Job::Recover => {
                worker.recover();
            }
            Job::Reset => worker.list = None,
            // A mark still queued cannot outlive the quit.
            Job::Quit => {
                worker.recover();
                break;
            }
        }
    }
    let _ = done.send(());
}

/// Lets the apartment's own window answer.
fn pump() {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call; only this thread's messages.
    unsafe {
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            DispatchMessageW(&msg);
        }
    }
}

struct Worker {
    list: Option<ITaskbarList2>,
    path: PathBuf,
    /// What this worker marked and journaled.
    marked: Vec<Marked>,
    /// Kinds of call whose failure is logged, till one succeeds again.
    failing: Vec<&'static str>,
}

impl Worker {
    fn new() -> Worker {
        Worker {
            list: None,
            path: journal_path(),
            marked: Vec::new(),
            failing: Vec::new(),
        }
    }

    fn mark(&mut self, hwnd: Hwnd, pid: u32, note: Option<&str>) {
        if !is_window(hwnd) {
            return;
        }
        if auto_hides() {
            if let Some(note) = note {
                log!("taskbar: left to Windows (auto-hide) {note}");
            }
            return;
        }
        if self.claim(hwnd, pid)
            && self.call(hwnd, true, "mark")
            && let Some(note) = note
        {
            log!("taskbar: hide {note}");
        }
    }

    /// Journals the window with its [`NON_RUDE`], then takes that off; false if no line holds the window.
    fn claim(&mut self, hwnd: Hwnd, pid: u32) -> bool {
        let known = self
            .marked
            .iter()
            .position(|m| m.hwnd == hwnd && m.pid == pid);
        let old = known.map(|i| self.marked[i]);
        // Without a frame, `release` could not tell it from an app in its own full screen: left on.
        let value = if framed(hwnd) { non_rude(hwnd) } else { 0 };
        let new = dock::claimed(old, hwnd, pid, value);
        if old != Some(new) {
            let written = match old {
                None => append(&self.path, new),
                Some(old) => replace(&self.path, old, new),
            };
            if let Err(e) = written {
                self.failed("journal", &format!("{}: {e}", self.path.display()));
                return old.is_some();
            }
            match known {
                None => self.marked.push(new),
                Some(i) => self.marked[i] = new,
            }
        }
        if store_frame(hwnd) {
            // SAFETY: as below.
            match unsafe { SetPropW(handle_of(hwnd), TREAT_AS_FULL, HANDLE(ptr::dangling_mut())) } {
                Ok(()) => self.failing.retain(|k| *k != "treat as full"),
                Err(e) => self.failed("treat as full", &format!("{hwnd:#x}: {e}")),
            }
        }
        if value != 0 {
            // SAFETY: a property of a window; a stale handle just fails.
            match unsafe { RemovePropW(handle_of(hwnd), NON_RUDE) } {
                Ok(_) => self.failing.retain(|k| *k != "take off"),
                Err(e) => self.failed("take off", &format!("NonRudeHWND of {hwnd:#x}: {e}")),
            }
        }
        true
    }

    /// Its own [`NON_RUDE`] again, unless the app has set one or is in its own full screen, then unmarked: Explorer reads it at the unmark.
    fn release(&mut self, m: Marked, kind: &'static str) -> bool {
        let mut back = true;
        if let Some(value) = dock::to_put_back(m, non_rude(m.hwnd), framed(m.hwnd)) {
            // SAFETY: a property of a window; a stale handle just fails.
            let set =
                unsafe { SetPropW(handle_of(m.hwnd), NON_RUDE, HANDLE(value as *mut c_void)) };
            match set {
                Ok(()) => self.failing.retain(|k| *k != "put back"),
                Err(e) => {
                    back = false;
                    self.failed("put back", &format!("NonRudeHWND of {:#x}: {e}", m.hwnd));
                }
            }
        }
        let unmarked = self.call(m.hwnd, false, kind);
        if store_frame(m.hwnd) {
            // SAFETY: as above; gone with the window otherwise.
            let _ = unsafe { RemovePropW(handle_of(m.hwnd), TREAT_AS_FULL) };
        }
        unmarked && back
    }

    /// The journal keeps the line till the unmark takes or the window is gone or reused; unreadable, it is unmarked anyway.
    fn unmark(&mut self, hwnd: Hwnd) {
        let ours = self.marked.iter().copied().find(|m| m.hwnd == hwnd);
        self.marked.retain(|m| m.hwnd != hwnd);
        if self.replay(|m| m.hwnd == hwnd, "unmark").is_none()
            && let Some(m) = ours.filter(|m| live_pid(m.hwnd) == Some(m.pid))
        {
            self.release(m, "unmark");
        }
    }

    /// A reveal or a conceal: only on a window this worker journaled; a reveal leaves its [`NON_RUDE`] off.
    fn set(&mut self, hwnd: Hwnd, on: bool, kind: &'static str) {
        let ours = self.marked.iter().copied().find(|m| m.hwnd == hwnd);
        let Some(m) = ours.filter(|_| is_window(hwnd)) else {
            return;
        };
        if on {
            self.claim(hwnd, m.pid);
        }
        self.call(hwnd, on, kind);
    }

    /// Releases each line whose window still exists with that pid; a line whose release failed stays for the next replay.
    fn recover(&mut self) -> usize {
        let ours = std::mem::take(&mut self.marked);
        // Unreadable: what this worker marked is unmarked anyway, as in `unmark`.
        let n = self.replay(|_| true, "recover").unwrap_or_else(|| {
            ours.iter()
                .filter(|m| live_pid(m.hwnd) == Some(m.pid))
                .filter(|m| self.release(**m, "recover"))
                .count()
        });
        if n > 0 {
            log!("taskbar: recovered n={n}");
        }
        n
    }

    /// Releases the journal's lines `which` picks and rewrites it with what stays; `None` if it cannot be read.
    fn replay(&mut self, which: impl Fn(Marked) -> bool, kind: &'static str) -> Option<usize> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            Err(e) => {
                self.failed("journal", &format!("{}: {e}", self.path.display()));
                return None;
            }
        };
        let lines = dock::parse_journal(&text);
        let (n, kept) = dock::replay(&lines, which, live_pid, |m| self.release(m, kind));
        if let Err(e) = rewrite(&self.path, &kept) {
            self.failed("journal", &format!("{}: {e}", self.path.display()));
        }
        Some(n)
    }

    /// A failed call makes the object again and tries once more.
    fn call(&mut self, hwnd: Hwnd, on: bool, kind: &'static str) -> bool {
        let mut error = String::new();
        for _ in 0..2 {
            let list = match self.list() {
                Ok(list) => list,
                Err(e) => {
                    error = e;
                    continue;
                }
            };
            // SAFETY: a live object of this apartment; a stale handle only makes the call fail.
            match unsafe { list.MarkFullscreenWindow(handle_of(hwnd), BOOL::from(on)) } {
                Ok(()) => {
                    self.failing.retain(|k| *k != kind);
                    return true;
                }
                Err(e) => {
                    error = format!("MarkFullscreenWindow({hwnd:#x}, {on}): {e}");
                    self.list = None;
                }
            }
        }
        self.failed(kind, &error);
        false
    }

    /// `HrInit` says `E_NOTIMPL` for a while after Explorer restarts: none now, the next job tries again.
    fn list(&mut self) -> Result<ITaskbarList2, String> {
        if let Some(list) = &self.list {
            return Ok(list.clone());
        }
        // SAFETY: plain COM calls on this thread's apartment.
        let list: ITaskbarList2 =
            unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| format!("TaskbarList: {e}"))?;
        // SAFETY: as above.
        unsafe { list.HrInit() }.map_err(|e| format!("HrInit: {e}"))?;
        self.list = Some(list.clone());
        Ok(list)
    }

    fn failed(&mut self, kind: &'static str, error: &str) {
        if !self.failing.contains(&kind) {
            self.failing.push(kind);
            log!("taskbar: {kind} failed: {error}");
        }
    }
}

/// Logged once each time it turns on.
fn auto_hides() -> bool {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    // SAFETY: `data` is sized and outlives the call; ABM_GETSTATE only reads.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
    let on = state & ABS_AUTOHIDE != 0;
    if on && !AUTO_HIDE.swap(true, Ordering::Relaxed) {
        log!("taskbar: auto-hide is on; the taskbar is left to Windows");
    } else if !on {
        AUTO_HIDE.store(false, Ordering::Relaxed);
    }
    on
}

/// Written before the mark; `WriteFile` is unbuffered, so the line outlives a crash.
fn append(path: &Path, m: Marked) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(format!("{}\n", dock::journal_line(m)).as_bytes())
}

/// The window's line changed in place, before its property goes (or comes off again).
fn replace(path: &Path, old: Marked, new: Marked) -> std::io::Result<()> {
    let mut lines = dock::parse_journal(&fs::read_to_string(path)?);
    match lines.iter_mut().find(|m| **m == old) {
        Some(line) => *line = new,
        None => lines.push(new),
    }
    rewrite(path, &lines)
}

/// Rewritten through a new file, or deleted once empty.
fn rewrite(path: &Path, lines: &[Marked]) -> std::io::Result<()> {
    if lines.is_empty() {
        return match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let text: String = lines
        .iter()
        .map(|&m| dock::journal_line(m) + "\n")
        .collect();
    let fresh = path.with_extension("journal.new");
    fs::write(&fresh, text)?;
    fs::rename(&fresh, path)
}

/// Every monitor's `rcMonitor`, by device name.
fn refresh_monitors() {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the map below, alive for the whole enumeration.
        let found = unsafe { &mut *(data.0 as *mut HashMap<String, Bounds>) };
        if let Some((device, rect)) = monitor_info(monitor) {
            found.insert(device, bounds(rect));
        }
        BOOL(1)
    }
    let mut found: HashMap<String, Bounds> = HashMap::new();
    // SAFETY: the callback only runs during the call, while `found` lives.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(each),
            LPARAM(&mut found as *mut HashMap<String, Bounds> as isize),
        );
    }
    GLUE.with_borrow_mut(|g| g.monitors = found);
}

/// Its device name and `rcMonitor`.
fn monitor_info(monitor: HMONITOR) -> Option<(String, RECT)> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a MONITORINFOEXW, as its cbSize says; it outlives the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let name = &info.szDevice;
    let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Some((
        String::from_utf16_lossy(&name[..len]),
        info.monitorInfo.rcMonitor,
    ))
}

/// The rectangle of the taskbar on that monitor, looked up now.
fn taskbar_rect(device: &str) -> Option<Bounds> {
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = HWND::default();
        // SAFETY: plain queries with a static class name.
        while let Ok(bar) = unsafe { FindWindowExW(HWND::default(), after, class, PCWSTR::null()) }
        {
            after = bar;
            // SAFETY: plain query; a stale handle gives no monitor.
            let monitor = unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTONULL) };
            if monitor.is_invalid() || monitor_info(monitor).is_none_or(|(d, _)| d != device) {
                continue;
            }
            let mut rect = RECT::default();
            // SAFETY: plain query; `rect` outlives the call.
            if unsafe { GetWindowRect(bar, &mut rect) }.is_ok() {
                return Some(bounds(rect));
            }
        }
    }
    None
}

fn bounds(r: RECT) -> Bounds {
    Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn handle_of(hwnd: Hwnd) -> HWND {
    HWND(hwnd as *mut c_void)
}

/// The pid of a window that still exists.
fn live_pid(hwnd: Hwnd) -> Option<u32> {
    is_window(hwnd).then(|| window_pid(hwnd))
}

fn is_window(hwnd: Hwnd) -> bool {
    // SAFETY: plain query; any value is safe to ask about.
    unsafe { IsWindow(handle_of(hwnd)) }.as_bool()
}

/// Its [`NON_RUDE`]; 0 without one, or for a window that is gone.
fn non_rude(hwnd: Hwnd) -> isize {
    // SAFETY: plain query; a stale handle has no property.
    unsafe { GetPropW(handle_of(hwnd), NON_RUDE) }.0 as isize
}

/// It has a caption or a sizing border; a window that went full screen by itself (F11) has neither.
fn framed(hwnd: Hwnd) -> bool {
    // SAFETY: plain query; a stale handle has no style.
    let style = unsafe { GetWindowLongPtrW(handle_of(hwnd), GWL_STYLE) } as u32;
    style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0
}

/// The frame host's window around a Store app.
fn store_frame(hwnd: Hwnd) -> bool {
    class_name(handle_of(hwnd)) == STORE_FRAME_CLASS
}

/// 0 for a window that is gone.
fn window_pid(hwnd: Hwnd) -> u32 {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(handle_of(hwnd), Some(&mut pid)) };
    pid
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(buffer.get(..len.max(0) as usize).unwrap_or_default())
}
