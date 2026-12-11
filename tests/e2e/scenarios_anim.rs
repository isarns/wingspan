//! The scenarios for the Mac-style animation (`animation = mac`): the
//! enter's grow, the leave's freeze-frame hand-over, the overlay they
//! show, and every way they end early (see `wingspan::anim`).
//!
//! In the test VM (no GPU) these judge correctness only: end states, the
//! overlay's life, the log. How fast or smooth the motion is cannot be
//! judged there (M4 Task 1, F6); it is noted, not checked. An animation
//! that wingspan gave up on (the animation thread's guard, or the engine's
//! watchdog) and finished the instant way passes if the end state is
//! right; such give-ups are counted in the notes. The two scenarios that
//! check one animation run its course (`animated_enter_matches_instant`,
//! `animated_leave_matches_instant`) take a give-up for a set-up miss and
//! try again, at most three times, so a build whose animation always fails
//! cannot pass.

use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT, TRUE, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    ANIMATIONINFO, CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EnumWindows, FindWindowExW, GA_ROOT, GA_ROOTOWNER, GW_OWNER,
    GWL_EXSTYLE, GetAncestor, GetLastActivePopup, GetWindow, GetWindowLongPtrW, IsWindowVisible,
    OBJID_WINDOW, PostThreadMessageW, SPI_GETANIMATION, SPI_GETCLIENTAREAANIMATION,
    SPI_SETANIMATION, SPI_SETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SystemParametersInfoW, WINEVENT_OUTOFCONTEXT, WM_QUIT, WS_EX_APPWINDOW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::{GUID, PCWSTR};
use wingspan::anim::{OVERLAY_CLASS, WATCHDOG};
use wingspan::decide::OPEN_GRACE;
use wingspan::motion::DURATION_MS;

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::scenarios_rules::GRACE_MARGIN;
use crate::windows::*;

/// The settings that pick the Mac-style animation.
const MAC: &str = "animation = mac\n";

/// The log's `anim:` lines, oldest first.
pub fn anim_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("anim:"))
        .collect()
}

/// The log's `anim:` lines about the window logged as `id`.
fn anim_about(id: &str) -> Vec<String> {
    anim_lines()
        .into_iter()
        .filter(|l| l.split(' ').any(|word| word == id))
        .collect()
}

/// The overlay of the wingspan with process id `pid`, if it has one.
pub fn overlay_of(pid: u32) -> Option<HWND> {
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, OVERLAY_CLASS, PCWSTR::null()) }
    {
        if window_pid(next) == pid {
            return Some(next);
        }
        after = next;
    }
    None
}

/// Waits for the overlay of the wingspan `app`, and for its animation
/// thread to say it is ready (until then enters are instant): it makes it
/// when it first reads `animation = mac`.
fn overlay(app: &App) -> Result<HWND, String> {
    wait_for(TIMEOUT, || {
        let overlay =
            overlay_of(app.pid()).ok_or_else(|| "wingspan has no overlay window".to_owned())?;
        ensure!(
            anim_lines().iter().any(|l| l.starts_with("anim: ready")),
            "no `anim: ready` line"
        );
        Ok(overlay)
    })
}

fn visible(window: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindowVisible(window) }.as_bool()
}

fn ex_style(window: HWND) -> u32 {
    // SAFETY: plain query.
    unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 }
}

/// Every top-level window, in Z order.
fn top_level_windows() -> Vec<HWND> {
    unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the `Vec` passed below, alive during the call.
        unsafe { (*(found.0 as *mut Vec<HWND>)).push(window) };
        TRUE
    }
    let mut found: Vec<HWND> = Vec::new();
    // SAFETY: `collect` runs only during this call, while `found` lives.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut found as *mut Vec<HWND> as isize)) };
    found
}

/// The top-level windows of the process `pid`.
fn windows_of(pid: u32) -> Vec<HWND> {
    top_level_windows()
        .into_iter()
        .filter(|&w| window_pid(w) == pid)
        .collect()
}

/// Whether Alt+Tab lists `window` (Raymond Chen's "Which windows appear in
/// the Alt+Tab list?", with Windows 8's cloaking): visible, not cloaked
/// (as a window of another desktop is), not a tool window unless it is an
/// app window, and the last active visible popup of its root owner.
///
/// The shell's rules re-built, not observed: no public API lists what
/// Alt+Tab shows. For the overlay this comes down to a style check (a tool
/// window, not an app window). The same goes for [`has_taskbar_button`].
fn in_alt_tab(window: HWND) -> bool {
    let ex = ex_style(window);
    if !visible(window)
        || is_cloaked(window)
        || (ex & WS_EX_TOOLWINDOW.0 != 0 && ex & WS_EX_APPWINDOW.0 == 0)
    {
        return false;
    }
    // SAFETY: plain queries.
    unsafe {
        let mut walk = GetAncestor(window, GA_ROOTOWNER);
        loop {
            let next = GetLastActivePopup(walk);
            if next == walk || IsWindowVisible(next).as_bool() {
                walk = next;
                break;
            }
            walk = next;
        }
        walk == window
    }
}

/// The windows Alt+Tab lists now (see [`in_alt_tab`]).
fn alt_tab_windows() -> Vec<HWND> {
    top_level_windows()
        .into_iter()
        .filter(|&w| in_alt_tab(w))
        .collect()
}

/// Whether the taskbar shows a button for `window` ("Managing Taskbar
/// Buttons": a visible window that is an app window, or that has no owner
/// and is neither a tool window nor one that is never activated). Re-built,
/// like [`in_alt_tab`]: for the overlay, a style check.
fn has_taskbar_button(window: HWND) -> bool {
    let ex = ex_style(window);
    // SAFETY: plain query.
    let owned = unsafe { GetWindow(window, GW_OWNER) }.is_ok_and(|owner| !owner.is_invalid());
    visible(window)
        && (ex & WS_EX_APPWINDOW.0 != 0
            || (!owned && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0))
}

/// How long [`look_until`] pauses between two looks.
const LOOK_EVERY: Duration = Duration::from_millis(1);

/// Polls `cond` every [`LOOK_EVERY`] until it holds (true) or `timeout`
/// (made [`patient`]) passes (false): for something that lasts only a few
/// compositor frames.
/// It sleeps between looks instead of spinning: the guest has four
/// processors, and a driver spinning on one of them (re-reading the whole
/// log every turn, in [`overlay_gone_after_kill`]) takes time from
/// wingspan's animation thread, whose latency these scenarios judge. A
/// millisecond loses nothing: the Mac sees the guest at about 30 frames a
/// second, and Rust's sleep uses a high-resolution timer on Windows.
fn look_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + patient(timeout);
    while Instant::now() < end {
        if cond() {
            return true;
        }
        thread::sleep(LOOK_EVERY);
    }
    cond()
}

// ------------------------------------------------- shows, hides, cloaks

static EVENTS: Mutex<Vec<(u32, isize)>> = Mutex::new(Vec::new());

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((event, window.0 as isize));
    }
}

/// Every window shown, hidden, cloaked or uncloaked while it runs, in the
/// order Windows reported them: out-of-context hooks on a thread of its
/// own, whose queue gets each event as it happens, whichever process it
/// comes from.
struct WindowEvents {
    thread: u32,
    pump: Option<JoinHandle<()>>,
}

impl WindowEvents {
    fn start() -> WindowEvents {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let (sent, received) = mpsc::channel();
        let pump = thread::spawn(move || {
            // SAFETY: `on_event` matches WINEVENTPROC; this thread pumps
            // messages until it is told to quit.
            let hooks = [
                (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
                (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
            ]
            .map(|(first, last)| unsafe {
                SetWinEventHook(
                    first,
                    last,
                    None,
                    Some(on_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                )
            });
            let hooked = hooks.iter().all(|hook| !hook.is_invalid());
            // SAFETY: plain query.
            let _ = sent.send((unsafe { GetCurrentThreadId() }, hooked));
            pump_messages();
            for hook in hooks {
                // SAFETY: a hook this thread set (an invalid one just fails).
                let _ = unsafe { UnhookWinEvent(hook) };
            }
        });
        match received.recv_timeout(patient(TIMEOUT)) {
            Ok((thread, true)) => WindowEvents {
                thread,
                pump: Some(pump),
            },
            Ok((_, false)) => panic!("window events: SetWinEventHook failed"),
            Err(e) => panic!("window events: {e}"),
        }
    }

    /// Stops recording; returns what it saw: (event, window).
    fn stop(mut self) -> Vec<(u32, isize)> {
        self.end();
        std::mem::take(&mut *EVENTS.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn end(&mut self) {
        if let Some(pump) = self.pump.take() {
            // SAFETY: posting to a thread of this driver.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = pump.join();
        }
    }
}

impl Drop for WindowEvents {
    fn drop(&mut self) {
        self.end();
    }
}

/// An event list for an error message, the overlay and the window named.
fn describe_events(events: &[(u32, isize)], overlay: HWND, w: HWND) -> String {
    let named: Vec<String> = events
        .iter()
        .map(|&(event, window)| {
            let what = match event {
                e if e == EVENT_OBJECT_SHOW => "shown",
                e if e == EVENT_OBJECT_HIDE => "hidden",
                e if e == EVENT_OBJECT_CLOAKED => "cloaked",
                e if e == EVENT_OBJECT_UNCLOAKED => "uncloaked",
                _ => "?",
            };
            let who = if window == overlay.0 as isize {
                "overlay"
            } else if window == w.0 as isize {
                "window"
            } else {
                "other"
            };
            format!("{who} {what}")
        })
        .collect();
    named.join(", ")
}

// ------------------------------------------------- what the log tells

/// The value of `name=` in a log line, if it has one. Words end at a space,
/// a colon or a semicolon, so `stage=EnterMoved: the window closed or hid;
/// instant` reads `EnterMoved` (unlike `scenarios_switches::field`, which
/// splits at spaces only).
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split([' ', ':', ';'])
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
}

/// One animation as wingspan's log tells it (see `wingspan::anim`): the
/// engine's `anim: asked`, the animation thread's `anim: shown`, its last
/// line (`anim: enter done`, `… cut`, or `anim: failed` before it came
/// up), the engine's `anim: abort` or `anim: watchdog` if it ended it
/// early, and the engine's `anim: over`.
#[derive(Debug, Default, Clone)]
struct Told {
    seq: u64,
    /// `enter` or `leave`.
    what: String,
    asked: String,
    shown: Option<String>,
    end: Option<String>,
    abort: Option<String>,
    watchdog: Option<String>,
    over: Option<String>,
}

impl Told {
    /// How the engine ended it: `done`, `instant`, `released`.
    fn how(&self) -> &str {
        self.over
            .as_deref()
            .and_then(|l| field(l, "how"))
            .unwrap_or("")
    }

    /// What ended it, as the engine's `over` line says (`Done`, `Abort`,
    /// `Watchdog`, `Failed`, `Ended`).
    fn cause(&self) -> &str {
        self.over
            .as_deref()
            .and_then(|l| field(l, "cause"))
            .unwrap_or("")
    }

    /// It ran its course: the overlay went by itself after the switch.
    fn done(&self) -> bool {
        self.how() == "done"
    }

    /// wingspan gave up on it and finished the instant way: the animation
    /// thread could not go on or its guard took it down (`Failed`), or the
    /// engine's watchdog did. Counted, not a failure; a set-up miss where
    /// a scenario checks the animation itself (see [`gave_up_miss`]).
    fn gave_up(&self) -> bool {
        self.how() == "instant" && matches!(self.cause(), "Failed" | "Watchdog")
    }

    /// The engine ended it early because the window changed, or wingspan
    /// quit or stopped.
    fn aborted(&self) -> bool {
        self.cause() == "Abort"
    }

    /// How long its overlay was up, as the animation thread says.
    fn up_ms(&self) -> Option<u64> {
        self.end
            .as_deref()
            .and_then(|l| field(l, "up_ms"))
            .and_then(|v| v.parse().ok())
    }

    /// From the maximize to the grow's end, as the animation thread says
    /// (an enter that reached its end).
    fn total_ms(&self) -> Option<u64> {
        self.end
            .as_deref()
            .and_then(|l| field(l, "ms"))
            .and_then(|v| v.parse().ok())
    }

    /// One word for a note: how it ended.
    fn outcome(&self) -> String {
        match (self.how(), self.cause()) {
            ("done", _) => "done".to_owned(),
            ("", _) => "not over".to_owned(),
            (how, cause) => format!("{how}/{cause}"),
        }
    }
}

/// The animations of the window logged as `id` in `lines`, in the order
/// they were asked for. Lines are tied to their animation by `seq=`,
/// whatever their order: the animation thread can log `anim: shown`
/// before the engine, descheduled after handing the animation over, gets
/// to log `anim: asked`.
fn told(lines: &[String], id: &str) -> Vec<Told> {
    let about = |l: &&String| l.starts_with("anim: ") && l.split(' ').any(|word| word == id);
    let seq_of = |l: &String| field(l, "seq").and_then(|v| v.parse::<u64>().ok());
    let mut all: Vec<Told> = lines
        .iter()
        .filter(about)
        .filter(|l| l.starts_with("anim: asked "))
        .filter_map(|l| {
            Some(Told {
                seq: seq_of(l)?,
                what: field(l, "what").unwrap_or("").to_owned(),
                asked: l.clone(),
                ..Told::default()
            })
        })
        .collect();
    for line in lines.iter().filter(about) {
        let Some(seq) = seq_of(line) else {
            continue;
        };
        if line.starts_with("anim: asked ") {
            continue;
        }
        let Some(one) = all.iter_mut().find(|t| t.seq == seq) else {
            continue;
        };
        let slot = if line.starts_with("anim: shown ") {
            &mut one.shown
        } else if line.starts_with("anim: abort ") {
            &mut one.abort
        } else if line.starts_with("anim: watchdog ") {
            &mut one.watchdog
        } else if line.starts_with("anim: over ") {
            &mut one.over
        } else {
            &mut one.end
        };
        *slot = Some(line.clone());
    }
    all
}

/// A count of how `all` ended, and the times they took, for a note:
/// `N animations: D done, G gave up, A aborted; enter ms […], up_ms […];
/// move_ms […]; composed/refreshes […]`.
fn tally(all: &[Told]) -> String {
    let count = |f: fn(&Told) -> bool| all.iter().filter(|t| f(t)).count();
    let totals: Vec<String> = all
        .iter()
        .filter_map(|t| t.total_ms())
        .map(|ms| ms.to_string())
        .collect();
    let ups: Vec<String> = all
        .iter()
        .filter_map(|t| t.up_ms())
        .map(|ms| ms.to_string())
        .collect();
    let of_end = |name: &str| -> Vec<String> {
        all.iter()
            .filter_map(|t| field(t.end.as_deref()?, name).map(str::to_owned))
            .collect()
    };
    let composed: Vec<String> = of_end("composed")
        .iter()
        .zip(of_end("refreshes"))
        .map(|(c, r)| format!("{c}/{r}"))
        .collect();
    format!(
        "{} animations: {} done, {} gave up, {} aborted; enter ms (maximize to the grow's end) [{}]; overlay up_ms [{}]; move_ms [{}]; composed/refreshes [{}]",
        all.len(),
        count(Told::done),
        count(Told::gave_up),
        count(Told::aborted),
        totals.join(","),
        ups.join(","),
        of_end("move_ms").join(","),
        composed.join(",")
    )
}

/// Waits until every animation of `id` asked for since log line `since`
/// is over (its `anim: over` line), and returns them.
fn all_over(id: &str, since: usize) -> Result<Vec<Told>, String> {
    wait_for(TIMEOUT, || {
        let lines = log_lines().split_off(since.min(log_lines().len()));
        let all = told(&lines, id);
        let open: Vec<u64> = all
            .iter()
            .filter(|t| t.over.is_none())
            .map(|t| t.seq)
            .collect();
        ensure!(open.is_empty(), "animations {open:?} not over yet: {all:?}");
        Ok(all)
    })
}

/// An animation that ran its course: its lines in order, the overlay up
/// across the window's move and the switch (Windows' own reports in
/// `events`: the overlay shown, the window cloaked, uncloaked, the overlay
/// hidden, once each), and, for an enter, every edge going the one way to
/// the maximized frame, and the move's time and DWM's counts in its last
/// line. One wingspan gave up on is no such animation: the callers try
/// their set-up again (see [`Told::gave_up`]). Returns a note.
fn ran_its_course(
    t: &Told,
    lines: &[String],
    switch_to: GUID,
    events: &[(u32, isize)],
    overlay: HWND,
    w: HWND,
) -> Result<String, String> {
    ensure!(t.done(), "the {} did not run its course: {t:?}", t.what);
    let end = t.end.as_deref().unwrap_or("");
    ensure!(
        end.starts_with(&format!("anim: {} done ", t.what)),
        "its last line is not `{} done`: {t:?}",
        t.what
    );
    if t.what == "enter" {
        ensure!(
            field(end, "monotonic") == Some("true") && field(end, "reached") == Some("true"),
            "the grow did not go one way to the maximized frame: {end}"
        );
        ensure!(
            field(end, "move_ms").is_some_and(|v| v.parse::<u64>().is_ok())
                && field(end, "composed").is_some()
                && field(end, "refreshes").is_some(),
            "the grow's last line does not say how long the move took and what DWM composed (`move_ms=`, `composed=`, `refreshes=`): {end}"
        );
    }
    let at = |line: &Option<String>| {
        line.as_ref()
            .and_then(|l| lines.iter().position(|x| x == l))
    };
    let switch = lines
        .iter()
        .position(|l| l.starts_with(&format!("switch to={switch_to:?} ")));
    ensure!(
        at(&t.shown).is_some() && at(&t.shown) < switch && switch < at(&t.end),
        "want `anim: shown`, the switch, the last line in that order: {lines:?}"
    );
    let ours: Vec<(u32, isize)> = events
        .iter()
        .copied()
        .filter(|&(_, window)| window == overlay.0 as isize || window == w.0 as isize)
        .collect();
    let story = describe_events(&ours, overlay, w);
    let first = |event: u32, window: HWND| {
        ours.iter()
            .position(|&(e, h)| e == event && h == window.0 as isize)
    };
    let up = first(EVENT_OBJECT_SHOW, overlay);
    let cloaked = first(EVENT_OBJECT_CLOAKED, w);
    let uncloaked = first(EVENT_OBJECT_UNCLOAKED, w);
    let down = first(EVENT_OBJECT_HIDE, overlay);
    ensure!(
        up.is_some() && up < cloaked && cloaked < uncloaked && uncloaked < down,
        "want the overlay shown, the window cloaked (moved) and uncloaked (the switch), the overlay hidden, in that order: {story}"
    );
    let overlay_events = ours
        .iter()
        .filter(|&&(_, h)| h == overlay.0 as isize)
        .count();
    ensure!(
        overlay_events == 2,
        "want the overlay shown and hidden once: {story}"
    );
    Ok(format!("{end}; {story}"))
}

/// The enter or leave line without its own desktop and the focus note
/// (which says how the focus came, not where it ended).
fn shape(line: &str, own: GUID) -> String {
    line.replace(&format!("{own:?}"), "<own>")
        .split(" focus=")
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Whether the overlay is down now: hidden, or drawing nothing (the
/// engine took its thumbnail down: an `anim: over … taken_down=true` line
/// for the window logged as `id` from log line `since` on). The overlay
/// has no content of its own: without its thumbnail nothing of it shows.
///
/// `IsWindowVisible` alone is not the check: when the animation thread
/// hangs in a DWM call (seen on a CPU-starved guest), the engine takes the
/// thumbnail down at once, but the hide waits for that thread (only the
/// thread that owns a window can hide it), so the overlay reads as
/// visible, drawing nothing, until the thread wakes.
fn overlay_down(overlay: HWND, id: &str, since: usize) -> bool {
    !visible(overlay)
        || log_lines().get(since..).is_some_and(|new| {
            new.iter().any(|l| {
                l.starts_with("anim: over ")
                    && l.split(' ').any(|word| word == id)
                    && field(l, "taken_down") == Some("true")
            })
        })
}

/// Whether Windows reported the overlay shown and, after its last show,
/// hidden again, in `events` (`None`: it was never shown).
fn came_up_and_went_down(events: &[(u32, isize)], overlay: HWND) -> Option<bool> {
    let mine: Vec<u32> = events
        .iter()
        .filter(|&&(_, h)| h == overlay.0 as isize)
        .map(|&(e, _)| e)
        .collect();
    let last_up = mine.iter().rposition(|&e| e == EVENT_OBJECT_SHOW)?;
    Some(mine[last_up..].contains(&EVENT_OBJECT_HIDE))
}

/// A number from `seed` (xorshift), for moments to try at random; the
/// seed is noted, so a run can be told apart.
fn next_random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

/// A seed from the clock.
fn random_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64)
        | 1
}

/// An enter of the window logged as `id` that wingspan ended because the
/// window closed before anything was done for it (`anim: abort …
/// stage=EnterAsked: the window closed or hid`, from log line `since` on)
/// is not carried out on the dead window: no `enter` line of any kind
/// (`enter …`, `enter failed …`) about it follows the abort. Returns
/// whether such an abort came.
fn no_enter_after_closed_abort(id: &str, since: usize) -> Result<bool, String> {
    let lines = log_lines().split_off(since.min(log_lines().len()));
    let abort = format!("anim: abort {id} ");
    let Some(at) = lines.iter().position(|l| {
        l.starts_with(&abort)
            && field(l, "stage") == Some("EnterAsked")
            && l.contains("the window closed or hid")
    }) else {
        return Ok(false);
    };
    let enters: Vec<&String> = lines[at..]
        .iter()
        .filter(|l| l.split(' ').next() == Some("enter") && l.split(' ').any(|w| w == id))
        .collect();
    ensure!(
        enters.is_empty(),
        "aborted before anything was done, because the window closed, yet entered: {enters:?}"
    );
    Ok(true)
}

/// An enter of the window logged as `id` that wingspan ended because the
/// window closed while it grew on its own desktop (`anim: abort …
/// stage=EnterMoved: the window closed or hid`, from log line `since` on)
/// is undone without a switch, as the instant path ends open, maximize,
/// close: no `switch to=` line follows the abort (the user never sees the
/// empty own desktop), and the enter is logged as failed. Returns whether
/// such an abort came.
fn no_switch_after_moved_close_abort(id: &str, since: usize) -> Result<bool, String> {
    let lines = log_lines().split_off(since.min(log_lines().len()));
    let abort = format!("anim: abort {id} ");
    let Some(at) = lines.iter().position(|l| {
        l.starts_with(&abort)
            && field(l, "stage") == Some("EnterMoved")
            && l.contains("the window closed or hid")
    }) else {
        return Ok(false);
    };
    let after = &lines[at..];
    let switches: Vec<&String> = after
        .iter()
        .filter(|l| l.starts_with("switch to="))
        .collect();
    ensure!(
        switches.is_empty(),
        "closed during the grow, yet wingspan switched desktops: {switches:?}"
    );
    ensure!(
        after
            .iter()
            .any(|l| l.starts_with(&format!("enter failed {id} "))),
        "closed during the grow, but no `enter failed` line: {after:?}"
    );
    Ok(true)
}

/// Waits until the log has `anim: shown` for the window logged as `id`
/// from log line `since` on (looking every [`LOOK_EVERY`]); whether it
/// came.
fn shown_since(id: &str, since: usize) -> bool {
    let shown = format!("anim: shown {id} ");
    look_until(TIMEOUT, || {
        log_lines()
            .get(since..)
            .is_some_and(|new| new.iter().any(|l| l.starts_with(&shown)))
    })
}

// --------------------------------------------------------------- scenarios

/// One round of [`animated_enter_matches_instant`] or
/// [`animated_leave_matches_instant`]: how it ended, and what the log and
/// Windows told of it.
struct Round {
    /// The enter or leave line (its own desktop and the focus note aside,
    /// see [`shape`]), and the window's frame after it.
    end: (String, RECT),
    own: GUID,
    /// The animations asked for (none with `animation = off`).
    all: Vec<Told>,
    /// What Windows reported from just before the action to its end.
    events: Vec<(u32, isize)>,
    /// The log from just before the action.
    lines: Vec<String>,
}

impl Round {
    /// Its one animation, of the kind `what` (`enter`, `leave`).
    fn only(&self, what: &str) -> Result<&Told, String> {
        match &self.all[..] {
            [t] if t.what == what => Ok(t),
            all => Err(format!("want one {what} animation: {all:?}")),
        }
    }

    /// With `animation = off`: no `anim:` line came with it.
    fn no_animation(&self) -> Result<(), String> {
        let anim: Vec<&String> = self
            .lines
            .iter()
            .filter(|l| l.starts_with("anim:"))
            .collect();
        ensure!(anim.is_empty(), "`anim:` lines {anim:?}");
        Ok(())
    }
}

/// A set-up miss: wingspan gave up on `t` (see [`Told::gave_up`]) and
/// finished it the instant way, so it shows nothing of the animation a
/// scenario checks.
fn gave_up_miss(t: &Told) -> String {
    format!(
        "wingspan gave up on the {} ({}) and finished it the instant way: {:?}",
        t.what,
        t.cause(),
        t.end
    )
}

/// `w` (logged as `id`, restored at `restored`) maximized and restored
/// again, with `mac` (`animation = mac`) or not, the enter recorded: see
/// [`animated_enter_matches_instant`].
fn enter_round(
    w: &TestWindow,
    s: &Start,
    id: &str,
    restored: RECT,
    mac: bool,
) -> Result<Round, String> {
    if foreground() != w.hwnd() {
        w.activate();
    }
    let before = log_lines().len();
    let events = WindowEvents::start();
    maximize_by_api(w);
    let own = entered(w, s.home, &s.desktops)?;
    let maximized = w.rect();
    // Recording stops once the animation is over: the overlay hides two
    // compositor frames after the switch, which `entered` may see before
    // that.
    let all = if mac {
        all_over(id, before)?
    } else {
        Vec::new()
    };
    let events = events.stop();
    let lines = log_lines().split_off(before);
    let enter = lines
        .iter()
        .find(|l| l.starts_with(&format!("enter {id} ")))
        .ok_or_else(|| format!("no enter line: {lines:?}"))?;
    let end = (shape(enter, own), maximized);
    restore_by_api(w);
    back_home(w, s.home, &s.desktops, Some(restored))
        .map_err(|e| format!("after the restore: {e}"))?;
    Ok(Round {
        end,
        own,
        all,
        events,
        lines,
    })
}

/// `w` (logged as `id`, restored at `restored`) maximized and restored
/// again, with `mac` (`animation = mac`) or not, the leave recorded: see
/// [`animated_leave_matches_instant`].
fn leave_round(
    w: &TestWindow,
    s: &Start,
    id: &str,
    restored: RECT,
    mac: bool,
) -> Result<Round, String> {
    if foreground() != w.hwnd() {
        w.activate();
    }
    maximize_by_api(w);
    let own = entered(w, s.home, &s.desktops)?;
    let before = log_lines().len();
    let events = WindowEvents::start();
    restore_by_api(w);
    back_home(w, s.home, &s.desktops, Some(restored))
        .map_err(|e| format!("after the restore: {e}"))?;
    let all = if mac {
        all_over(id, before)?
    } else {
        Vec::new()
    };
    let events = events.stop();
    let lines = log_lines().split_off(before);
    let leave = lines
        .iter()
        .find(|l| l.starts_with(&format!("leave {id} ")))
        .ok_or_else(|| format!("no leave line: {lines:?}"))?;
    let end = (shape(leave, own), w.rect());
    Ok(Round {
        end,
        own,
        all,
        events,
        lines,
    })
}

/// With `animation = mac`, an enter is a grow over the instant path, and
/// ends exactly as the instant path does. The same window is maximized
/// and restored with `animation = off`, then with `mac` (a settings
/// reload): both times it gets its own desktop right of home, on screen,
/// maximized to the same frame and focused, with the same enter line (its
/// own desktop and the focus note aside), and restored it is back home at
/// its old place, focused. With `off` wingspan has no overlay and logs no
/// `anim:` line. With `mac` the grow must run its course:
///
/// - The log: `anim: shown` before the switch, then `anim: enter done`
///   saying every edge went one way to the maximized frame
///   (`monotonic=true reached=true`), with the move's time and DWM's
///   counts, and `anim: over … how=done`.
/// - What Windows reported, in order: the overlay shown, then the window
///   cloaked (moved to its own desktop), then uncloaked (the switch), then
///   the overlay hidden; once each.
///
/// A grow wingspan gave up on (see [`Told::gave_up`]) is a set-up miss:
/// the `mac` round is tried again, at most `SET_UP_TRIES` times, so a
/// build whose grow always fails cannot pass. The total time (maximize to
/// the grow's end) is noted, not judged.
pub fn animated_enter_matches_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e animated enter");
    let id = log_id(&w);
    let restored = w.rect();
    ensure!(
        overlay_of(app.pid()).is_none(),
        "off: wingspan has an overlay window"
    );
    let off = enter_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    off.no_animation().map_err(|e| format!("off: {e}"))?;
    app.write_settings(MAC)?;
    let overlay = overlay(&app)?;
    let (mac, ran) = set_up_tries(&s, || {
        let mac = enter_round(&w, &s, &id, restored, true).map_err(|e| format!("mac: {e}"))?;
        let t = mac.only("enter").map_err(|e| format!("mac: {e}"))?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let ran = ran_its_course(t, &mac.lines, mac.own, &mac.events, overlay, w.hwnd())
            .map_err(|e| format!("mac: {e}"))?;
        Ok(Ok((mac, ran)))
    })?;
    ensure!(
        off.end == mac.end,
        "the ends differ: off {:?}, mac {:?}",
        off.end,
        mac.end
    );
    note(ran);
    note(tally(&mac.all));
    finish(&s)
}

/// With `animation = mac`, a restore's leave is a freeze-frame hand-over
/// and ends exactly as the instant path does. The same window is entered,
/// then restored with `animation = off`, and again with `mac`: both times
/// it is back home at its old place, focused, with the same leave line
/// (the focus note aside). With `off` no `anim:` line comes with the
/// leave. With `mac` the freeze-frame must run its course:
///
/// - The log: `anim: shown` before the switch home, then `anim: leave
///   done`, and `anim: over … how=done`.
/// - The overlay was up across the move and the switch: Windows reported
///   the overlay shown, then the window cloaked (moved home, which is not
///   on screen yet), then uncloaked (the switch home), then the overlay
///   hidden; once each.
///
/// A leave wingspan gave up on (see [`Told::gave_up`]) is a set-up miss:
/// the `mac` round is tried again, at most `SET_UP_TRIES` times. Windows
/// shrinks the window itself on its own desktop before wingspan acts on
/// the restore (its second look, `RESTORE_SETTLE` later), so there is no
/// shrinking rectangle to check.
pub fn animated_leave_matches_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e animated leave");
    let id = log_id(&w);
    let restored = w.rect();
    let off = leave_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    off.no_animation().map_err(|e| format!("off: {e}"))?;
    app.write_settings(MAC)?;
    let overlay = overlay(&app)?;
    let (mac, ran) = set_up_tries(&s, || {
        let mac = leave_round(&w, &s, &id, restored, true).map_err(|e| format!("mac: {e}"))?;
        let t = mac.only("leave").map_err(|e| format!("mac: {e}"))?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let ran = ran_its_course(t, &mac.lines, s.home, &mac.events, overlay, w.hwnd())
            .map_err(|e| format!("mac: {e}"))?;
        Ok(Ok((mac, ran)))
    })?;
    ensure!(
        off.end == mac.end,
        "the ends differ: off {:?}, mac {:?}",
        off.end,
        mac.end
    );
    note(ran);
    finish(&s)
}

/// The overlay, while it shows an animation, is click-through and
/// invisible to the shell's window lists: what is under the middle of the
/// monitor is not the overlay, Alt+Tab would not list it, and it has no
/// taskbar button (see [`in_alt_tab`], [`has_taskbar_button`]; the same
/// rules find the test window in both). It is caught on screen by watching
/// it from the maximize on, up to five enters.
///
/// `WindowFromPoint` is the real check: it asks Windows what a click there
/// would hit. The Alt+Tab and taskbar checks are style checks (a tool
/// window that is never activated, not an app window), the rules re-built:
/// no public API lists what Alt+Tab or the taskbar shows.
pub fn overlay_is_click_through_and_not_in_alt_tab(ctx: &Ctx) -> Result<(), String> {
    const TRIES: u32 = 5;
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let w = TestWindow::open("e2e overlay");
    let overlay = overlay(&app)?;
    ensure!(
        !visible(overlay),
        "the overlay is on screen while nothing is entered"
    );
    ensure!(
        in_alt_tab(w.hwnd()) && has_taskbar_button(w.hwnd()),
        "set-up: the rules do not find the test window in Alt+Tab ({}) with a taskbar button ({})",
        in_alt_tab(w.hwnd()),
        has_taskbar_button(w.hwnd())
    );
    let monitor = w.monitor();
    let middle = POINT {
        x: (monitor.left + monitor.right) / 2,
        y: (monitor.top + monitor.bottom) / 2,
    };
    let mut caught = None;
    let mut missed = Vec::new();
    for round in 1..=TRIES {
        if foreground() != w.hwnd() {
            w.activate();
        }
        maximize_by_api(&w);
        if look_until(TIMEOUT, || visible(overlay)) {
            // SAFETY: plain queries.
            let under = unsafe { GetAncestor(WindowFromPoint(middle), GA_ROOT) };
            let listed = alt_tab_windows().contains(&overlay);
            let button = has_taskbar_button(overlay);
            if visible(overlay) {
                caught = Some((round, under, listed, button));
            } else {
                missed.push(round);
            }
        } else {
            missed.push(round);
        }
        entered(&w, s.home, &s.desktops).map_err(|e| format!("round {round}: {e}"))?;
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, None)
            .map_err(|e| format!("round {round}, after the restore: {e}"))?;
        if caught.is_some() {
            break;
        }
    }
    let Some((round, under, listed, button)) = caught else {
        return Err(format!(
            "the overlay was never seen on screen through the checks in {TRIES} enters"
        ));
    };
    ensure!(
        under != overlay,
        "the window under the middle of the monitor is the overlay: it is not click-through"
    );
    ensure!(!listed, "Alt+Tab would list the overlay");
    ensure!(!button, "the overlay would have a taskbar button");
    let ex = ex_style(overlay);
    ensure!(
        ex & (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) == WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0,
        "the overlay's extended style {ex:#010x} is not layered and transparent"
    );
    note(format!(
        "caught on screen in round {round} (missed in {missed:?}); under the middle: {}; extended style {ex:#010x}",
        describe(under)
    ));
    finish(&s)
}

/// wingspan is killed while an enter's grow is on screen (the real enter,
/// killed the moment the log says `anim: shown`, while the overlay is
/// seen up; tried again until a kill lands so, at most ten times): no
/// window of the dead process is left, the overlay with them. The next
/// start removes what the enter left (rule 7): the window is back home,
/// maximized, and nothing is left over.
pub fn overlay_gone_after_kill(ctx: &Ctx) -> Result<(), String> {
    const TRIES: u32 = 10;
    let s = Start::now();
    let w = TestWindow::open("e2e kill during the grow");
    let id = log_id(&w);
    let shown = format!("anim: shown {id} ");
    let mut missed = Vec::new();
    for round in 1..=TRIES {
        let app = App::start_with(&ctx.app, Some(MAC));
        let (pid, overlay) = (app.pid(), overlay(&app)?);
        if w.is_maximized() {
            restore_by_api(&w);
            ensure!(
                wait_until(TIMEOUT, || !w.is_maximized()),
                "round {round}: set-up: the window did not restore"
            );
            // wingspan logs nothing when it sees an untracked window
            // restored; a maximize before it has seen that would be no
            // change to it.
            thread::sleep(OPEN_WAIT);
        }
        if foreground() != w.hwnd() {
            w.activate();
        }
        maximize_by_api(&w);
        let seen = look_until(TIMEOUT, || log_text().contains(&shown));
        let up = visible(overlay);
        app.terminate();
        let lines = log_lines();
        let last = lines
            .iter()
            .rev()
            .find(|l| l.starts_with("anim:") && l.split(' ').any(|word| word == id))
            .cloned();
        let landed = seen && up && last.as_deref().is_some_and(|l| l.starts_with(&shown));

        let gone = Instant::now();
        wait_for(TIMEOUT, || {
            let left = windows_of(pid);
            ensure!(
                left.is_empty(),
                "{} windows of the killed wingspan are left (its overlay among them: {})",
                left.len(),
                left.contains(&overlay)
            );
            Ok(())
        })
        .map_err(|e| format!("round {round}: {e}"))?;
        let gone_ms = gone.elapsed().as_millis();
        // SAFETY: plain query.
        let under = unsafe { WindowFromPoint(w.client_middle()) };
        ensure!(
            window_pid(under) != pid,
            "round {round}: a window of the killed wingspan is on screen"
        );

        // A kill between creating the own desktop and naming it leaves an
        // empty desktop without the marker, which no start can tell from
        // the user's own: removed here, and said.
        let unnamed: Vec<_> = desktops()
            .into_iter()
            .filter(|d| !s.desktops.contains(d) && !marked().contains(d))
            .collect();
        let again = App::start_again(&ctx.app);
        for desktop in &unnamed {
            note(format!(
                "round {round}: the kill left an unnamed desktop {:08X}; removed by the driver",
                desktop.data1
            ));
            let _ = winvd::remove_desktop(*desktop, s.home);
        }
        wait_for(TIMEOUT, || all_home_maximized(&s, &[("the window", &w)]))
            .map_err(|e| format!("round {round}, after the next start: {e}"))?;
        again.quit();
        if landed {
            note(format!(
                "round {round}: killed with the overlay up (last `anim:` line {:?}); the killed wingspan's windows gone {gone_ms} ms later (missed in rounds {missed:?})",
                last.unwrap_or_default()
            ));
            return finish(&s);
        }
        missed.push(round);
    }
    Err(format!(
        "no kill landed while the overlay was up in {TRIES} tries"
    ))
}

/// wingspan is killed at a random moment of an animated enter, ten times:
/// from the moment the log says `anim: shown` for the window, after a
/// random pause of up to the overlay's time on screen (at first
/// [`DURATION_MS`]; once a round's kill came after its animation was over,
/// that animation's `up_ms`, so the next pauses fall while an overlay is
/// up in this guest). Each time no window of the dead process is left,
/// the overlay with them, nothing of it is under the window; the next
/// start removes what the enter left (rule 7): the window is back home,
/// maximized, and nothing is left over. Each kill's moment, and whether
/// the overlay was up just before it, is noted.
///
/// At least one kill must land while the overlay is up. If none of the ten
/// did, up to five more rounds kill the moment `anim: shown` is seen.
pub fn kill_during_animation_leaves_no_overlay(ctx: &Ctx) -> Result<(), String> {
    const ROUNDS: u32 = 10;
    /// Rounds added, each killing at once, while no kill has landed with
    /// the overlay up.
    const MORE: u32 = 5;
    let s = Start::now();
    let w = TestWindow::open("e2e kill during animation");
    let id = log_id(&w);
    let mut seed = random_seed();
    note(format!("seed {seed:#x}"));
    let mut kills = Vec::new();
    let mut span = DURATION_MS;
    let mut landed = 0;
    let mut round = 0;
    while round < ROUNDS || (landed == 0 && round < ROUNDS + MORE) {
        round += 1;
        let app = App::start_with(&ctx.app, Some(MAC));
        let (pid, overlay) = (app.pid(), overlay(&app)?);
        if w.is_maximized() {
            restore_by_api(&w);
            ensure!(
                wait_until(TIMEOUT, || !w.is_maximized()),
                "round {round}: set-up: the window did not restore"
            );
            // wingspan logs nothing when it sees an untracked window
            // restored; a maximize before it has seen that would be no
            // change to it.
            thread::sleep(OPEN_WAIT);
        }
        if foreground() != w.hwnd() {
            w.activate();
        }
        let pause = if round > ROUNDS {
            Duration::ZERO
        } else {
            Duration::from_millis(next_random(&mut seed) % u64::from(span + 1))
        };
        maximize_by_api(&w);
        ensure!(
            shown_since(&id, 0),
            "round {round}: the enter was never animated: {:?}",
            log_lines()
        );
        thread::sleep(pause);
        let up = visible(overlay);
        app.terminate();
        let last = anim_about(&id).last().cloned().unwrap_or_default();
        if up {
            landed += 1;
        } else if let Some(up_ms) = told(&log_lines(), &id)
            .iter()
            .filter(|t| {
                t.end
                    .as_deref()
                    .is_some_and(|l| l.starts_with("anim: enter done "))
            })
            .find_map(Told::up_ms)
        {
            // Over before the kill: the next pauses fall within the time
            // its overlay was up.
            span = u32::try_from(up_ms).unwrap_or(DURATION_MS).min(DURATION_MS);
        }

        wait_for(TIMEOUT, || {
            let left = windows_of(pid);
            ensure!(
                left.is_empty(),
                "{} windows of the killed wingspan are left (its overlay among them: {})",
                left.len(),
                left.contains(&overlay)
            );
            Ok(())
        })
        .map_err(|e| format!("round {round}: {e}"))?;
        // SAFETY: plain query.
        let under = unsafe { WindowFromPoint(w.client_middle()) };
        ensure!(
            window_pid(under) != pid,
            "round {round}: a window of the killed wingspan is on screen"
        );

        // A kill between creating the own desktop and naming it leaves an
        // empty desktop without the marker, which no start can tell from
        // the user's own: removed here, and said.
        let unnamed: Vec<_> = desktops()
            .into_iter()
            .filter(|d| !s.desktops.contains(d) && !marked().contains(d))
            .collect();
        let again = App::start_again(&ctx.app);
        for desktop in &unnamed {
            note(format!(
                "round {round}: the kill left an unnamed desktop {:08X}; removed by the driver",
                desktop.data1
            ));
            let _ = winvd::remove_desktop(*desktop, s.home);
        }
        wait_for(TIMEOUT, || all_home_maximized(&s, &[("the window", &w)]))
            .map_err(|e| format!("round {round}, after the next start: {e}"))?;
        again.quit();
        let last = last.split(" us=").next().unwrap_or_default().to_owned();
        kills.push(format!(
            "{round}: {} ms after `shown`, overlay up {up}, last `{last}`",
            pause.as_millis()
        ));
    }
    note(kills.join("; "));
    ensure!(
        landed > 0,
        "no kill landed while the overlay was up in {round} rounds: {}",
        kills.join("; ")
    );
    finish(&s)
}

/// The window an enter is about to animate dies around it, at moments
/// from just after its maximize to half a second later: M1's
/// `close_during_enter_leaves_nothing` (the driver closes it some ms after
/// maximizing it) with `animation = mac`, and before that windows that
/// destroy themselves on their own thread µs after their maximize, the
/// nearest the driver gets to the thumbnail's registration. After each:
/// the overlay, if Windows reported it shown, was hidden again (or its
/// thumbnail taken down by the engine, see [`overlay_down`]), the desktops
/// are as at the start, at most one `anim: failed` line names the window,
/// an enter aborted because the window died before anything was done for
/// it is dropped (see [`no_enter_after_closed_abort`]), and an enter that
/// went through is followed by its leave. At least one animation must have
/// been under way, and in at least one try Windows must have reported the
/// overlay shown and then hidden again.
///
/// Despite its name, no registration fails here: a failed registration
/// could not be provoked from outside wingspan. The window would have to
/// die between wingspan's look at it and the registration, about a
/// millisecond apart, and the guest's timing wanders more than that (48
/// tries of a search for that moment in the VM: none landed). Where one
/// lands, the checks above cover it. The transition itself (registration
/// failed → `FAILED` before `UP` → the enter the instant way, overlay
/// down) is unit-tested in `wingspan::motion` (`step`).
pub fn thumbnail_failure_goes_instant(ctx: &Ctx) -> Result<(), String> {
    /// How a try's window ends: destroyed by its own thread this many µs
    /// after its maximize, or closed by the driver this many ms after.
    enum Death {
        Own(u64),
        Closed(u64),
    }
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let deaths = [0, 500, 1000, 2000, 4000]
        .map(Death::Own)
        .into_iter()
        .chain([0, 25, 50, 100, 200, 300, 500].map(Death::Closed));
    let mut outcomes = Vec::new();
    let mut under_way = 0;
    let mut up_and_down = 0;
    for (round, death) in deaths.enumerate() {
        let (what, mut w) = match death {
            Death::Own(us) => (
                format!("destroyed {us} µs after"),
                TestWindow::open(&format!("e2e dies {round}")),
            ),
            Death::Closed(ms) => (
                format!("closed {ms} ms after"),
                TestWindow::open(&format!("e2e closed {round}")),
            ),
        };
        let id = log_id(&w);
        let since = log_lines().len();
        let events = WindowEvents::start();
        match death {
            Death::Own(us) => {
                w.maximize_then_destroy(Duration::from_micros(us));
                ensure!(
                    wait_until(TIMEOUT, || !w.exists()),
                    "{what}: the window did not destroy itself"
                );
            }
            Death::Closed(ms) => {
                maximize_by_api(&w);
                thread::sleep(Duration::from_millis(ms));
            }
        }
        w.close();
        let died = Instant::now();
        // Whatever came of it is over, and the overlay is down.
        let all = all_over(&id, since).map_err(|e| format!("{what}: {e}"))?;
        ensure!(
            wait_until(WATCHDOG, || overlay_down(overlay, &id, since)),
            "{what}: the overlay still draws after the window died and every animation of it was over"
        );
        let down_ms = died.elapsed().as_millis();
        let events = events.stop();
        let came = came_up_and_went_down(&events, overlay);
        ensure!(
            came != Some(false) || overlay_down(overlay, &id, since),
            "{what}: Windows reported the overlay shown but not hidden again: {}",
            describe_events(&events, overlay, w.hwnd())
        );
        wait_for(TIMEOUT, || at_start(&s)).map_err(|e| format!("{what}: {e}"))?;
        let dropped =
            no_enter_after_closed_abort(&id, since).map_err(|e| format!("{what}: {e}"))?;
        let about = anim_about(&id);
        let failed: Vec<&String> = about
            .iter()
            .filter(|l| l.starts_with("anim: failed"))
            .collect();
        ensure!(
            failed.len() <= 1,
            "{what}: more than one `anim: failed` line: {about:?}"
        );
        let enters = logged("enter", &id);
        if enters.iter().any(|l| !l.starts_with("enter failed")) {
            wait_for(TIMEOUT, || {
                ensure!(
                    logged("leave", &id).len() == 1,
                    "entered, but no leave line: {:?}",
                    log_lines()
                );
                Ok(())
            })
            .map_err(|e| format!("{what}: {e}"))?;
        }
        if !all.is_empty() {
            under_way += 1;
        }
        if came == Some(true) {
            up_and_down += 1;
        }
        let outcome = match (all.first(), failed.first()) {
            (Some(t), _) => t.outcome(),
            (None, Some(line)) => (*line).clone(),
            (None, None) => "not animated".to_owned(),
        };
        let up = match came {
            Some(true) => "overlay up and down",
            Some(false) => "overlay drawing nothing",
            None => "overlay never up",
        };
        let dropped = if dropped {
            ", enter dropped: the window closed before it began"
        } else {
            ""
        };
        outcomes.push(format!("{what}: {outcome} ({up}, {down_ms} ms{dropped})"));
    }
    note(outcomes.join("; "));
    ensure!(
        under_way > 0,
        "no animation was ever under way: {:?}",
        log_lines()
    );
    ensure!(
        up_and_down > 0,
        "Windows never reported the overlay shown and hidden again: {}",
        outcomes.join("; ")
    );
    finish(&s)
}

/// The window is closed at moments from the overlay's first frame to
/// 300 ms after it, while its enter is animated: the animation ends
/// early, the overlay goes, and the end state is the instant path's:
/// nothing left over, the user on home. It ends one of two ways: with the
/// engine waiting for the animation thread, at once (`anim: abort …
/// closed`, the rest the instant way); with the engine in the middle of
/// a step (the move, the switch), when that step finds the window gone
/// and undoes the enter (`released/Ended`). An enter aborted before
/// anything was done for it (the overlay not up yet) is dropped, not
/// carried out on the dead window (see [`no_enter_after_closed_abort`]);
/// one aborted during the grow, once the window was on its own desktop,
/// is undone without a switch (see [`no_switch_after_moved_close_abort`]).
///
/// At least one of the six closes must land during the grow, on the
/// window's own desktop (stage `EnterMoved`), so that last check is made.
/// The guest's timing decides where a close lands (in the test VM many
/// grows start at their end, which leaves that stage no time), so a round
/// of six where none did is a set-up miss, tried again (at most
/// [`CLOSE_TRIES`] rounds); every other check holds in every round. The
/// stage each abort came in is noted.
pub fn close_during_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let (outcomes, during_grow) = set_up_tries_n(&s, CLOSE_TRIES, || {
        let mut outcomes = Vec::new();
        let mut during_grow = 0;
        for delay in [0, 25, 50, 100, 200, 300] {
            let mut w = TestWindow::open(&format!("e2e close during animation {delay}"));
            let id = log_id(&w);
            let since = log_lines().len();
            maximize_by_api(&w);
            let seen = shown_since(&id, since);
            thread::sleep(Duration::from_millis(delay));
            w.close();
            settles(|| at_start(&s))
                .map_err(|e| format!("closed {delay} ms after the overlay came up: {e}"))?;
            let all = all_over(&id, since).map_err(|e| format!("closed {delay} ms after: {e}"))?;
            ensure!(
                wait_until(TIMEOUT, || overlay_down(overlay, &id, since)),
                "closed {delay} ms after: the overlay is still up"
            );
            let dropped = no_enter_after_closed_abort(&id, since)
                .map_err(|e| format!("closed {delay} ms after: {e}"))?;
            let undone = no_switch_after_moved_close_abort(&id, since)
                .map_err(|e| format!("closed {delay} ms after: {e}"))?;
            if undone {
                during_grow += 1;
            }
            let how: Vec<String> = all
                .iter()
                .map(
                    |t| match t.abort.as_deref().and_then(|l| field(l, "stage")) {
                        Some(stage) => format!("{} at {stage}", t.outcome()),
                        None => t.outcome(),
                    },
                )
                .collect();
            let dropped = if dropped { ", enter dropped" } else { "" };
            let undone = if undone {
                ", undone without a switch"
            } else {
                ""
            };
            outcomes.push(format!(
                "{delay} ms (shown seen {seen}): {how:?}{dropped}{undone}"
            ));
        }
        if during_grow == 0 {
            return Ok(Err(format!(
                "no close landed during the grow (stage EnterMoved): {}",
                outcomes.join("; ")
            )));
        }
        Ok(Ok((outcomes, during_grow)))
    })?;
    note(outcomes.join("; "));
    note(format!(
        "closed during the grow, on its own desktop, each undone without a switch: {during_grow} of 6"
    ));
    finish(&s)
}

/// How many rounds of six closes [`close_during_animation`] tries for one
/// that lands during the grow. In the test VM many grows start at their
/// end, which leaves that stage no time: in five runs (M4 Task 4) 10 of 15
/// rounds missed, and two runs needed four. Twelve keep the chance that a
/// run misses in all of them under one in a hundred.
const CLOSE_TRIES: u32 = 12;

/// The window is restored at moments from the overlay's first frame to
/// 300 ms after it, while its enter is animated: the enter ends at once
/// the instant way (`anim: abort … restored`), the overlay goes, and the
/// restore then has its turn: the window is back home at its old place,
/// focused, nothing left over (the instant path's end for the same two
/// steps). At least one restore must land while the enter is under way.
pub fn restore_during_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let mut outcomes = Vec::new();
    let mut aborted = 0;
    for delay in [0, 25, 50, 100, 200, 300] {
        let w = TestWindow::open(&format!("e2e restore during animation {delay}"));
        let id = log_id(&w);
        let rect = w.rect();
        let since = log_lines().len();
        maximize_by_api(&w);
        let seen = shown_since(&id, since);
        thread::sleep(Duration::from_millis(delay));
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, Some(rect))
            .map_err(|e| format!("restored {delay} ms after the overlay came up: {e}"))?;
        let all = all_over(&id, since).map_err(|e| format!("restored {delay} ms after: {e}"))?;
        ensure!(
            wait_until(TIMEOUT, || overlay_down(overlay, &id, since)),
            "restored {delay} ms after: the overlay is still up"
        );
        if all.iter().any(|t| t.what == "enter" && t.aborted()) {
            aborted += 1;
        }
        let how: Vec<String> = all
            .iter()
            .map(|t| format!("{} {}", t.what, t.outcome()))
            .collect();
        outcomes.push(format!("{delay} ms (shown seen {seen}): {how:?}"));
    }
    note(outcomes.join("; "));
    ensure!(
        aborted > 0,
        "no restore landed while an enter was under way: {:?}",
        anim_lines()
    );
    finish(&s)
}

/// An enter followed at once by the leave, five times: restored as soon
/// as the maximize is done (rounds 1, 3, 5), or as soon as wingspan has
/// asked for the grow (rounds 2, 4). Each time the window is back home at
/// its old place, focused, nothing left over. All along, Windows reported
/// the overlay shown and hidden in turn, never shown again while up (one
/// action at a time: never two overlays, never a stuck one), it is hidden
/// at the end, no animation was replaced while up (`… cut … the next one
/// came`), and every animation asked for is over.
pub fn enter_then_leave_back_to_back(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e back to back");
    let id = log_id(&w);
    let rect = w.rect();
    let since = log_lines().len();
    let events = WindowEvents::start();
    for round in 1..=5 {
        if foreground() != w.hwnd() {
            w.activate();
        }
        let before = log_lines().len();
        maximize_by_api(&w);
        if round % 2 == 0 {
            let asked = format!("anim: asked {id} ");
            look_until(TIMEOUT, || {
                log_lines()
                    .get(before..)
                    .is_some_and(|new| new.iter().any(|l| l.starts_with(&asked)))
            });
        }
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, Some(rect))
            .map_err(|e| format!("round {round}: {e}"))?;
    }
    let all = all_over(&id, since)?;
    ensure!(
        wait_until(TIMEOUT, || !visible(overlay)),
        "the overlay is still up after the last round"
    );
    let events = events.stop();
    let mine: Vec<u32> = events
        .iter()
        .filter(|&&(_, h)| h == overlay.0 as isize)
        .map(|&(e, _)| e)
        .collect();
    let story = describe_events(&events, overlay, w.hwnd());
    ensure!(
        mine.windows(2).all(|pair| pair[0] != pair[1]) && mine.last() != Some(&EVENT_OBJECT_SHOW),
        "the overlay was not shown and hidden in turn: {story}"
    );
    let replaced: Vec<String> = anim_lines()
        .into_iter()
        .filter(|l| l.contains("the next one came"))
        .collect();
    ensure!(
        replaced.is_empty(),
        "an animation was replaced while up: {replaced:?}"
    );
    note(tally(&all));
    finish(&s)
}

/// A window whose restored frame is mostly off its monitor (placed so
/// that only 100 px of it are on the screen) is maximized by hand: it
/// enters the instant way, with one `anim: failed … mostly off its
/// monitor; instant` line and no animation asked for, and ends as any
/// enter does. (A window that opened maximized and was never restored has
/// no restored frame either, but then it cannot be maximized by hand.)
pub fn no_start_rect_goes_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let w = TestWindow::open("e2e mostly off screen");
    let id = log_id(&w);
    let monitor = w.monitor();
    w.place(monitor.right - 100, monitor.top + 100, 640, 420);
    // wingspan notes the window's frame as it hears of the move (one
    // event, handled at once while it is idle); a moment for that.
    thread::sleep(OPEN_WAIT);
    if foreground() != w.hwnd() {
        w.activate();
    }
    let since = log_lines().len();
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let lines = log_lines().split_off(since);
    let about: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("anim:") && l.split(' ').any(|word| word == id))
        .collect();
    ensure!(
        about.len() == 1
            && about[0].starts_with(&format!("anim: failed {id} "))
            && about[0].contains("mostly off its monitor; instant"),
        "want one `anim: failed … mostly off its monitor; instant` line and no animation: {about:?}"
    );
    note(about[0]);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    finish(&s)
}

/// A Chromium window (class `Chrome_WidgetWin_1`, as Edge's, Chrome's and
/// Electron apps' windows are) maximized by hand enters the instant way,
/// with one `anim: skipped … class=Chrome_WidgetWin_1: …; instant` line and
/// no animation asked for, and ends as any enter does: such a window's
/// thumbnail goes stale on its own desktop (M4 Task 3, see
/// `wingspan::motion::grows_stale`).
pub fn chromium_window_is_not_animated(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let w = TestWindow::open_chromium("e2e chromium");
    let id = log_id(&w);
    if foreground() != w.hwnd() {
        w.activate();
    }
    let since = log_lines().len();
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops)?;
    let lines = log_lines().split_off(since);
    let about: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("anim:") && l.split(' ').any(|word| word == id))
        .collect();
    ensure!(
        about.len() == 1
            && about[0].starts_with(&format!("anim: skipped {id} "))
            && about[0].contains("class=Chrome_WidgetWin_1:")
            && about[0].ends_with("; instant"),
        "want one `anim: skipped … class=Chrome_WidgetWin_1: …; instant` line and no animation: {about:?}"
    );
    note(about[0]);
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the restore: {e}"))?;
    drop(w);
    finish(&s)
}

/// Whether Windows animates, by its two settings (see
/// `wingspan::motion::WindowsAnimates`): `(effects, min_max)`.
fn windows_animation() -> Result<(bool, bool), String> {
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let mut effects = TRUE;
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut min_max = ANIMATIONINFO {
        cbSize: size,
        iMinAnimate: 1,
    };
    // SAFETY: plain queries into a BOOL and an ANIMATIONINFO that outlive
    // them, the latter's size given as Windows asks.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut effects as *mut BOOL).cast()),
            none,
        )
        .map_err(|e| format!("read Windows' animation effects: {e}"))?;
        SystemParametersInfoW(
            SPI_GETANIMATION,
            size,
            Some((&mut min_max as *mut ANIMATIONINFO).cast()),
            none,
        )
        .map_err(|e| format!("read Windows' minimize and maximize animation: {e}"))?;
    }
    Ok((effects.as_bool(), min_max.iMinAnimate != 0))
}

/// Sets Windows' two animation settings (see [`windows_animation`]), in
/// this session's memory only: not written to the user's profile (no
/// `SPIF_UPDATEINIFILE`) and not announced to other programs (no
/// `SPIF_SENDCHANGE`).
fn set_windows_animation((effects, min_max): (bool, bool)) -> Result<(), String> {
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut info = ANIMATIONINFO {
        cbSize: size,
        iMinAnimate: i32::from(min_max),
    };
    // SAFETY: plain calls. For the animation effects Windows takes the
    // BOOL itself in the pointer's place; the ANIMATIONINFO outlives its
    // call, its size given as Windows asks.
    unsafe {
        SystemParametersInfoW(
            SPI_SETCLIENTAREAANIMATION,
            0,
            Some(usize::from(effects) as *mut core::ffi::c_void),
            none,
        )
        .map_err(|e| format!("set Windows' animation effects: {e}"))?;
        SystemParametersInfoW(
            SPI_SETANIMATION,
            size,
            Some((&mut info as *mut ANIMATIONINFO).cast()),
            none,
        )
        .map_err(|e| format!("set Windows' minimize and maximize animation: {e}"))
    }
}

/// Windows' two animation settings as the driver set them for one
/// scenario: what they were is put back when this is dropped, whether the
/// scenario passes, fails or panics. The change lives in this session's
/// memory only (see [`set_windows_animation`]), so even a driver killed
/// meanwhile leaves it only until the next sign-in. wingspan itself never
/// changes either setting.
struct WindowsAnimation {
    found: (bool, bool),
}

impl WindowsAnimation {
    /// Notes what they are now; changes nothing yet.
    fn hold() -> Result<WindowsAnimation, String> {
        Ok(WindowsAnimation {
            found: windows_animation()?,
        })
    }

    /// Sets them to `want` (`(effects, min_max)`), and checks that Windows
    /// says so.
    fn set(&self, want: (bool, bool)) -> Result<(), String> {
        set_windows_animation(want)?;
        let now = windows_animation()?;
        ensure!(
            now == want,
            "set-up: Windows' animation settings (effects, minimize and maximize) read {now:?} after setting {want:?}"
        );
        Ok(())
    }
}

impl Drop for WindowsAnimation {
    fn drop(&mut self) {
        let put_back = set_windows_animation(self.found)
            .and_then(|()| windows_animation())
            .and_then(|now| {
                ensure!(now == self.found, "they read {now:?}");
                Ok(())
            });
        if let Err(e) = put_back {
            note(format!(
                "could not put Windows' animation settings (effects, minimize and maximize) back to {:?}: {e}",
                self.found
            ));
        }
    }
}

/// With one of Windows' animations off (the driver sets them for this
/// scenario, and puts back what it found whatever happens, see
/// [`WindowsAnimation`]), an enter with `animation = mac` takes the
/// instant path: one `anim: skipped …; instant` line naming the setting
/// that is off, no enter animation asked for, and it ends as any enter
/// does. First the animation effects alone are off (`Windows' animation
/// effects are off`), then the minimize and maximize animation alone
/// (`Windows' minimize and maximize animation is off`). The leave stays
/// the freeze-frame hand-over: its animation is asked for each time.
/// wingspan reads the settings at each enter: with both on again, the
/// next enter is animated (asked for), with no such line.
pub fn windows_animations_off_goes_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animations off");
    let id = log_id(&w);
    let rect = w.rect();
    let windows = WindowsAnimation::hold()?;
    let mut notes = vec![format!(
        "Windows' animation settings before (effects, minimize and maximize): {:?}",
        windows.found
    )];
    let rounds = [
        (
            "effects off",
            (false, true),
            Some("Windows' animation effects are off"),
        ),
        (
            "minimize and maximize off",
            (true, false),
            Some("Windows' minimize and maximize animation is off"),
        ),
        ("both on", (true, true), None),
    ];
    for (what, want, reason) in rounds {
        windows.set(want)?;
        if foreground() != w.hwnd() {
            w.activate();
        }
        let since = log_lines().len();
        maximize_by_api(&w);
        entered(&w, s.home, &s.desktops).map_err(|e| format!("{what}: {e}"))?;
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, Some(rect))
            .map_err(|e| format!("{what}, after the restore: {e}"))?;
        let all = all_over(&id, since).map_err(|e| format!("{what}: {e}"))?;
        let lines = log_lines().split_off(since);
        let skipped: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with(&format!("anim: skipped {id} ")))
            .collect();
        let count = |kind: &str| all.iter().filter(|t| t.what == kind).count();
        match reason {
            None => ensure!(
                skipped.is_empty() && count("enter") == 1,
                "{what}: want the enter animated and no `anim: skipped` line: skipped {skipped:?}, animations {all:?}"
            ),
            Some(reason) => {
                ensure!(
                    skipped.len() == 1
                        && skipped[0].ends_with(&format!(": {reason}; instant"))
                        && count("enter") == 0,
                    "{what}: want one `anim: skipped …: {reason}; instant` line and no enter animation: skipped {skipped:?}, animations {all:?}"
                );
                notes.push(format!("{what}: {}", skipped[0]));
            }
        }
        ensure!(
            count("leave") == 1,
            "{what}: want the leave's freeze-frame asked for: {all:?}"
        );
        notes.push(format!("{what}: {}", tally(&all)));
    }
    drop(windows);
    for line in notes {
        note(line);
    }
    finish(&s)
}

/// Fifty animated round trips (maximize, restore), each waited for by its
/// enter and leave lines: every animation asked for says the watchdog was
/// armed (`anim: asked … watchdog=armed`) and, once over, that it was
/// disarmed (`anim: over … watchdog=disarmed`). An animation that ran its
/// course had its overlay up for about a second at most (`up_ms` in the
/// animation thread's last line: no more than twice [`WATCHDOG`]); one
/// that stayed up longer must have been taken down by a guard (the
/// animation thread's, `… cut …: watchdog`) or the engine's watchdog,
/// which is noted with how long it was up: in the test VM a guest stall
/// can keep both threads from running for seconds (seen: the engine 10 s
/// in one desktop call, the animation thread 8 s in one `DwmFlush`), and
/// each guard then fires the moment its thread runs again; nothing can act
/// sooner. A stuck animation cannot be provoked from outside the product;
/// the watchdog's transitions themselves are unit-tested
/// (`wingspan::motion::step`).
pub fn watchdog_is_armed_every_time(ctx: &Ctx) -> Result<(), String> {
    const CYCLES: usize = 50;
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e watchdog");
    let id = log_id(&w);
    let since = log_lines().len();
    for cycle in 1..=CYCLES {
        if foreground() != w.hwnd() {
            w.activate();
        }
        maximize_by_api(&w);
        wait_for(TIMEOUT, || {
            let enters = logged("enter", &id);
            ensure!(enters.len() >= cycle, "no enter line yet");
            ensure!(
                !enters[cycle - 1].starts_with("enter failed"),
                "the enter failed: {}",
                enters[cycle - 1]
            );
            ensure!(current() != s.home, "home is still on screen");
            Ok(())
        })
        .map_err(|e| format!("cycle {cycle}, enter: {e}"))?;
        restore_by_api(&w);
        wait_for(TIMEOUT, || {
            ensure!(logged("leave", &id).len() >= cycle, "no leave line yet");
            ensure!(current() == s.home, "home is not on screen");
            Ok(())
        })
        .map_err(|e| format!("cycle {cycle}, leave: {e}"))?;
    }
    let all = all_over(&id, since)?;
    ensure!(
        wait_until(TIMEOUT, || !visible(overlay)),
        "the overlay is still up after the last cycle"
    );
    ensure!(
        all.len() >= CYCLES,
        "only {} animations in {CYCLES} round trips: {:?}",
        all.len(),
        anim_lines()
    );
    let mut longest = 0;
    for t in &all {
        ensure!(
            t.asked.contains("watchdog=armed"),
            "animation {} was asked for without arming the watchdog: {}",
            t.seq,
            t.asked
        );
        let over = t.over.as_deref().unwrap_or_default();
        ensure!(
            over.contains("watchdog=disarmed"),
            "animation {} ended without disarming the watchdog: {over}",
            t.seq
        );
        if let Some(up) = t.up_ms() {
            longest = longest.max(up);
            let guarded = t.watchdog.is_some()
                || t.end.as_deref().is_some_and(|l| l.contains(": watchdog: "));
            ensure!(
                guarded || u128::from(up) <= 2 * WATCHDOG.as_millis(),
                "animation {}'s overlay was up {up} ms and no guard took it down: {t:?}",
                t.seq
            );
        }
    }
    let late: Vec<String> = all
        .iter()
        .filter_map(|t| {
            t.up_ms()
                .filter(|&up| u128::from(up) >= WATCHDOG.as_millis())
        })
        .map(|up| up.to_string())
        .collect();
    let slowest = all
        .iter()
        .filter_map(|t| {
            t.over
                .as_deref()
                .and_then(|l| field(l, "ms"))
                .and_then(|v| v.parse::<u64>().ok())
        })
        .max()
        .unwrap_or(0);
    note(format!(
        "{}; overlay up a second or more: [{}] ms; longest overlay {longest} ms; longest from ask to over {slowest} ms",
        tally(&all),
        late.join(",")
    ));
    finish(&s)
}

/// Explorer is restarted between two animated round trips of the same
/// window: the second enter and leave are still animated (the overlay is
/// wingspan's, not the shell's: it is shown again after the restart) and
/// end as ever: own desktop, then back home at the old place, focused.
pub fn animation_survives_explorer_restart(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animation and Explorer");
    let id = log_id(&w);
    let rect = w.rect();
    let mut notes = Vec::new();
    for round in ["before the restart", "after the restart"] {
        if round == "after the restart" {
            notes.push(restart_shell()?.to_string());
        }
        if foreground() != w.hwnd() {
            w.activate();
        }
        let since = log_lines().len();
        maximize_by_api(&w);
        entered(&w, s.home, &s.desktops).map_err(|e| format!("{round}: {e}"))?;
        restore_by_api(&w);
        back_home(&w, s.home, &s.desktops, Some(rect)).map_err(|e| format!("{round}: {e}"))?;
        let all = all_over(&id, since).map_err(|e| format!("{round}: {e}"))?;
        ensure!(
            all.len() == 2 && all.iter().all(|t| t.shown.is_some()),
            "{round}: want an animated enter and leave, each shown: {all:?}"
        );
        ensure!(
            wait_until(TIMEOUT, || !visible(overlay)),
            "{round}: the overlay is still up"
        );
        notes.push(format!("{round}: {}", tally(&all)));
    }
    for line in notes {
        note(line);
    }
    finish(&s)
}

/// Rule 8, quit, during an animation: M2's `quit_sends_everything_home`
/// with `animation = mac`, the quit asked for the moment the second
/// window's grow is on screen (`anim: shown`). The animation ends first
/// (`anim: abort … wingspan quits`, the rest of the enter the instant
/// way), then the quit does what it always does: wingspan is gone within
/// `QUIT_WITHIN`, no window of it is left (the overlay with them), both
/// windows are on home and still maximized, no desktop carries the
/// marker, and the user is on home with the second window focused. If the
/// animation was over before the quit came, that is a set-up miss, tried
/// again (at most `SET_UP_TRIES` times).
pub fn quit_during_animation(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let landed = set_up_tries(&s, || {
        let app = App::start_with(&ctx.app, Some(MAC));
        let (pid, overlay) = (app.pid(), overlay(&app)?);
        let a = TestWindow::open("e2e quit during animation A");
        maximize_by_api(&a);
        entered(&a, s.home, &s.desktops).map_err(|e| format!("A: {e}"))?;
        go_to(s.home);
        let b = TestWindow::open("e2e quit during animation B");
        let id = log_id(&b);
        let since = log_lines().len();
        maximize_by_api(&b);
        ensure!(
            shown_since(&id, since),
            "B's grow never came up: {:?}",
            anim_lines()
        );
        let took = app.quit();
        ensure!(
            took < QUIT_WITHIN,
            "quit took {} ms, want under {} ms",
            took.as_millis(),
            QUIT_WITHIN.as_millis()
        );
        ensure!(!process_alive(pid), "process {pid} still exists");
        ensure!(
            windows_of(pid).is_empty() && overlay_of(pid).is_none(),
            "windows of the quit wingspan are left (its overlay among them: {})",
            windows_of(pid).contains(&overlay)
        );
        settles(|| {
            all_home_maximized(&s, &[("A", &a), ("B", &b)])?;
            ensure!(
                foreground() == b.hwnd(),
                "B, the window the user was looking at, is not focused (foreground: {})",
                foreground_text()
            );
            Ok(())
        })
        .map_err(|e| format!("after the quit: {e}"))?;
        let lines = log_lines();
        ensure!(
            lines.last().map(String::as_str) == Some("quit"),
            "last log line {:?}, want \"quit\"",
            lines.last()
        );
        let aborted = lines
            .iter()
            .find(|l| l.starts_with(&format!("anim: abort {id} ")) && l.contains("wingspan quits"));
        match aborted {
            Some(line) => Ok(Ok(format!("quit took {} ms; {line}", took.as_millis()))),
            None => Ok(Err(format!(
                "B's animation was over before the quit came ({:?})",
                told(&lines, &id)
                    .iter()
                    .map(Told::outcome)
                    .collect::<Vec<_>>()
            ))),
        }
    })?;
    note(landed);
    finish(&s)
}

/// A window B opens; a moment later ([`FIRST_SIGHT`]) the user maximizes
/// window A, whose animated enter then holds wingspan's turn; right after
/// that, B maximizes itself (as an app putting back the state it
/// remembered while the user works in another window, see
/// [`TestWindow::open_maximizing`]), so B's maximize, which comes after
/// A's in wingspan's queue, waits behind A's enter. A's enter ends as ever (A on its own desktop, tracked). B is
/// left alone (no enter line, no desktop of its own), and wingspan judged
/// it by the opening grace: `opened maximized` for B in the log, after
/// A's enter line (B's turn came after A's enter, as it must).
///
/// The grace has to be judged by when B's maximize happened, not by when
/// its turn came. A landing counts only if B's turn came more than
/// [`OPEN_GRACE`] (and [`SIGHT_LAG`]) after B opened, at the earliest
/// [`FIRST_SIGHT`] plus the time from A's `anim: asked` to B's
/// `opened maximized` line (noted), while B maximized itself within the
/// grace. Judged by the time its turn came (as before the event times
/// were used), B's opening would then be over: no `opened maximized` line.
/// B itself is not in the foreground by then (A's switch took the user to
/// A's own desktop), so without that line nothing would tell the two
/// apart.
///
/// The set-up wants A's enter animated (`anim: asked`; a build that logs no
/// ask: `anim: shown`) and B's turn late enough (above); else it is a miss,
/// tried again (at most [`SET_UP_TRIES`] times). B's turn must come after
/// A's enter line (a check). Whether B's maximize came before A's enter was
/// over is not asked: in the test VM B's own maximize often lands just
/// after A's enter line (A's enter is short when the overlay is late, as
/// the catch-up then starts the grow at its end), while A's flight still
/// holds the turn; and a B that maximized after the flight has its turn at
/// once, too soon for the bound above. Whether B maximized within the grace
/// is B's own measure (from before it showed to after it maximized: never
/// shorter than the time between the two events wingspan judges).
/// Maximizing itself makes B the foreground window, so a B whose maximize
/// came after the grace is rightly entered: a B entered or not judged by
/// the grace (no `opened maximized` line) is a miss if it did not maximize
/// well within the grace, else a failure. B lives on a thread of the
/// driver: a helper process (the constraints' `--maximize-after-ms 100`
/// helper) starts too slowly in the test VM to land inside the animation,
/// and one that asks for the foreground fights the driver's click for it.
pub fn open_maximized_during_animation_is_left_alone(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let a = TestWindow::open("e2e animated while B opens");
    let a_id = log_id(&a);
    let note_of = set_up_tries_n(&s, SET_UP_TRIES, || {
        if foreground() != a.hwnd() {
            a.activate();
        }
        let since = log_lines().len();
        let began = [
            format!("anim: asked {a_id} "),
            format!("anim: shown {a_id} "),
        ];
        let entered = format!("enter {a_id} ");
        let a_said = |what: &[String]| {
            log_lines().get(since..).is_some_and(|new| {
                new.iter()
                    .any(|l| what.iter().any(|w| l.starts_with(w.as_str())))
            })
        };
        let (go, told) = mpsc::channel();
        let b = TestWindow::open_maximizing("e2e opens maximized during animation", told);
        thread::sleep(FIRST_SIGHT);
        maximize_by_api(&a);
        // A's maximize is in wingspan's queue now: B's comes after it, so
        // its turn comes after A's enter.
        let _ = go.send(());
        // The window says when it maximized just after it did.
        let maximized = wait_until(TIMEOUT, || {
            b.is_maximized() && b.maximized_after().is_some()
        });
        let animated = maximized && wait_until(TIMEOUT, || a_said(&began));
        let b_id = log_id(&b);
        let b_after = b.maximized_after();
        // Only a B that maximized itself well within wingspan's grace is
        // sure to be judged by it.
        let b_late = b_after.unwrap_or(OPEN_GRACE) + GRACE_MARGIN >= OPEN_GRACE;
        let miss = if !maximized {
            Some("B did not maximize itself".to_owned())
        } else if !animated {
            Some("A's enter was not animated (no `anim: asked` or `anim: shown` for A)".to_owned())
        } else {
            None
        };
        if let Some(why) = miss {
            drop(b);
            if a.is_maximized() {
                restore_by_api(&a);
            }
            return Ok(Err(why));
        }
        // A's enter ends as ever: on its own desktop, tracked.
        let own = wait_for(TIMEOUT, || {
            let enters = logged("enter", &a_id);
            let line = enters
                .last()
                .filter(|l| !l.starts_with("enter failed"))
                .ok_or_else(|| format!("A has no enter line: {enters:?}"))?;
            let own = desktops()
                .into_iter()
                .find(|d| line.contains(&format!("own={d:?}")))
                .ok_or_else(|| format!("A's own desktop is gone: {line}"))?;
            ensure!(
                desktop_of(a.hwnd()) == Some(own),
                "A is not on its own desktop"
            );
            Ok(own)
        })
        .map_err(|e| format!("A: {e}"))?;
        // B is left alone: no enter, no desktop of its own. (B's maximize
        // made it the foreground window: one that came after the grace is
        // entered, rightly.)
        let b_after = b_after.unwrap_or_default().as_millis();
        let late = |what: String| {
            format!(
                "B maximized {b_after} ms after it began to show, not well within wingspan's grace of {} ms, and {what}",
                OPEN_GRACE.as_millis()
            )
        };
        let alone = holds(OBSERVE, || {
            let enters = logged("enter", &b_id);
            ensure!(enters.is_empty(), "wingspan entered B: {enters:?}");
            let extra: Vec<GUID> = desktops()
                .into_iter()
                .filter(|d| !s.desktops.contains(d) && *d != own)
                .collect();
            ensure!(extra.is_empty(), "a desktop for B: {}", order(&extra));
            Ok(())
        });
        if let Err(e) = alone {
            if b_late {
                drop(b);
                restore_by_api(&a);
                return Ok(Err(late(format!("was not left alone ({e})"))));
            }
            return Err(format!("B: {e}"));
        }
        // ... by the grace, judged by when its maximize happened.
        let raw: Vec<String> = log_text().lines().skip(since).map(str::to_owned).collect();
        let at = |prefix: &str| {
            raw.iter().find_map(|l| {
                let (ms, msg) = l.trim_start().split_once(' ')?;
                msg.starts_with(prefix)
                    .then(|| ms.parse::<u64>().ok())
                    .flatten()
                    .map(|ms| (ms, msg.to_owned()))
            })
        };
        let grace_prefix = format!("opened maximized {b_id} ");
        let Some((grace_ms, grace)) = at(&grace_prefix) else {
            if b_late {
                drop(b);
                restore_by_api(&a);
                return Ok(Err(late("was not judged by it".to_owned())));
            }
            return Err(format!(
                "B maximized itself {b_after} ms after it began to show, while A's enter held the turn, yet wingspan did not judge it by the opening grace (no `opened maximized` line for B): {:?}",
                log_lines().split_off(since.min(log_lines().len()))
            ));
        };
        let (began_ms, _) = began
            .iter()
            .find_map(|prefix| at(prefix))
            .ok_or("A's `anim: asked` is gone from the log")?;
        let line_of = |prefix: &str| {
            raw.iter().position(|l| {
                l.trim_start()
                    .split_once(' ')
                    .is_some_and(|(_, m)| m.starts_with(prefix))
            })
        };
        ensure!(
            line_of(&grace_prefix) > line_of(&entered),
            "B's maximize had its turn before A's enter was done: A's enter did not hold the turn"
        );
        // B opened FIRST_SIGHT or more before A's maximize, which came
        // before A's ask: B's turn came this long after B opened, or later.
        let turn = FIRST_SIGHT.as_millis() + u128::from(grace_ms.saturating_sub(began_ms));
        if turn <= (OPEN_GRACE + SIGHT_LAG).as_millis() {
            drop(b);
            restore_by_api(&a);
            return Ok(Err(format!(
                "B's turn came only {turn} ms or more after B opened, not surely after wingspan's grace of {} ms: a build that judged the grace by the turn would pass too",
                OPEN_GRACE.as_millis()
            )));
        }
        let b_where = if desktop_of(b.hwnd()) == Some(own) {
            "on A's own desktop"
        } else {
            "on home"
        };
        let b_maximized = b.is_maximized();
        drop(b);
        restore_by_api(&a);
        wait_for(TIMEOUT, || at_start(&s)).map_err(|e| format!("A restored: {e}"))?;
        Ok(Ok(format!(
            "B maximized itself {b_after} ms after it began to show, while A's enter held the turn; its turn came {turn} ms or more after B opened; left alone {b_where}, maximized {b_maximized}; by the grace: {grace}"
        )))
    })?;
    note(note_of);
    finish(&s)
}

/// How long after B opens [`open_maximized_during_animation_is_left_alone`]
/// maximizes A: wingspan has seen B open by then, and B, maximizing itself
/// right after A, still does so well within the grace that began then.
/// Whether A's enter then holds the turn until that grace is over depends
/// on how long the enter takes (in the test VM most of a second or more);
/// a landing where it did not is a set-up miss.
const FIRST_SIGHT: Duration = Duration::from_millis(300);

/// How many times [`open_maximized_during_animation_is_left_alone`] tries
/// its set-up. Since the catch-up counts the overlay's put-up (M4 Task 3),
/// A's enter in the test VM often starts at its end and is over quickly:
/// many tries end with B's turn within the grace (a miss).
const SET_UP_TRIES: u32 = 12;

/// How long wingspan may take to handle B's first event while it has
/// nothing else to do: a build that judged the grace by when events were
/// handled counted it from then, not from when B opened.
const SIGHT_LAG: Duration = Duration::from_millis(50);
