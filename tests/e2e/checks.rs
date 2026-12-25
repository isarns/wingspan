//! Waiting, the desktop, the screens' spaces, the app's log and journal, and shared checks.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetPixel,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, GetSystemMetrics, GetWindowRect, PostMessageW, PostThreadMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_MAXIMIZE,
    WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_QUIT,
};
use windows::core::GUID;
use wingspan::cloak::Shell;
use wingspan::decide::{FILL_SETTLE, FOCUS_BUDGET, FOCUS_REQUESTS, LATE_FOR, is_own_desktop_name};
use wingspan::layout::{Entry, parse_journal};

use crate::driver::*;
use crate::input::*;
use crate::windows::*;

/// The x64 exes run emulated on the ARM64 VM: a new exe's first start and first window are slow.
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long anything else may take before the driver gives up on it.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// For the journal of a wingspan that crashed to be let go, by its keeper or the next start.
pub const LET_GO: Duration = LATE_FOR.saturating_add(TIMEOUT);
/// How long the driver watches for something that must not happen.
pub const OBSERVE: Duration = Duration::from_secs(2);
/// How long a window wingspan just focused must keep the focus.
pub const FOCUS_HOLD: Duration = Duration::from_millis(300);
/// No new log line for this long means wingspan has caught up (see [`log_goes_quiet`]).
pub const LOG_QUIET: Duration = Duration::from_millis(1500);
/// How long the driver waits for that quiet before it gives up on it.
pub const LOG_QUIET_TIMEOUT: Duration = Duration::from_secs(15);

/// How often the driver looks again while it waits (`--poll-ms`), in ms.
static POLL_MS: AtomicU64 = AtomicU64::new(10);

pub fn set_poll_interval(interval: Duration) {
    POLL_MS.store(interval.as_millis().max(1) as u64, Ordering::Relaxed);
}

pub fn poll_interval() -> Duration {
    Duration::from_millis(POLL_MS.load(Ordering::Relaxed))
}

/// `--patience`: how many times longer the driver waits for an outcome than its timeouts say.
static PATIENCE: AtomicU32 = AtomicU32::new(1);

pub fn set_patience(factor: u32) {
    PATIENCE.store(factor.max(1), Ordering::Relaxed);
}

/// Every outcome wait goes through here; hold periods and timing windows do not (they are checked).
pub fn patient(timeout: Duration) -> Duration {
    timeout.saturating_mul(PATIENCE.load(Ordering::Relaxed))
}

/// With new desktop-API objects (a thread's own can stay dead once Explorer restarted).
pub fn on_fresh_thread<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    thread::scope(|s| s.spawn(f).join()).unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

/// The last look starts after the deadline: a driver stalled mid-look never fails what held.
pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + patient(timeout);
    loop {
        let late = Instant::now() >= end;
        if cond() {
            return true;
        }
        if late {
            return false;
        }
        thread::sleep(poll_interval());
    }
}

/// The error is `check`'s last complaint; the last look starts after the deadline.
pub fn wait_for<T>(
    timeout: Duration,
    mut check: impl FnMut() -> Result<T, String>,
) -> Result<T, String> {
    let waited = patient(timeout);
    let end = Instant::now() + waited;
    loop {
        let late = Instant::now() >= end;
        match check() {
            Ok(value) => return Ok(value),
            Err(e) if late => {
                return Err(format!("{e} (still, after {waited:?})"));
            }
            Err(_) => thread::sleep(poll_interval()),
        }
    }
}

/// Checks that `check` keeps passing for all of `period`.
pub fn holds(
    period: Duration,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let started = Instant::now();
    while started.elapsed() < period {
        check().map_err(|e| format!("{e} (after {} ms)", started.elapsed().as_millis()))?;
        thread::sleep(poll_interval().max(Duration::from_millis(20)));
    }
    Ok(())
}

/// `check` passes within [`TIMEOUT`] and then keeps passing for [`OBSERVE`]; its last value.
pub fn settles<T>(mut check: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    wait_for(TIMEOUT, &mut check)?;
    let started = Instant::now();
    loop {
        let value =
            check().map_err(|e| format!("{e} (after {} ms)", started.elapsed().as_millis()))?;
        if started.elapsed() >= OBSERVE {
            return Ok(value);
        }
        thread::sleep(poll_interval().max(Duration::from_millis(20)));
    }
}

/// The log of the wingspan the current scenario started; empty if it started none.
pub fn log_text() -> String {
    app_log()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default()
}

/// When (ms) the last line starting with `start` was logged.
pub fn log_time(start: &str) -> Option<u64> {
    let text = log_text();
    let mut lines = text.lines().rev().map(str::trim_start);
    lines.find_map(|line| {
        let (at, message) = line.split_once(' ')?;
        message.starts_with(start).then(|| at.parse().ok())?
    })
}

/// The app's log, one message per line, timestamps removed.
pub fn log_lines() -> Vec<String> {
    log_text()
        .lines()
        .map(|line| {
            let line = line.trim_start();
            line.split_once(' ').map_or(line, |(_, msg)| msg).to_owned()
        })
        .collect()
}

/// How long the quiet took to come; an error if lines still come after [`LOG_QUIET_TIMEOUT`].
pub fn log_goes_quiet() -> Result<Duration, String> {
    let started = Instant::now();
    let mut lines = log_lines().len();
    let mut last_new = started;
    loop {
        thread::sleep(poll_interval());
        let now = log_lines().len();
        if now != lines {
            lines = now;
            last_new = Instant::now();
        } else if last_new.elapsed() >= LOG_QUIET {
            return Ok(started.elapsed());
        }
        if started.elapsed() >= patient(LOG_QUIET_TIMEOUT) {
            return Err(format!(
                "wingspan's log still got new lines after {:?} (the last {} ms ago)",
                patient(LOG_QUIET_TIMEOUT),
                last_new.elapsed().as_millis()
            ));
        }
    }
}

/// Ms after wingspan started of its first `verb` line about the window logged as `id`.
pub fn logged_at(verb: &str, id: &str) -> Option<u64> {
    log_text().lines().find_map(|line| {
        let (ms, msg) = line.trim_start().split_once(' ')?;
        let mut words = msg.split(' ');
        (words.next() == Some(verb) && words.any(|w| w == id))
            .then(|| ms.parse().ok())
            .flatten()
    })
}

/// The last `n` lines of the app's log as written, timestamps included.
pub fn log_tail(n: usize) -> Vec<String> {
    let text = log_text();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
}

/// This exe has no version resource, so wingspan names its windows' app by the file stem.
pub fn test_app_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| panic!("the driver's own exe name"))
}

/// All desktops, left to right.
pub fn desktops() -> Vec<GUID> {
    winvd::get_desktops()
        .and_then(|all| all.iter().map(|d| d.get_id()).collect())
        .unwrap_or_else(|e| panic!("list desktops: {e:?}"))
}

/// The desktop the window is on, if Windows can say.
pub fn desktop_of(hwnd: HWND) -> Option<GUID> {
    winvd::get_desktop_by_window(hwnd)
        .and_then(|d| d.get_id())
        .ok()
}

/// The desktop on screen.
pub fn current() -> GUID {
    winvd::get_current_desktop()
        .and_then(|d| d.get_id())
        .unwrap_or_else(|e| panic!("current desktop: {e:?}"))
}

/// A desktop's name; empty if it has none or is gone.
fn name_of(desktop: GUID) -> String {
    winvd::get_desktop(desktop).get_name().unwrap_or_default()
}

/// Every desktop whose name carries the wingspan marker.
pub fn marked() -> Vec<GUID> {
    desktops()
        .into_iter()
        .filter(|&d| is_own_desktop_name(&name_of(d)))
        .collect()
}

/// Desktops for an error message: the first block of each GUID.
pub fn order(list: &[GUID]) -> String {
    let ids: Vec<String> = list.iter().map(|g| format!("{:08X}", g.data1)).collect();
    format!("[{}]", ids.join(" "))
}

/// Explorer now and then drops a switch asked right after a fresh start: the driver asks again.
const SWITCH_ASKS: u32 = 3;

/// How long one of the driver's switches may take to land before it asks again.
const SWITCH_LANDS: Duration = Duration::from_secs(1);

/// A wingspan switch that undid the driver's has landed, and wingspan logs it one poll later.
const SWITCH_LOGGED: Duration = Duration::from_millis(500);

/// The driver's own switch to `desktop` (never wingspan's); waits until it is on screen.
pub fn go_to(desktop: GUID) {
    let since = log_lines().len();
    // Only a switch Explorer dropped is asked for again: one of wingspan's meanwhile fails.
    let no_wingspan_switch = || {
        if let Some(line) = log_lines()
            .get(since..)
            .and_then(|new| new.iter().find(|l| l.starts_with("switch ")).cloned())
        {
            panic!(
                "switch desktop: wingspan switched while the driver's switch to {:08X} was landing: {line}",
                desktop.data1
            );
        }
    };
    for ask in 1..=SWITCH_ASKS {
        if ask > 1 {
            no_wingspan_switch();
        }
        winvd::switch_desktop(desktop).unwrap_or_else(|e| panic!("switch desktop: {e:?}"));
        let wait = if ask == SWITCH_ASKS {
            TIMEOUT
        } else {
            SWITCH_LANDS
        };
        if wait_until(wait, || current() == desktop) {
            if ask > 1 {
                thread::sleep(patient(SWITCH_LOGGED));
                no_wingspan_switch();
                note(format!(
                    "switch desktop: {:08X} on screen after ask {ask}",
                    desktop.data1
                ));
            }
            return;
        }
    }
    panic!(
        "switch desktop: {:08X} not on screen after {SWITCH_ASKS} asks",
        desktop.data1
    );
}

/// What `reset` had to clean up that only a misbehaving wingspan leaves.
pub struct Leftovers {
    pub wingspan: bool,
    /// Desktops carrying the wingspan marker.
    pub marked: usize,
    pub start_menu: bool,
    pub task_view: bool,
    /// The user's `Run` registry value `wingspan` (real per-user state).
    pub run_value: Option<String>,
    /// What clearing an appbar a killed driver left up took (see [`clear_leftover_appbar`]).
    pub appbar: Option<String>,
    /// What putting back a taskbar a killed driver left hiding took ([`clear_leftover_autohide`]).
    pub taskbar: Option<String>,
    /// Test windows the shell's cloak still hid, shown again through `wingspan::cloak`.
    pub cloaked: usize,
}

/// No appbar, Start menu, Task View, wingspan, `Run` value, journal or test windows; one desktop, on screen.
pub fn reset() -> Leftovers {
    // First: a later scenario must not see the work area it left.
    let appbar = clear_leftover_appbar();
    if let Some(what) = &appbar {
        note(format!("reset: {what}"));
    }
    let taskbar = clear_leftover_autohide();
    if let Some(what) = &taskbar {
        note(format!("reset: {what}"));
    }
    let start_menu = start_menu_open();
    if start_menu {
        chord(&[VK_ESCAPE]);
        if !wait_until(TIMEOUT, || !start_menu_open()) {
            panic!("reset: the Start menu does not close");
        }
    }
    let task_view = task_view_open();
    if task_view {
        chord(&[VK_ESCAPE]);
        if !wait_until(TIMEOUT, || !task_view_open()) {
            panic!("reset: Task View does not close");
        }
    }
    // A hand-over's copy no scenario followed may still wait with no window (if it is a wingspan).
    let mut stray = false;
    for pid in handed_over_pids() {
        if process_alive(pid) && exe_name(pid).eq_ignore_ascii_case("wingspan.exe") {
            end_process(pid, Duration::from_millis(500));
            stray = true;
        }
    }
    let running = app_window();
    if let Some(window) = running {
        let pid = window_pid(window);
        // SAFETY: posting to a window; a stale handle just fails.
        let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
        end_process(pid, patient(TIMEOUT));
    }
    // A killed wingspan's keeper may still be showing windows; none outlives its scenario.
    for pid in keeper_pids() {
        // Its exe is the wingspan's own, which the VM's batches name `wingspan-<tag>.exe`.
        if process_alive(pid) && exe_name(pid).to_ascii_lowercase().starts_with("wingspan") {
            end_process(pid, Duration::from_millis(500));
        }
    }
    forget_keepers();
    let run_value = wingspan::autostart::registered();
    if run_value.is_some() {
        wingspan::autostart::remove_run_value().unwrap_or_else(|e| panic!("reset: {e}"));
    }
    let cloaked = show_cloaked_test_windows();
    if let Some(path) = journal_path() {
        for file in [path.clone(), path.with_file_name("cloaked.txt.tmp")] {
            match fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    panic!("reset: delete {}: {e}", file.display())
                }
                _ => {}
            }
        }
    }

    for window in test_windows() {
        // SAFETY: as above.
        let _ = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    if !wait_until(TIMEOUT, || test_windows().is_empty()) {
        panic!("reset: {} test windows did not close", test_windows().len());
    }

    let all = desktops();
    let marked = all
        .iter()
        .filter(|&&d| is_own_desktop_name(&name_of(d)))
        .count();
    let Some(&first) = all.first() else {
        panic!("reset: Windows lists no desktops");
    };
    for &extra in &all[1..] {
        winvd::remove_desktop(extra, first)
            .unwrap_or_else(|e| panic!("reset: remove desktop {extra:?}: {e:?}"));
    }
    winvd::switch_desktop(first).unwrap_or_else(|e| panic!("reset: switch: {e:?}"));
    if !wait_until(TIMEOUT, || desktops() == [first] && current() == first) {
        panic!(
            "reset: still {} desktops, first on screen: {}",
            desktops().len(),
            current() == first
        );
    }
    Leftovers {
        wingspan: running.is_some() || stray,
        marked,
        start_menu,
        task_view,
        run_value,
        appbar,
        taskbar,
        cloaked,
    }
}

/// Shows each test window on this desktop that the shell's cloak hides; how many there were.
fn show_cloaked_test_windows() -> usize {
    let here = current();
    let cloaked: Vec<HWND> = test_windows()
        .into_iter()
        .filter(|&h| hidden_by_shell(h) && desktop_of(h).is_none_or(|d| d == here))
        .collect();
    if cloaked.is_empty() {
        return 0;
    }
    // A fresh Explorer answers "class not registered" for a second or two.
    let mut shell = None;
    wait_until(TIMEOUT, || {
        shell = Shell::connect().ok();
        shell.is_some()
    });
    let Some(shell) = shell else {
        panic!(
            "reset: {} test windows are cloaked and the shell's cloak does not answer",
            cloaked.len()
        );
    };
    for &window in &cloaked {
        let _ = shell.show(window);
    }
    if !wait_until(TIMEOUT, || cloaked.iter().all(|&h| !hidden_by_shell(h))) {
        panic!("reset: test windows stay cloaked after `show`");
    }
    cloaked.len()
}

/// Every foreground change, via an `EVENT_SYSTEM_FOREGROUND` hook on its own thread; one at a time.
pub struct ForegroundLog {
    thread: u32,
    pump: Option<JoinHandle<()>>,
}

static FOREGROUNDS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    FOREGROUNDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(hwnd.0 as isize);
}

impl ForegroundLog {
    pub fn start() -> ForegroundLog {
        FOREGROUNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let (sent, received) = mpsc::channel();
        let pump = thread::spawn(move || {
            // SAFETY: `on_foreground` is a WINEVENTPROC; this thread pumps messages until told.
            let hook = unsafe {
                SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    None,
                    Some(on_foreground),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            };
            // SAFETY: plain query.
            let _ = sent.send((unsafe { GetCurrentThreadId() }, !hook.is_invalid()));
            pump_messages();
            // SAFETY: the hook this thread set.
            let _ = unsafe { UnhookWinEvent(hook) };
        });
        match received.recv_timeout(patient(TIMEOUT)) {
            Ok((thread, true)) => ForegroundLog {
                thread,
                pump: Some(pump),
            },
            Ok((_, false)) => panic!("foreground log: SetWinEventHook failed"),
            Err(e) => panic!("foreground log: {e}"),
        }
    }

    pub fn count(&self) -> usize {
        FOREGROUNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn stop(mut self) -> Vec<HWND> {
        self.end();
        std::mem::take(&mut *FOREGROUNDS.lock().unwrap_or_else(PoisonError::into_inner))
            .into_iter()
            .map(|h| HWND(h as *mut _))
            .collect()
    }

    fn end(&mut self) {
        if let Some(pump) = self.pump.take() {
            // SAFETY: posting to a thread of this driver.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = pump.join();
        }
    }
}

impl Drop for ForegroundLog {
    fn drop(&mut self) {
        self.end();
    }
}

/// How the log names a window: `hwnd=0x…`.
pub fn log_id(w: &TestWindow) -> String {
    format!("hwnd={:#x}", w.hwnd().0 as usize)
}

/// Lines starting with `verb` about the window logged as `id` (`enter failed …` counts as `enter`).
pub fn logged(verb: &str, id: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.split(' ').next() == Some(verb) && l.split(' ').any(|t| t == id))
        .collect()
}

/// `None` if the window was in front without asking; an error for any invalid focus note.
pub fn focus_requests(line: &str) -> Result<Option<Vec<u64>>, String> {
    ensure!(
        (line.starts_with("enter ") && !line.starts_with("enter failed"))
            || line.starts_with("leave "),
        "not an enter or leave line: {line:?}"
    );
    let field = |name: &str| line.split(' ').find_map(|t| t.strip_prefix(name));
    let (outcome, list) = match (field("focus="), field("requests_ms=")) {
        (None, None) => return Ok(None),
        (Some(outcome), Some(list)) => (outcome, list),
        _ => return Err(format!("focus= without requests_ms= or back: {line:?}")),
    };
    let requests = list
        .split(',')
        .filter(|ms| !ms.is_empty())
        .map(|ms| {
            ms.parse()
                .map_err(|_| format!("bad requests_ms in {line:?}"))
        })
        .collect::<Result<Vec<u64>, String>>()?;
    match outcome {
        "asked" => ensure!(!requests.is_empty(), "focus=asked but no request: {line:?}"),
        "not_granted" => {}
        _ => return Err(format!("unknown focus= value in {line:?}")),
    }
    Ok(Some(requests))
}

/// Every request within wingspan's budget after the switch, and not too many.
pub fn requests_within_budget(line: &str) -> Result<(), String> {
    let requests = focus_requests(line)?.unwrap_or_default();
    let budget = FOCUS_BUDGET.as_millis() as u64;
    ensure!(
        requests.len() <= FOCUS_REQUESTS as usize && requests.iter().all(|&ms| ms < budget),
        "focus requests {requests:?} ms after the switch, want at most {FOCUS_REQUESTS} within {budget} ms: {line:?}"
    );
    Ok(())
}

/// The one Windows desktop, the screens, and the test windows visible on each screen.
pub struct Start {
    pub desktop: GUID,
    pub screens: Vec<Screen>,
    /// Each screen's device name with the test windows visible on it.
    pub visible: Vec<(String, Vec<HWND>)>,
}

impl Start {
    /// A set-up error if the reset left more than one Windows desktop.
    pub fn now() -> Start {
        let all = desktops();
        let [desktop] = all[..] else {
            panic!(
                "set-up: {} Windows desktops after the reset, want one",
                all.len()
            );
        };
        let screens = screens();
        let visible = screens
            .iter()
            .map(|screen| (screen.device.clone(), visible_on(screen.rect, None)))
            .collect();
        Start {
            desktop,
            screens,
            visible,
        }
    }
}

/// Tries for a set-up that rests on the guest's timing (see [`set_up_tries`]).
pub const SET_UP_TRIES: u32 = 3;

/// `Ok(Err(why))`: the guest was too slow (retried; says nothing of wingspan); `Err` fails.
pub fn set_up_tries<T>(
    s: &Start,
    attempt: impl FnMut() -> Result<Result<T, String>, String>,
) -> Result<T, String> {
    set_up_tries_n(s, SET_UP_TRIES, attempt)
}

/// [`set_up_tries`] with `tries` tries, for a set-up the VM misses more often than not.
pub fn set_up_tries_n<T>(
    s: &Start,
    tries: u32,
    mut attempt: impl FnMut() -> Result<Result<T, String>, String>,
) -> Result<T, String> {
    let mut missed = Vec::new();
    for round in 1..=tries {
        match attempt()? {
            Ok(made) => return Ok(made),
            Err(why) => {
                note(format!("set-up try {round} of {tries} missed: {why}"));
                missed.push(why);
                wait_for(TIMEOUT, || at_start(s))
                    .map_err(|e| format!("after set-up try {round}: {e}"))?;
            }
        }
    }
    Err(format!(
        "set-up: missed in all {tries} tries: {}",
        missed.join("; ")
    ))
}

/// A space's number as wingspan logs it (`space=<n>`).
pub type SpaceNo = u64;

/// Each edge within a pixel (DPI rounding).
pub fn near(a: RECT, b: RECT) -> bool {
    near_by(a, b, 1)
}

/// Each edge within `slack` pixels.
pub fn near_by(a: RECT, b: RECT, slack: u32) -> bool {
    [
        (a.left, b.left),
        (a.top, b.top),
        (a.right, b.right),
        (a.bottom, b.bottom),
    ]
    .iter()
    .all(|(x, y)| x.abs_diff(*y) <= slack)
}

/// Zero-sized: on no space.
pub fn is_empty(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    let known = unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok();
    known && (rect.right <= rect.left || rect.bottom <= rect.top)
}

/// Every edge of `frame` at or beyond `screen`'s, within a pixel (M11 may push it past).
pub fn covers(frame: RECT, screen: RECT) -> bool {
    frame.left <= screen.left + 1
        && frame.top <= screen.top + 1
        && frame.right >= screen.right - 1
        && frame.bottom >= screen.bottom - 1
}

/// Width and height of a rectangle.
pub fn size_of_rect(r: RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

/// The value of `name=` in a log line.
pub fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    line.split(' ')
        .find_map(|t| t.strip_prefix(prefix.as_str()))
}

/// Lines whose first word is `verb` and second the window logged as `id` (no `enter failed`).
pub fn lines_about(verb: &str, id: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| {
            let mut words = l.split(' ');
            words.next() == Some(verb) && words.next() == Some(id)
        })
        .collect()
}

/// `enter <id> …` lines.
pub fn enter_lines(id: &str) -> Vec<String> {
    lines_about("enter", id)
}

/// `leave <id> …` lines.
pub fn leave_lines(id: &str) -> Vec<String> {
    lines_about("leave", id)
}

/// The space of the last `enter <id> screen=… space=<n>` line.
pub fn entered_space(id: &str) -> Result<SpaceNo, String> {
    let lines = enter_lines(id);
    lines
        .last()
        .and_then(|l| field(l, "space"))
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("no `enter {id} screen=… space=<n>` line: {lines:?}"))
}

/// The last `leave <id> reason=<why>` line.
pub fn left_by(id: &str, why: &str) -> Result<String, String> {
    let lines = leave_lines(id);
    lines
        .last()
        .filter(|l| field(l, "reason") == Some(why))
        .cloned()
        .ok_or_else(|| format!("no `leave {id} reason={why}` line last: {lines:?}"))
}

/// `space shown screen=<device> …` lines, oldest first.
pub fn shown_lines(device: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("space shown ") && field(l, "screen") == Some(device))
        .collect()
}

/// A screen's spaces, left to right, each with whether it is full screen, and the one shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Strip {
    pub spaces: Vec<(SpaceNo, bool)>,
    pub shown: SpaceNo,
}

/// `spaces: <device> [<n>n, <n>f, …] shown=<n>`.
fn parse_strip(line: &str, device: &str) -> Option<Strip> {
    let rest = line
        .strip_prefix("spaces: ")?
        .strip_prefix(device)?
        .strip_prefix(" [")?;
    let (list, shown) = rest.split_once("] shown=")?;
    let spaces = list
        .split(", ")
        .filter(|one| !one.is_empty())
        .map(|one| {
            let (number, kind) = one.split_at(one.len().checked_sub(1)?);
            let full = match kind {
                "n" => false,
                "f" => true,
                _ => return None,
            };
            Some((number.parse().ok()?, full))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Strip {
        spaces,
        shown: shown.trim().parse().ok()?,
    })
}

/// What wingspan's last `spaces:` line for the screen `device` says.
pub fn strip_of(device: &str) -> Option<Strip> {
    log_lines()
        .iter()
        .rev()
        .find_map(|l| parse_strip(l, device))
}

/// The screen's strip, waited for until it is `want`.
pub fn strip_is(device: &str, want: &Strip) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let now = strip_of(device);
        ensure!(
            now.as_ref() == Some(want),
            "the last `spaces: {device}` line says {now:?}, want {want:?}"
        );
        Ok(())
    })
}

/// `%LOCALAPPDATA%\wingspan\cloaked.txt` of the scenario's wingspan.
pub fn journal_path() -> Option<PathBuf> {
    app_local().map(|local| local.join("wingspan").join("cloaked.txt"))
}

/// The journal's entries; none if there is no file.
pub fn journal() -> Vec<Entry> {
    journal_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .map(|text| parse_journal(&text))
        .unwrap_or_default()
}

/// One Windows desktop, as wingspan must leave it while it runs.
pub fn one_desktop() -> Result<(), String> {
    let all = desktops();
    ensure!(all.len() == 1, "{} Windows desktops, want one", all.len());
    Ok(())
}

/// The test windows visible on the screen `screen` (its rectangle), all but `except`.
pub fn visible_on(screen: RECT, except: Option<HWND>) -> Vec<HWND> {
    test_windows()
        .into_iter()
        .filter(|&h| Some(h) != except && is_window_visible(h))
        .filter(|&h| screen_of(h).is_some_and(|s| s.rect == screen))
        .collect()
}

/// For a message: a window's title and handle.
pub fn named(window: HWND) -> String {
    format!("{:?} ({:#x})", window_title(window), window.0 as usize)
}

/// When [`full_screen`] first saw each window full screen (see [`leave_by_api`]).
static ENTERED: Mutex<Vec<(isize, Instant)>> = Mutex::new(Vec::new());

/// Past [`FILL_SETTLE`], so a maximize by a program is not taken for the app fighting the enter.
const SETTLE_MARGIN: Duration = Duration::from_millis(300);

/// Full screen: normal, framing its screen, shown and focused, its screen's other test windows hidden.
pub fn full_screen(w: &TestWindow) -> Result<SpaceNo, String> {
    full_screen_beside(w, &[])
}

/// [`full_screen`], where `hidden_elsewhere` are on another screen's hidden spaces.
pub fn full_screen_beside(
    w: &TestWindow,
    hidden_elsewhere: &[&TestWindow],
) -> Result<SpaceNo, String> {
    let id = log_id(w);
    let check = || -> Result<SpaceNo, String> {
        ensure!(
            !w.is_maximized(),
            "the window is maximized, not full screen"
        );
        let (frame, screen) = (w.frame(), w.monitor());
        ensure!(
            covers(frame, screen),
            "the window's frame {frame:?} does not cover its screen {screen:?}"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        one_desktop()?;
        for other in test_windows() {
            if other == w.hwnd() || !is_window_visible(other) || is_empty(other) {
                continue;
            }
            if owns(other, w.hwnd()) {
                ensure!(!is_cloaked(other), "its owner {} is cloaked", named(other));
            } else if screen_of(other).is_some_and(|s| s.rect == screen) && owns(w.hwnd(), other) {
                ensure!(!is_cloaked(other), "{} of its own is cloaked", named(other));
            } else if screen_of(other).is_some_and(|s| s.rect == screen) {
                ensure!(
                    hidden_by_shell(other),
                    "{} on its screen is not cloaked",
                    named(other)
                );
            } else if !hidden_elsewhere.iter().any(|h| h.hwnd() == other) {
                ensure!(
                    !is_cloaked(other),
                    "{} on another screen is cloaked",
                    named(other)
                );
            }
        }
        // The enter's line comes last: until then an earlier one names a space that is gone.
        let lines = log_lines();
        let last = lines.iter().rfind(|l| {
            l.starts_with(&format!("enter {id} ")) || l.starts_with(&format!("leave {id} "))
        });
        ensure!(
            last.is_none_or(|l| l.starts_with("enter ")),
            "no `enter {id}` line since {last:?}"
        );
        entered_space(&id)
    };
    let space = wait_for(TIMEOUT, check)?;
    ENTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((w.hwnd().0 as isize, Instant::now()));
    holds(FOCUS_HOLD, || check().map(|_| ()))
        .map_err(|e| format!("right after it was full screen: {e}"))?;
    Ok(space)
}

/// A program maximizing the window; full screen, that leaves once [`FILL_SETTLE`] is past.
pub fn leave_by_api(w: &TestWindow) {
    let seen = ENTERED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .find(|(h, _)| *h == w.hwnd().0 as isize)
        .map(|&(_, at)| at);
    // Not entered through `full_screen` (e.g. a set-up undone): wait the whole settle from now.
    let since = seen.map_or(Duration::ZERO, |at| at.elapsed());
    thread::sleep((FILL_SETTLE + SETTLE_MARGIN).saturating_sub(since));
    w.show(SW_MAXIMIZE);
}

/// Every visible test window on `w`'s screen shown, but `hidden`, which the cloak hides.
pub fn screen_shown(w: &TestWindow, hidden: &[&TestWindow]) -> Result<(), String> {
    for other in visible_on(w.monitor(), Some(w.hwnd())) {
        if hidden.iter().any(|h| h.hwnd() == other) {
            ensure!(hidden_by_shell(other), "{} is not cloaked", named(other));
        } else {
            ensure!(!is_cloaked(other), "{} is still cloaked", named(other));
        }
    }
    Ok(())
}

/// Left full screen by a toggle: framed at `old` again, shown and focused, its screen's windows shown.
pub fn left_full_screen(w: &TestWindow, old: RECT) -> Result<String, String> {
    left_full_screen_except(w, old, &[])
}

/// [`left_full_screen`], where `still_hidden` stay on a space not shown.
pub fn left_full_screen_except(
    w: &TestWindow,
    old: RECT,
    still_hidden: &[&TestWindow],
) -> Result<String, String> {
    left_toggled(w, Some(old), still_hidden, "toggle")
}

/// [`left_full_screen`], logged with `reason=<why>` (`win-down`: wingspan took `Win+↓`).
pub fn left_full_screen_by(w: &TestWindow, old: RECT, why: &str) -> Result<String, String> {
    left_toggled(w, Some(old), &[], why)
}

/// [`left_full_screen`] wherever the window ends (a scenario that never noted its old frame).
pub fn left_full_screen_anywhere(w: &TestWindow) -> Result<String, String> {
    left_toggled(w, None, &[], "toggle")
}

fn left_toggled(
    w: &TestWindow,
    old: Option<RECT>,
    still_hidden: &[&TestWindow],
    why: &str,
) -> Result<String, String> {
    let id = log_id(w);
    let line = wait_for(TIMEOUT, || {
        ensure!(!w.is_maximized(), "the window is still maximized");
        let frame = w.frame();
        if let Some(old) = old {
            ensure!(
                near(frame, old),
                "the window's frame is {frame:?}, want {old:?} as before full screen"
            );
        } else {
            ensure!(
                !covers(frame, w.monitor()),
                "the window's frame {frame:?} still covers its screen"
            );
        }
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        screen_shown(w, still_hidden)?;
        one_desktop()?;
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        left_by(&id, why)
    })?;
    keeps_focus(w)?;
    Ok(line)
}

/// Nothing (the shell, or wingspan) takes the focus away right after.
fn keeps_focus(w: &TestWindow) -> Result<(), String> {
    holds(FOCUS_HOLD, || {
        ensure!(
            foreground() == w.hwnd(),
            "the window lost the focus (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
}

/// Samples windows' cloak every poll on a thread of its own, from `start` until `stop`.
pub struct CloakWatch {
    stop: Arc<AtomicBool>,
    seen: Option<JoinHandle<Vec<String>>>,
}

impl CloakWatch {
    pub fn start(windows: &[&TestWindow]) -> CloakWatch {
        let stop = Arc::new(AtomicBool::new(false));
        let watched: Vec<(isize, String)> = windows
            .iter()
            .map(|w| (w.hwnd().0 as isize, w.title().to_owned()))
            .collect();
        let stopping = Arc::clone(&stop);
        let seen = thread::spawn(move || {
            let started = Instant::now();
            let mut seen = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                for (raw, title) in &watched {
                    if hidden_by_shell(HWND(*raw as *mut _)) {
                        seen.push(format!(
                            "{title:?} cloaked {} ms in",
                            started.elapsed().as_millis()
                        ));
                    }
                }
                thread::sleep(poll_interval());
            }
            seen
        });
        CloakWatch {
            stop,
            seen: Some(seen),
        }
    }

    /// An error naming the first times a watched window was seen cloaked.
    pub fn stop(mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        let seen = self
            .seen
            .take()
            .map(|t| t.join().unwrap_or_default())
            .unwrap_or_default();
        ensure!(
            seen.is_empty(),
            "seen cloaked {} times: {:?}",
            seen.len(),
            &seen[..seen.len().min(5)]
        );
        Ok(())
    }
}

impl Drop for CloakWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.seen.take() {
            let _ = t.join();
        }
    }
}

/// As at the start: one desktop, the same screens, no test window cloaked, nothing journaled.
pub fn finish(s: &Start) -> Result<(), String> {
    wait_for(LET_GO, || at_start(s)).map_err(|e| format!("at the end: {e}"))
}

pub fn at_start(s: &Start) -> Result<(), String> {
    let now = desktops();
    ensure!(
        now == [s.desktop],
        "Windows desktops {}, want only {}",
        order(&now),
        order(&[s.desktop])
    );
    ensure!(
        current() == s.desktop,
        "the Windows desktop on screen is not the one at the start"
    );
    let cloaked: Vec<String> = test_windows()
        .into_iter()
        .filter(|&h| hidden_by_shell(h))
        .map(named)
        .collect();
    ensure!(cloaked.is_empty(), "test windows cloaked: {cloaked:?}");
    let listed = journal();
    ensure!(listed.is_empty(), "the journal still lists {listed:?}");
    let open = test_windows();
    for (device, windows) in &s.visible {
        for &window in windows.iter().filter(|w| open.contains(w)) {
            ensure!(
                is_window_visible(window) && !is_cloaked(window),
                "{} on {device} at the start is no longer shown",
                named(window)
            );
        }
    }
    let screens = screens();
    ensure!(
        screens == s.screens,
        "screens {screens:?}, want {:?} as at the start",
        s.screens
    );
    Ok(())
}

/// The colour on screen at `at`, as 0xRRGGBB (DWM's composition: thumbnails too).
pub fn colour_at(at: POINT) -> u32 {
    // SAFETY: the screen's device context, released at once.
    let colour = unsafe {
        let dc = GetDC(HWND::default());
        let colour = GetPixel(dc, at.x, at.y);
        ReleaseDC(HWND::default(), dc);
        colour.0
    };
    ((colour & 0xFF) << 16) | (colour & 0xFF00) | ((colour >> 16) & 0xFF)
}

/// The latest card per window that wingspan logged for `device` since its last `overview: open`.
pub fn overview_cards(device: &str) -> Vec<(HWND, RECT)> {
    let lines = log_lines();
    let from = lines
        .iter()
        .rposition(|l| l.starts_with("overview: open "))
        .map_or(lines.len(), |i| i + 1);
    let mut cards: Vec<(HWND, RECT)> = Vec::new();
    for line in &lines[from..] {
        let Some((screen, hwnd, at)) = card_line(line) else {
            continue;
        };
        if screen != device {
            continue;
        }
        let card = (hwnd, at);
        match cards.iter_mut().find(|c| c.0 == card.0) {
            Some(known) => *known = card,
            None => cards.push(card),
        }
    }
    cards
}

/// The cards wingspan last laid out on `device` since its last `overview: open`: those its latest `cards` line counts.
pub fn overview_cards_now(device: &str) -> Result<Vec<(HWND, RECT)>, String> {
    let lines = log_lines();
    let from = lines
        .iter()
        .rposition(|l| l.starts_with("overview: open "))
        .map_or(lines.len(), |i| i + 1);
    let head = format!("overview: cards screen={device} n=");
    let at = lines[from..]
        .iter()
        .rposition(|l| l.starts_with(&head))
        .map(|i| from + i)
        .ok_or_else(|| format!("no `{head}…` line since the last open"))?;
    let n: usize = lines[at]
        .strip_prefix(&head)
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("unreadable cards line: {:?}", lines[at]))?;
    let cards: Vec<(HWND, RECT)> = lines[at + 1..]
        .iter()
        .filter_map(|l| card_line(l))
        .filter(|c| c.0 == device)
        .take(n)
        .map(|c| (c.1, c.2))
        .collect();
    ensure!(
        cards.len() == n,
        "{device}'s cards line counts {n}, {} card lines follow it",
        cards.len()
    );
    Ok(cards)
}

/// `overview: card screen=<device> hwnd=<0x…> at=<rect>`.
fn card_line(line: &str) -> Option<(&str, HWND, RECT)> {
    let rest = line.strip_prefix("overview: card ")?;
    let field = |name: &str| rest.split(' ').find_map(|w| w.strip_prefix(name));
    let hwnd = field("hwnd=")?.strip_prefix("0x")?;
    let hwnd = usize::from_str_radix(hwnd, 16).ok()?;
    Some((
        field("screen=")?,
        HWND(hwnd as *mut _),
        rect(field("at=")?)?,
    ))
}

/// A screen's Spaces bar as wingspan logged it.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub expanded: bool,
    pub shown: usize,
    pub labels: Vec<String>,
    pub ids: Vec<u64>,
    /// The collapsed bar's are its labels.
    pub previews: Vec<RECT>,
    pub plus: Option<RECT>,
    /// Per space, the windows it holds (none before wingspan logged them).
    pub windows: Vec<Vec<usize>>,
}

impl Bar {
    /// Space `space` holds `window`.
    pub fn holds(&self, space: usize, window: HWND) -> bool {
        self.windows
            .get(space)
            .is_some_and(|all| all.contains(&(window.0 as usize)))
    }
}

/// The latest `overview: bar` line wingspan logged for `device` since its last `overview: open`.
pub fn overview_bar(device: &str) -> Result<Bar, String> {
    let lines = log_lines();
    let from = lines
        .iter()
        .rposition(|l| l.starts_with("overview: open "))
        .map_or(lines.len(), |i| i + 1);
    let prefix = format!("overview: bar screen={device} ");
    let line = lines[from..]
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix(&prefix))
        .ok_or_else(|| format!("no `{prefix}…` line since the last open"))?;
    parse_bar(line).ok_or_else(|| format!("unreadable bar line: {line:?}"))
}

/// `expanded=<bool> shown=<i> labels=<a|b> ids=<id|id> previews=<rect;rect> plus=<rect|none> windows=<0x…,0x…|…>`; a label may hold spaces.
fn parse_bar(line: &str) -> Option<Bar> {
    let rest = line.strip_prefix("expanded=")?;
    let (expanded, rest) = rest.split_once(" shown=")?;
    let (shown, rest) = rest.split_once(" labels=")?;
    let (labels, rest) = rest.rsplit_once(" ids=")?;
    let (ids, rest) = rest.split_once(" previews=")?;
    let (previews, rest) = rest.split_once(" plus=")?;
    let (plus, windows) = rest.split_once(" windows=").unwrap_or((rest, ""));
    let list = |text: &str, by: char| -> Vec<String> {
        let parts = text.split(by).map(str::to_owned);
        parts.filter(|p| !p.is_empty()).collect()
    };
    let ids: Option<Vec<u64>> = list(ids, '|').iter().map(|id| id.parse().ok()).collect();
    let previews: Option<Vec<RECT>> = list(previews, ';').iter().map(|r| rect(r)).collect();
    let plus = match plus {
        "none" => None,
        r => Some(rect(r)?),
    };
    let hex = |h: &str| usize::from_str_radix(h.strip_prefix("0x")?, 16).ok();
    let windows: Option<Vec<Vec<usize>>> = match windows {
        "" => Some(Vec::new()),
        all => all
            .split('|')
            .map(|space| list(space, ',').iter().map(|h| hex(h)).collect())
            .collect(),
    };
    Some(Bar {
        expanded: expanded.parse().ok()?,
        shown: shown.parse().ok()?,
        labels: list(labels, '|'),
        ids: ids?,
        previews: previews?,
        plus,
        windows: windows?,
    })
}

/// `l,t,r,b`, as every log line gives a rect.
pub fn rect(text: &str) -> Option<RECT> {
    let v: Vec<i32> = text
        .split(',')
        .map(|v| v.parse().ok())
        .collect::<Option<_>>()?;
    let &[left, top, right, bottom] = v.as_slice() else {
        return None;
    };
    Some(RECT {
        left,
        top,
        right,
        bottom,
    })
}

/// `--shoot <dir>`: where [`shoot`] saves the virtual screen.
static SHOTS: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The scenario running, for the shots' file names.
static SCENARIO: Mutex<String> = Mutex::new(String::new());

pub fn set_shots(dir: Option<PathBuf>) {
    *SHOTS.lock().unwrap_or_else(PoisonError::into_inner) = dir;
}

pub fn set_scenario(name: &str) {
    *SCENARIO.lock().unwrap_or_else(PoisonError::into_inner) = name.to_owned();
}

/// With `--shoot`: the virtual screen as `<dir>\<scenario>-<name>.bmp`; a failure is only noted.
pub fn shoot(name: &str) {
    let Some(dir) = SHOTS.lock().unwrap_or_else(PoisonError::into_inner).clone() else {
        return;
    };
    let scenario = SCENARIO
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut file = String::new();
    for c in scenario.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            file.push(c);
        } else if !file.ends_with('-') {
            file.push('-');
        }
    }
    let path = dir.join(format!("{}-{name}.bmp", file.trim_end_matches('-')));
    let saved = fs::create_dir_all(&dir)
        .map_err(|e| e.to_string())
        .and_then(|()| virtual_screen_bmp())
        .and_then(|bmp| fs::write(&path, bmp).map_err(|e| e.to_string()));
    match saved {
        Ok(()) => note(format!("shot: {}", path.display())),
        Err(e) => note(format!("shot {}: {e}", path.display())),
    }
}

/// A 32-bit bottom-up BMP file of every screen, as composed.
fn virtual_screen_bmp() -> Result<Vec<u8>, String> {
    // SAFETY: GDI objects made here and freed before returning; the buffer fits the bitmap.
    unsafe {
        let (x, y) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        let (w, h) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        );
        if w <= 0 || h <= 0 {
            return Err(format!("virtual screen {w}x{h}"));
        }
        let screen = GetDC(HWND::default());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(memory, bitmap);
        let copied = BitBlt(memory, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        SelectObject(memory, old);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(memory);
        ReleaseDC(HWND::default(), screen);
        copied.map_err(|e| format!("BitBlt: {e}"))?;
        if lines != h {
            return Err(format!("GetDIBits gave {lines} of {h} lines"));
        }
        let size = 54 + pixels.len() as u32;
        let mut file = Vec::with_capacity(size as usize);
        file.extend_from_slice(b"BM");
        for v in [size, 0, 54, 40] {
            file.extend_from_slice(&v.to_le_bytes());
        }
        for v in [w, h] {
            file.extend_from_slice(&v.to_le_bytes());
        }
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&32u16.to_le_bytes());
        for v in [0, pixels.len() as u32, 2835, 2835, 0, 0] {
            file.extend_from_slice(&v.to_le_bytes());
        }
        file.extend_from_slice(&pixels);
        Ok(file)
    }
}
