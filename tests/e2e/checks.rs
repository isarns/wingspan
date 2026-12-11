//! Waiting, the desktops, the app's log, and the checks scenarios share.

use std::fs;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, PostMessageW, PostThreadMessageW, WINEVENT_OUTOFCONTEXT, WM_CLOSE,
    WM_QUIT,
};
use windows::core::GUID;
use wingspan::decide::{FOCUS_BUDGET, FOCUS_REQUESTS, is_own_desktop_name, own_desktop_name};

use crate::driver::*;
use crate::input::*;
use crate::windows::*;

/// How long a freshly started wingspan may take to log `ready:`, and the
/// driver to create a test window. The x64 exes run emulated on the ARM64
/// VM; a new exe's first start, and its first window, are slow.
pub const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// How long after an enter the own desktop may take to reach its place
/// (the late reorder runs a second after the enter).
pub const REORDER_WAIT: Duration = Duration::from_secs(3);
/// How long anything else may take before the driver gives up on it.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// How long the driver watches for something that must not happen.
pub const OBSERVE: Duration = Duration::from_secs(2);
/// How long a window wingspan just focused must keep the focus.
pub const FOCUS_HOLD: Duration = Duration::from_millis(300);
/// How long wingspan's log must go without a new line before the driver
/// takes wingspan to have caught up with what it was given (see
/// [`log_goes_quiet`]).
pub const LOG_QUIET: Duration = Duration::from_millis(1500);
/// How long the driver waits for that quiet before it gives up on it.
pub const LOG_QUIET_TIMEOUT: Duration = Duration::from_secs(15);

// --------------------------------------------------------------- helpers

/// How often the driver looks again while it waits (`--poll-ms`), in ms.
static POLL_MS: AtomicU64 = AtomicU64::new(10);

/// Sets how often the driver looks again while it waits.
pub fn set_poll_interval(interval: Duration) {
    POLL_MS.store(interval.as_millis().max(1) as u64, Ordering::Relaxed);
}

/// The pause between two looks while the driver waits for something.
pub fn poll_interval() -> Duration {
    Duration::from_millis(POLL_MS.load(Ordering::Relaxed))
}

/// `--patience`: how many times longer the driver waits for something to
/// happen than its timeouts say (1: as they say).
static PATIENCE: AtomicU32 = AtomicU32::new(1);

/// Sets `--patience` (at least 1).
pub fn set_patience(factor: u32) {
    PATIENCE.store(factor.max(1), Ordering::Relaxed);
}

/// How long the driver waits for something to happen whose timeout is
/// `timeout`: `timeout` times `--patience`. Every wait for an outcome (an
/// end state, a window appearing, a ready line) goes through here; how
/// long something must keep holding ([`holds`]) and the clock windows of
/// the timing set-ups do not: they are what is being checked.
pub fn patient(timeout: Duration) -> Duration {
    timeout.saturating_mul(PATIENCE.load(Ordering::Relaxed))
}

/// Polls `cond` until it holds (true) or `timeout` (made [`patient`])
/// passes (false). The last look starts after the deadline, so a driver
/// thread that was not run for a while in the middle of a look never
/// fails a condition that held by then.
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

/// Polls `check` until it passes or `timeout` (made [`patient`]) passes;
/// then the error is its last complaint. As in [`wait_until`], the last
/// look starts after the deadline.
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

/// `check` passes within [`TIMEOUT`] and then keeps passing for [`OBSERVE`].
pub fn settles(mut check: impl FnMut() -> Result<(), String>) -> Result<(), String> {
    wait_for(TIMEOUT, &mut check)?;
    holds(OBSERVE, check)
}

/// The log of the wingspan the current scenario started (see
/// [`app_log`]) as it is now; empty if it started none.
pub fn log_text() -> String {
    app_log()
        .and_then(|path| fs::read_to_string(path).ok())
        .unwrap_or_default()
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

/// Waits until wingspan's log has had no new line for [`LOG_QUIET`];
/// returns how long that took. An error if it still gets new lines after
/// [`LOG_QUIET_TIMEOUT`].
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

/// When (ms after wingspan started, as its log says) it logged the first
/// line starting with `verb` about the window logged as `id`.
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

/// What wingspan should call the app of the test windows this exe hosts:
/// it has no version resource, so its file name without the extension.
pub fn test_app_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| panic!("the driver's own exe name"))
}

// ---------------------------------------------------------------- desktops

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

/// Switches to `desktop` and waits until it is on screen.
pub fn go_to(desktop: GUID) {
    winvd::switch_desktop(desktop).unwrap_or_else(|e| panic!("switch desktop: {e:?}"));
    if !wait_until(TIMEOUT, || current() == desktop) {
        panic!("switch desktop: {:08X} not on screen", desktop.data1);
    }
}

/// What `reset` had to clean up that only a misbehaving wingspan leaves.
pub struct Leftovers {
    /// A wingspan was running.
    pub wingspan: bool,
    /// Desktops carrying the wingspan marker.
    pub marked: usize,
    /// The Start menu was open.
    pub start_menu: bool,
    /// The user's `Run` registry value `wingspan` (real per-user state).
    pub run_value: Option<String>,
}

/// Back to a known state: no Start menu, no wingspan running, no `Run`
/// value `wingspan`, no test windows, only the first desktop, and that
/// desktop on screen.
pub fn reset() -> Leftovers {
    let start_menu = start_menu_open();
    if start_menu {
        chord(&[VK_ESCAPE]);
        if !wait_until(TIMEOUT, || !start_menu_open()) {
            panic!("reset: the Start menu does not close");
        }
    }
    // A copy a hand-over started that no scenario followed may still wait
    // for its turn, with no window yet (only a wingspan: the id may be
    // another program's by now).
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
    let run_value = wingspan::autostart::registered();
    if run_value.is_some() {
        wingspan::autostart::remove_run_value().unwrap_or_else(|e| panic!("reset: {e}"));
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
        run_value,
    }
}

/// Every window that became the foreground window while it ran, in
/// order: an `EVENT_SYSTEM_FOREGROUND` hook on a thread of its own, so
/// even a moment in the foreground is seen. One at a time.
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
            // SAFETY: `on_foreground` matches WINEVENTPROC; this thread
            // pumps messages until it is told to quit.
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

    /// How many foreground changes it has seen so far.
    pub fn count(&self) -> usize {
        FOREGROUNDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Stops recording and returns what it saw.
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

// ----------------------------------------------------- scenario checks

/// How the log names a window: `hwnd=0x…`.
pub fn log_id(w: &TestWindow) -> String {
    format!("hwnd={:#x}", w.hwnd().0 as usize)
}

/// The log lines starting with `verb` (`enter`, `leave`, `forget`)
/// about the window logged as `id` (`enter failed …` lines count as
/// `enter`).
pub fn logged(verb: &str, id: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.split(' ').next() == Some(verb) && l.split(' ').any(|t| t == id))
        .collect()
}

/// The focus requests an enter or leave line reports (`focus=asked
/// requests_ms=0,21`: ms after the switch), or `None` if it reports none
/// (the window was in front without asking). Anything else is an error:
/// not a finished enter or leave line, `focus=` and `requests_ms=` not
/// together, a value that does not parse, or `focus=asked` with no
/// request.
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

/// Fails unless every focus request `line` reports came within wingspan's
/// budget after the switch, and there were not too many; or if the line's
/// focus note does not parse (see [`focus_requests`]).
pub fn requests_within_budget(line: &str) -> Result<(), String> {
    let requests = focus_requests(line)?.unwrap_or_default();
    let budget = FOCUS_BUDGET.as_millis() as u64;
    ensure!(
        requests.len() <= FOCUS_REQUESTS as usize && requests.iter().all(|&ms| ms < budget),
        "focus requests {requests:?} ms after the switch, want at most {FOCUS_REQUESTS} within {budget} ms: {line:?}"
    );
    Ok(())
}

/// Where a scenario begins: the desktop on screen (home for the windows
/// it opens) and every desktop, in order.
pub struct Start {
    pub home: GUID,
    pub desktops: Vec<GUID>,
}

impl Start {
    pub fn now() -> Start {
        Start {
            home: current(),
            desktops: desktops(),
        }
    }
}

/// How many times a scenario tries a set-up that rests on the guest's
/// timing (see [`set_up_tries`]).
pub const SET_UP_TRIES: u32 = 3;

/// Runs a set-up that rests on the guest's timing up to [`SET_UP_TRIES`]
/// times. `attempt` returns `Ok(Ok(made))` when the set-up came out as the
/// scenario needs; `Ok(Err(why))` when the guest was too slow for it (it
/// closes what it made first); `Err` when the scenario itself failed (then
/// nothing is tried again). After a miss, the desktops must be back as at
/// the start `s` before the next try; each miss is noted. A set-up miss
/// says nothing about wingspan; what is checked after the set-up stays as
/// strict as ever.
pub fn set_up_tries<T>(
    s: &Start,
    attempt: impl FnMut() -> Result<Result<T, String>, String>,
) -> Result<T, String> {
    set_up_tries_n(s, SET_UP_TRIES, attempt)
}

/// [`set_up_tries`], with up to `tries` tries: for a set-up the test VM
/// misses more often than not.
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

/// Where wingspan puts a new own desktop, given the desktops just before
/// the enter: right of `home` (Windows makes it at the end of the row; the
/// late reorder moves it a second later).
pub fn own_desktop_place(before: &[GUID], home: GUID, own: GUID) -> Vec<GUID> {
    let mut want = before.to_vec();
    match want.iter().position(|&d| d == home) {
        Some(home_at) => want.insert(home_at + 1, own),
        None => want.push(own),
    }
    want
}

/// Waits for `w` to have its own desktop: one new desktop, named after the
/// app, on screen, holding `w` maximized and focused. Then waits (up to
/// [`REORDER_WAIT`]) for that desktop to reach its place right of home
/// (see [`own_desktop_place`]) with the window and the user still on it,
/// and checks the focus stays on `w`. `before` lists the desktops just
/// before the maximize.
pub fn entered(w: &TestWindow, home: GUID, before: &[GUID]) -> Result<GUID, String> {
    let name = own_desktop_name(w.app());
    let own = wait_for(TIMEOUT, || {
        ensure!(w.is_maximized(), "the window is not maximized");
        let now = desktops();
        let new: Vec<GUID> = now
            .iter()
            .copied()
            .filter(|d| !before.contains(d))
            .collect();
        let [own] = new[..] else {
            return Err(format!("{} new desktops, want 1", new.len()));
        };
        ensure!(before.contains(&home), "home is gone");
        ensure!(
            desktop_of(w.hwnd()) == Some(own),
            "the window is not on its own desktop"
        );
        ensure!(current() == own, "its own desktop is not on screen");
        let named = name_of(own);
        ensure!(
            named == name,
            "own desktop is named {named:?}, want {name:?}"
        );
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(own)
    })?;
    let want = own_desktop_place(before, home, own);
    wait_for(REORDER_WAIT, || {
        let now = desktops();
        ensure!(
            now == want,
            "desktops {}, want {} (home {:08X})",
            order(&now),
            order(&want),
            home.data1
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(own),
            "the window left its own desktop"
        );
        ensure!(current() == own, "its own desktop left the screen");
        Ok(())
    })?;
    keeps_focus(w)?;
    Ok(own)
}

/// The focus stays on `w` for a moment: nothing (the shell after a
/// switch, or wingspan itself) takes it away right after.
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

/// Waits for `w` to be back: restored, on `home`, home on screen, `w`
/// focused, the desktops exactly `want`, and `w` at `rect` if given.
pub fn back_home(
    w: &TestWindow,
    home: GUID,
    want: &[GUID],
    rect: Option<RECT>,
) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(!w.is_maximized(), "the window is still maximized");
        let now = desktops();
        ensure!(
            now == want,
            "desktops {}, want {}",
            order(&now),
            order(want)
        );
        ensure!(
            desktop_of(w.hwnd()) == Some(home),
            "the window is not on home"
        );
        ensure!(current() == home, "home is not on screen");
        if let Some(rect) = rect {
            let at = w.rect();
            ensure!(at == rect, "the window is at {at:?}, want {rect:?}");
        }
        ensure!(
            foreground() == w.hwnd(),
            "the window is not focused (foreground: {})",
            foreground_text()
        );
        Ok(())
    })
    .and_then(|()| keeps_focus(w))
}

/// The end of every scenario that ran wingspan: the desktops are those
/// it started with, none carries the wingspan marker, home is on screen.
pub fn finish(s: &Start) -> Result<(), String> {
    wait_for(TIMEOUT, || at_start(s)).map_err(|e| format!("at the end: {e}"))
}

pub fn at_start(s: &Start) -> Result<(), String> {
    let now = desktops();
    ensure!(
        now == s.desktops,
        "desktops {}, want {}",
        order(&now),
        order(&s.desktops)
    );
    let marked = marked();
    ensure!(
        marked.is_empty(),
        "{} desktops carry the wingspan marker",
        marked.len()
    );
    ensure!(current() == s.home, "home is not on screen");
    Ok(())
}
