//! Mac-style animation scenarios; the GPU-less VM judges correctness only, never speed.

use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    BOOL, CloseHandle, GetLastError, HANDLE, HWND, LPARAM, POINT, RECT, SetLastError, TRUE,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::System::Threading::{
    GR_GDIOBJECTS, GetCurrentThreadId, GetGuiResources, OpenProcess, OpenThread,
    PROCESS_QUERY_INFORMATION, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_LEFT, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    ANIMATIONINFO, CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EnumWindows, FindWindowExW, GA_ROOT, GA_ROOTOWNER, GW_OWNER,
    GWL_EXSTYLE, GetAncestor, GetLastActivePopup, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, IsZoomed, OBJID_WINDOW, PostMessageW,
    PostThreadMessageW, SPI_GETANIMATION, SPI_GETCLIENTAREAANIMATION, SPI_SETANIMATION,
    SPI_SETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    WINEVENT_OUTOFCONTEXT, WM_CLOSE, WM_QUIT, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::{PCWSTR, w};
use wingspan::anim::{BACKDROP_CLASS, GUARD_SLACK, OVERLAY_CLASS, WATCHDOG};
use wingspan::decide::{FILL_SETTLE, OPEN_GRACE};
use wingspan::motion::{DURATION_MS, LEAVE_MS, SLIDE_MS};

use crate::checks::*;
use crate::driver::*;
use crate::frames::Frames;
use crate::input::{click_at, move_to, win_ctrl};
use crate::scenarios_apps::{CHROME_BLINKING, open, open_notepad};
use crate::scenarios_core::*;
use crate::scenarios_gates::centre;
use crate::scenarios_life::*;
use crate::scenarios_rules::GRACE_MARGIN;
use crate::scenarios_spaces::{home_and_full, home_of, in_front, keys_lines, shows};
use crate::windows::*;

pub const MAC: &str = "animation = mac\n";

/// The log's `anim:` lines, oldest first.
pub fn anim_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("anim:"))
        .collect()
}

/// [`anim_lines`] once every animation asked for is over.
pub fn settled_anim_lines() -> Result<Vec<String>, String> {
    wait_for(TIMEOUT, || {
        let lines = anim_lines();
        let count = |start: &str| lines.iter().filter(|l| l.starts_with(start)).count();
        let (asked, over) = (count("anim: asked "), count("anim: over "));
        ensure!(asked == over, "{asked} animations asked for, {over} over");
        Ok(lines)
    })
}

/// The log's `anim:` lines about the window logged as `id`.
fn anim_about(id: &str) -> Vec<String> {
    anim_lines()
        .into_iter()
        .filter(|l| l.split(' ').any(|word| word == id))
        .collect()
}

/// The windows of class `class` of the wingspan with process id `pid`, those named `title` only if not null.
fn windows_named(pid: u32, class: PCWSTR, title: PCWSTR) -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name and title.
    while let Ok(next) = unsafe { FindWindowExW(HWND::default(), after, class, title) } {
        if window_pid(next) == pid {
            found.push(next);
        }
        after = next;
    }
    found
}

/// The primary screen's overlay of the wingspan with process id `pid`, if it has one.
pub fn overlay_of(pid: u32) -> Option<HWND> {
    let found = windows_named(pid, OVERLAY_CLASS, w!("wingspan overlay"));
    found.first().copied()
}

/// Every screen's overlay and every screen's backdrop.
fn overlays_and_backdrops(pid: u32) -> (Vec<HWND>, Vec<HWND>) {
    let all = |class| windows_named(pid, class, PCWSTR::null());
    (all(OVERLAY_CLASS), all(BACKDROP_CLASS))
}

/// Also waits for its animation thread to be ready (enters are instant until then).
pub fn overlay(app: &App) -> Result<HWND, String> {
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

/// Any wingspan overlay on screen.
fn overlay_shown() -> bool {
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name.
    while let Ok(next) =
        unsafe { FindWindowExW(HWND::default(), after, OVERLAY_CLASS, PCWSTR::null()) }
    {
        if visible(next) {
            return true;
        }
        after = next;
    }
    false
}

/// A layered window's opacity; 255 is opaque.
fn alpha(window: HWND) -> Option<u8> {
    use windows::Win32::UI::WindowsAndMessaging::GetLayeredWindowAttributes;
    let mut alpha = 0;
    // SAFETY: plain query into a byte that outlives it.
    unsafe { GetLayeredWindowAttributes(window, None, Some(&mut alpha), None) }.ok()?;
    Some(alpha)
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

/// Raymond Chen's Alt+Tab rules re-built (no public API lists it): for the overlay, a style check.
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

/// "Managing Taskbar Buttons" re-built, like [`in_alt_tab`]: for the overlay, a style check.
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

/// Sleeps 1 ms, not spinning: a spinning driver takes CPU from the animation thread being timed.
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

/// Shows, hides, cloaks and uncloaks in Windows' order, via out-of-context hooks on its own thread.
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
            // SAFETY: `on_event` is a WINEVENTPROC; this thread pumps messages until told to quit.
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

/// Words end at a space, colon or semicolon (`scenarios_switches::field` splits at spaces only).
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.split([' ', ':', ';'])
        .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
}

/// One animation as the log tells it: asked, shown, its last line, an abort or watchdog, and over.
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

    /// What ended it, as the `over` line says (`Done`, `Abort`, `Watchdog`, `Failed`, `Ended`).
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

    /// Finished the instant way after `Failed` or the watchdog: counted; a miss where it matters.
    fn gave_up(&self) -> bool {
        self.how() == "instant" && matches!(self.cause(), "Failed" | "Watchdog")
    }

    /// Ended early because the window changed, or wingspan quit or stopped.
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

    /// From "up" to the watchdog or its last line; `None`: not up before that.
    fn cut_after_up(&self) -> Option<Duration> {
        let us = |l: &Option<String>| field(l.as_deref()?, "us")?.parse::<u64>().ok();
        let cut = [us(&self.watchdog), us(&self.end)]
            .into_iter()
            .flatten()
            .min()?;
        cut.checked_sub(us(&self.shown)?).map(Duration::from_micros)
    }

    /// From the ask to its end, as the engine says.
    fn over_after(&self) -> Option<Duration> {
        since_ask(&self.over)
    }

    /// From the ask to the engine's watchdog, if that ended it.
    fn watchdog_after(&self) -> Option<Duration> {
        since_ask(&self.watchdog)
    }

    /// From the engine's watchdog line to its `over`: the take-down and the instant way.
    fn over_after_watchdog(&self) -> Option<Duration> {
        let us = |l: &Option<String>| field(l.as_deref()?, "us")?.parse::<u64>().ok();
        us(&self.over)?
            .checked_sub(us(&self.watchdog)?)
            .map(Duration::from_micros)
    }

    /// From the maximize to the grow's end, as the animation thread says (an enter that got there).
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

/// An engine line's `ms=`.
fn since_ask(line: &Option<String>) -> Option<Duration> {
    let ms = field(line.as_deref()?, "ms")?.parse().ok()?;
    Some(Duration::from_millis(ms))
}

/// Tied by `seq=`: the thread can log `anim: shown` before the engine logs `anim: asked`.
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

/// How `all` ended and the times they took, for a note.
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

/// Waits until every animation of `id` since log line `since` has its `anim: over` line.
fn all_over(id: &str, since: usize) -> Result<Vec<Told>, String> {
    wait_for(TIMEOUT, || {
        let lines = log_lines().split_off(since.min(log_lines().len()));
        let all = told(&lines, id);
        let open: Vec<u64> = all
            .iter()
            .filter(|t| t.over.is_none() || slide_open(&lines, t.seq))
            .map(|t| t.seq)
            .collect();
        ensure!(open.is_empty(), "animations {open:?} not over yet: {all:?}");
        Ok(all)
    })
}

/// A slide under animation `seq` came up and has no last line yet: a leave's runs on after `DONE`.
fn slide_open(lines: &[String], seq: u64) -> bool {
    let of = |l: &&String, start: &str| {
        l.starts_with(start) && field(l, "seq") == Some(seq.to_string().as_str())
    };
    lines.iter().any(|l| of(&l, "anim: slide layers="))
        && !lines
            .iter()
            .any(|l| of(&l, "anim: slide done ") || of(&l, "anim: slide cut "))
}

/// Lines in order, overlay up across the move and the space shown (each event once), enters monotonic.
fn ran_its_course(
    t: &Told,
    lines: &[String],
    kind: &str,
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
        .position(|l| l.starts_with("space shown ") && field(l, "kind") == Some(kind));
    ensure!(
        at(&t.shown).is_some() && at(&t.shown) < switch && switch < at(&t.end),
        "want `anim: shown`, `space shown … kind={kind}`, the last line in that order: {lines:?}"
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
    // The window itself is never cloaked: the spaces it leaves are.
    let up = first(EVENT_OBJECT_SHOW, overlay);
    let down = first(EVENT_OBJECT_HIDE, overlay);
    let cloaked = first(EVENT_OBJECT_CLOAKED, w);
    ensure!(
        up.is_some() && up < down && cloaked.is_none(),
        "want the overlay shown, then hidden, and the window never cloaked: {story}"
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

/// The line without its space and focus note (how the focus came, not where it ended).
fn shape(line: &str, own: SpaceNo) -> String {
    line.replace(&format!("space={own}"), "space=<own>")
        .split(" focus=")
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Hidden, or thumbnail taken down: a hide waits for a thread hung in DWM, so it reads visible.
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

/// Whether `events` show the overlay shown and, after its last show, hidden (`None`: never shown).
fn came_up_and_went_down(events: &[(u32, isize)], overlay: HWND) -> Option<bool> {
    let mine: Vec<u32> = events
        .iter()
        .filter(|&&(_, h)| h == overlay.0 as isize)
        .map(|&(e, _)| e)
        .collect();
    let last_up = mine.iter().rposition(|&e| e == EVENT_OBJECT_SHOW)?;
    Some(mine[last_up..].contains(&EVENT_OBJECT_HIDE))
}

/// xorshift; the seed is noted, so a run can be told apart.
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

/// An enter aborted at `EnterAsked` (window closed) is not carried out; true if one came.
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

/// An enter aborted at `EnterMoved` (window closed) is undone with no switch; true if one came.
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
        .filter(|l| l.starts_with("space shown ") && field(l, "kind") == Some("full"))
        .collect();
    ensure!(
        switches.is_empty(),
        "closed during the grow, yet wingspan showed a full-screen space: {switches:?}"
    );
    ensure!(
        after
            .iter()
            .any(|l| l.starts_with(&format!("enter failed {id} "))),
        "closed during the grow, but no `enter failed` line: {after:?}"
    );
    Ok(true)
}

/// Waits (every [`LOOK_EVERY`]) for `anim: shown` about `id` from line `since`; whether it came.
pub fn shown_since(id: &str, since: usize) -> bool {
    said_since(&format!("anim: shown {id} "), since)
}

/// Waits (every [`LOOK_EVERY`]) for a line from line `since` that begins with `start`; whether it came.
fn said_since(start: &str, since: usize) -> bool {
    any_said_since(&[start.to_owned()], since)
}

/// [`said_since`] for the first of several.
fn any_said_since(starts: &[String], since: usize) -> bool {
    look_until(TIMEOUT, || logged_since(starts, since))
}

/// A line since `since` starts with one of `starts`.
fn logged_since(starts: &[String], since: usize) -> bool {
    log_lines()
        .get(since..)
        .is_some_and(|new| new.iter().any(|l| starts.iter().any(|s| l.starts_with(s))))
}

/// One round of an `animated_*_matches_instant` scenario: its end, and what log and Windows told.
struct Round {
    /// The enter or leave line (see [`shape`]), and the window's frame after it.
    end: (String, RECT),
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

/// A set-up miss: wingspan finished `t` the instant way, showing nothing of the animation checked.
fn gave_up_miss(t: &Told) -> String {
    format!(
        "wingspan gave up on the {} ({}) and finished it the instant way: {:?}",
        t.what,
        t.cause(),
        t.end
    )
}

/// `w` taken full screen and left, with `mac` or not, the enter recorded.
fn enter_round(
    w: &TestWindow,
    s: &Start,
    id: &str,
    restored: RECT,
    mac: bool,
) -> Result<Round, String> {
    let _ = s;
    if foreground() != w.hwnd() {
        w.activate();
    }
    let before = log_lines().len();
    let events = WindowEvents::start();
    maximize_by_api(w);
    full_screen(w)?;
    // Recording stops once the animation is over: the overlay hides two frames after the space shows.
    let all = if mac {
        all_over(id, before)?
    } else {
        Vec::new()
    };
    let events = events.stop();
    // A Mac enter's guessed border is corrected once its slide is over: the end is read after.
    let _ = wait_for(TIMEOUT, || {
        ensure!(w.frame() == w.monitor(), "the frame is not its screen yet");
        Ok(())
    });
    let full = w.rect();
    let lines = log_lines().split_off(before);
    let enter = lines
        .iter()
        .find(|l| l.starts_with(&format!("enter {id} ")))
        .ok_or_else(|| format!("no enter line: {lines:?}"))?;
    // This round's space: `full_screen` can return an older round's enter line's.
    let own: SpaceNo = field(enter, "space")
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("no space in {enter:?}"))?;
    let end = (shape(enter, own), full);
    leave_by_api(w);
    left_full_screen(w, restored).map_err(|e| format!("after the leave: {e}"))?;
    // The leave's slide goes on after it, and the next round must not see it end.
    ensure!(
        !mac || wait_until(TIMEOUT, || !overlay_shown()),
        "the overlay is still up after the leave"
    );
    Ok(Round {
        end,
        all,
        events,
        lines,
    })
}

/// Just below a maximized caption, at the left: a full-screen test window's white, else home.
fn at_left(monitor: RECT) -> [u8; 3] {
    pixel(
        monitor.left + (monitor.right - monitor.left) / 5,
        monitor.top + 42,
    )
}

fn white(c: [u8; 3]) -> bool {
    c.iter().all(|&x| x >= 250)
}

fn black(c: [u8; 3]) -> bool {
    c.iter().all(|&x| x < 8)
}

/// When (ms), mid-screen, at the left.
type Pixels = (u128, [u8; 3], [u8; 3]);

/// The screen's own pixels during a Mac-style leave: a stretched window shows its caption where its white client was.
struct LeaveLook {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: JoinHandle<Vec<Pixels>>,
}

impl LeaveLook {
    /// Just below a maximized caption: mid-screen, and at the left, where home shows from the slide's first frame.
    fn start(monitor: RECT) -> LeaveLook {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopping = std::sync::Arc::clone(&stop);
        let width = monitor.right - monitor.left;
        let seen = thread::spawn(move || {
            let started = Instant::now();
            let mut seen = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                let at = |x| pixel(monitor.left + x, monitor.top + 42);
                let now = (at(width / 2), at(width / 5));
                if seen.last().is_none_or(|&(_, a, b)| (a, b) != now) {
                    seen.push((started.elapsed().as_millis(), now.0, now.1));
                }
            }
            seen
        });
        LeaveLook { stop, seen }
    }

    /// Before home comes: never the caption mid-screen, never black at the left.
    fn stop(self) -> Result<(), String> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let seen = self.seen.join().unwrap_or_default();
        ensure!(
            seen.first().is_some_and(|&(_, a, b)| white(a) && white(b)),
            "set-up: the full-screen window's client is not white: {seen:?}"
        );
        let grey = |c: [u8; 3]| c[0] == c[1] && c[1] == c[2];
        let caption = |c: [u8; 3]| grey(c) && (200..250).contains(&c[0]);
        // Home's wallpaper at the left ends it: its own windows pass mid-screen, and a slide the watchdog cuts shows black.
        let before_home: Vec<_> = seen.iter().take_while(|&&(_, _, b)| grey(b)).collect();
        ensure!(
            !before_home.iter().any(|&&(_, a, _)| caption(a)),
            "the window was stretched over the screen as it left: {seen:?}"
        );
        ensure!(
            !before_home.iter().any(|&&(_, _, b)| black(b)),
            "black showed before home slid in: {seen:?}"
        );
        Ok(())
    }
}

/// One frame of a screen during an enter.
struct FrameSeen {
    at: Instant,
    /// The overlay is still up.
    up: bool,
    /// The app has done the cover: its window was maximized and no longer is.
    landed: bool,
    row: Vec<u32>,
}

/// The frames of `w`'s screen while it enters, one row of each through the window's empty middle.
struct EnterLook {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: JoinHandle<Result<Vec<FrameSeen>, String>>,
}

impl EnterLook {
    /// Returns once it is looking.
    fn start(w: &TestWindow, overlay: HWND) -> EnterLook {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopping = std::sync::Arc::clone(&stop);
        let monitor = w.monitor();
        // An `HWND` is not Send.
        let (w, overlay) = (w.hwnd().0 as isize, overlay.0 as isize);
        let (ready, looking) = mpsc::channel();
        let seen = thread::spawn(move || {
            let (w, overlay) = (HWND(w as *mut _), HWND(overlay as *mut _));
            let y = monitor.top + (monitor.bottom - monitor.top) * 2 / 5;
            let frames = Frames::of(monitor, y).map_err(|e| format!("set-up: no frames: {e}"))?;
            let mut seen = Vec::new();
            let (mut maximized, mut landed) = (false, false);
            let _ = ready.send(());
            while !stopping.load(Ordering::Relaxed) {
                // SAFETY: plain query.
                let now = unsafe { IsZoomed(w) }.as_bool();
                landed |= maximized && !now;
                maximized |= now;
                let up = visible(overlay);
                let row = frames.next(4).map_err(|e| format!("frames: {e}"))?;
                seen.extend(row.map(|row| FrameSeen {
                    at: Instant::now(),
                    up,
                    landed,
                    row,
                }));
            }
            Ok(seen)
        });
        // An error: it could not start, and says why at the stop.
        let _ = looking.recv();
        EnterLook { stop, seen }
    }

    fn stop(self) -> Result<Vec<FrameSeen>, String> {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.seen
            .join()
            .unwrap_or_else(|_| Err("the frame reader panicked".to_owned()))
    }
}

/// How much of `row`, in percent, is not as in `end`, the full-screen window at rest.
fn other_than(row: &[u32], end: &[u32]) -> usize {
    let far = |(a, b): (&u32, &u32)| {
        [0, 8, 16]
            .iter()
            .any(|s| ((a >> s) & 0xFF).abs_diff((b >> s) & 0xFF) > 8)
    };
    row.iter().zip(end).filter(|&p| far(p)).count() * 100 / end.len().max(1)
}

/// Enters looked at by one scenario: without the hold the desktop shows in about every second one.
const LOOKED_AT: usize = 8;

/// Once the cover has landed, every frame shows `w` alone, also as the overlay goes and after.
fn enters_show_no_desktop(app: &App, s: &Start, w: &TestWindow) -> Result<(), String> {
    let overlay = overlay(app)?;
    let id = log_id(w);
    let restored = w.frame();
    let (mut shown, mut looks) = (Vec::new(), Vec::new());
    for round in 1..=LOOKED_AT {
        let looked = set_up_tries(s, || {
            slides_over(app.pid())?;
            if foreground() != w.hwnd() {
                w.activate();
            }
            let before = log_lines().len();
            let look = EnterLook::start(w, overlay);
            maximize_by_api(w);
            let entered = full_screen(w).and_then(|_| all_over(&id, before));
            thread::sleep(Duration::from_millis(500));
            let seen = look.stop();
            leave_by_api(w);
            left_full_screen(w, restored).map_err(|e| format!("after the leave: {e}"))?;
            let (entered, seen) = (entered?, seen?);
            match entered.iter().find(|t| t.gave_up()) {
                Some(t) => Ok(Err(gave_up_miss(t))),
                None => Ok(Ok(seen)),
            }
        })
        .map_err(|e| format!("enter {round}: {e}"))?;
        let (Some(first), Some(end)) = (looked.first(), looked.last()) else {
            return Err(format!("enter {round}: set-up: no frames"));
        };
        ensure!(
            other_than(&first.row, &end.row) >= 5,
            "enter {round}: set-up: the row looks the same before and after"
        );
        // None: the picture is the same without the overlay, so Windows made no new one.
        let gone = looked
            .iter()
            .find(|f| f.landed && !f.up)
            .map_or(end.at, |f| f.at);
        let landed: Vec<&FrameSeen> = looked.iter().filter(|f| f.landed).collect();
        looks.push(landed.len());
        let others: Vec<String> = landed
            .iter()
            .map(|f| (f, other_than(&f.row, &end.row)))
            .filter(|(_, other)| *other >= 5)
            .map(|(f, other)| {
                let (early, late) = (
                    gone.saturating_duration_since(f.at).as_millis(),
                    f.at.saturating_duration_since(gone).as_millis(),
                );
                format!("{other} % at {} ms", late as i128 - early as i128)
            })
            .collect();
        if !others.is_empty() {
            shown.push(format!("enter {round}: {}", others.join(", ")));
        }
    }
    ensure!(
        shown.is_empty(),
        "something else than the window shows in {} of {LOOKED_AT} enters (from the first frame without the overlay): {}",
        shown.len(),
        shown.join("; ")
    );
    note(format!(
        "{LOOKED_AT} enters, frames after the cover {looks:?}"
    ));
    Ok(())
}

/// Windows fades a window it takes from maximized to normal: not to be seen as the overlay goes.
pub fn enter_shows_no_desktop(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let w = TestWindow::open("e2e no desktop");
    enters_show_no_desktop(&app, &s, &w)?;
    finish(&s)
}

/// [`enter_shows_no_desktop`] with an app that draws itself anew at each size.
pub fn notepad_enter_shows_no_desktop(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let (w, closes) = open_notepad()?;
    enters_show_no_desktop(&app, &s, &w)?;
    drop(closes);
    finish(&s)
}

/// `w` taken full screen and left, with `mac` or not, the leave recorded.
fn leave_round(
    w: &TestWindow,
    s: &Start,
    id: &str,
    restored: RECT,
    mac: bool,
) -> Result<Round, String> {
    let _ = s;
    if foreground() != w.hwnd() {
        w.activate();
    }
    let set_up = log_lines().len();
    maximize_by_api(w);
    let own = full_screen(w)?;
    if mac {
        // The enter's slide runs on past the switch: its overlay goes before the leave is watched.
        wait_for(TIMEOUT, || {
            let lines = log_lines().split_off(set_up.min(log_lines().len()));
            let all = told(&lines, id);
            ensure!(!all.is_empty(), "set-up: the enter told nothing yet");
            ensure!(
                all.iter()
                    .all(|t| t.over.is_some() && !slide_open(&lines, t.seq)),
                "set-up: the enter is not over: {all:?}"
            );
            ensure!(!overlay_shown(), "set-up: the enter's overlay is still up");
            Ok(())
        })?;
    }
    let before = log_lines().len();
    let events = WindowEvents::start();
    let look = mac.then(|| LeaveLook::start(w.monitor()));
    leave_by_api(w);
    left_full_screen(w, restored).map_err(|e| format!("after the leave: {e}"))?;
    let all = if mac {
        all_over(id, before)?
    } else {
        Vec::new()
    };
    let events = events.stop();
    let look = look.map_or(Ok(()), LeaveLook::stop);
    let lines = log_lines().split_off(before);
    // Without its still picture, or given up on before that was up (a stalled VM), it is a plain instant leave.
    let given_up = lines.iter().any(|l| l.contains(" stage=LeaveAsked"));
    if !given_up && lines.iter().any(|l| field(l, "still_us").is_some()) {
        look?;
    }
    let leave = lines
        .iter()
        .find(|l| l.starts_with(&format!("leave {id} ")))
        .ok_or_else(|| format!("no leave line: {lines:?}"))?;
    let end = (shape(leave, own), w.rect());
    Ok(Round {
        end,
        all,
        events,
        lines,
    })
}

/// A grow given up on is a set-up miss, retried up to `SET_UP_TRIES` times: always failing fails.
pub fn animated_enter_matches_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e animated enter");
    let id = log_id(&w);
    let restored = w.frame();
    ensure!(
        overlay_of(app.pid()).is_none(),
        "off: wingspan has an overlay window"
    );
    let off = enter_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    off.no_animation().map_err(|e| format!("off: {e}"))?;
    app.write_settings(MAC)?;
    let overlay = overlay(&app)?;
    let (mac, ran) = set_up_tries(&s, || {
        // A missed try's leave still slides: its overlay's hide would count as this round's.
        slides_over(app.pid())?;
        let mac = enter_round(&w, &s, &id, restored, true).map_err(|e| format!("mac: {e}"))?;
        let t = mac.only("enter").map_err(|e| format!("mac: {e}"))?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let ran = ran_its_course(t, &mac.lines, "full", &mac.events, overlay, w.hwnd())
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

/// A plain `taskkill` closes every top-level window: the overlay and its backdrop stay, and the next enter is animated.
pub fn overlay_survives_a_close_message(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let w = TestWindow::open("e2e overlay close");
    let id = log_id(&w);
    let restored = w.frame();
    let overlay = overlay(&app)?;
    let backdrop = backdrop_of(app.pid()).ok_or("set-up: wingspan has no backdrop")?;
    for window in [overlay, backdrop] {
        // SAFETY: a message to wingspan's own window, as `taskkill` posts it.
        unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .map_err(|e| format!("set-up: post WM_CLOSE to {}: {e}", describe(window)))?;
    }
    holds(Duration::from_secs(1), || {
        for (window, name) in [(overlay, "overlay"), (backdrop, "backdrop")] {
            // SAFETY: plain query.
            let there = unsafe { IsWindow(window) }.as_bool();
            ensure!(there, "WM_CLOSE destroyed the {name}");
        }
        Ok(())
    })?;
    let ran = set_up_tries(&s, || {
        // The leave of a try before slides on: its end must not be in this recording.
        wait_for(TIMEOUT, || {
            ensure!(!is_window_visible(overlay), "the overlay is still up");
            Ok(())
        })?;
        let mac = enter_round(&w, &s, &id, restored, true)?;
        let t = mac.only("enter")?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        ran_its_course(t, &mac.lines, "full", &mac.events, overlay, w.hwnd()).map(Ok)
    })?;
    note(ran);
    finish(&s)
}

/// Leaves cut in a row by [`cut_leave_shows_no_black`]: a black frame is short, one look can miss it.
const CUT_LEAVES: usize = 6;

/// Tries for one leave cut with its picture up: a slow VM often gives up on it before that.
const CUT_TRIES: u32 = 8;

/// A leave the watchdog cuts goes from the still picture to the desktop, no black between.
pub fn cut_leave_shows_no_black(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?.0 as isize;
    let w = TestWindow::open("e2e cut leave");
    let id = log_id(&w);
    let restored = w.frame();
    for n in 1..=CUT_LEAVES {
        set_up_tries_n(&s, CUT_TRIES, || {
            let (since, about) = (log_lines().len(), id.clone());
            let holder = thread::spawn(move || held_till_the_watchdog(overlay, &about, since));
            let round = leave_round(&w, &s, &id, restored, true);
            let held = holder
                .join()
                .unwrap_or_else(|_| Err("the holder panicked".to_owned()));
            let round = round.map_err(|e| format!("leave {n}: {e}"))?;
            held?;
            let t = round.only("leave")?;
            Ok(if cut_in_view(t) {
                Ok(())
            } else {
                Err(format!("leave {n} was not cut with its picture up: {t:?}"))
            })
        })?;
    }
    finish(&s)
}

/// The client of the window whose leave is cut: nothing else on screen has it.
const OLD_PICTURE: u32 = 0xFF00FF;

/// How often [`cut_leave_picture_never_comes_back`] goes round.
const OLD_PICTURE_ROUNDS: usize = 2;

/// What a cut leave's still picture showed is never seen again: not in the next key slide, not in the next leave.
pub fn cut_leave_picture_never_comes_back(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let backdrop = backdrop_of(app.pid()).ok_or("set-up: wingspan has no backdrop")?;
    let primary = primary_screen();
    let b = TestWindow::open("e2e old picture B");
    let left = on_left_screen(&b)?;
    b.paint(0xFFC000);
    let b_old = b.frame();
    let h = TestWindow::open("e2e old picture home");
    let a = TestWindow::open("e2e old picture A");
    a.paint(OLD_PICTURE);
    let a_old = a.frame();
    let mut c = TestWindow::open("e2e old picture C");
    c.paint(0x00C0C0);
    let (device, home, space_c) = home_and_full(&h, &c)?;
    move_to(centre(primary.rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || shows(&device, home)).map_err(|e| format!("set-up: {e}"))?;
    let (id_a, id_b) = (log_id(&a), log_id(&b));
    // Below a maximized caption, above the windows back at their old frames.
    let spot = |screen: RECT| POINT {
        x: (screen.left + screen.right) / 2,
        y: screen.top + 42,
    };
    let cut = || cut_leave(overlay, &a, &id_a, a_old, &c, spot(primary.rect));
    let key_slide = || {
        cut()?;
        let look = OldPictureLook::start(overlay, backdrop, spot(primary.rect));
        move_to(centre(primary.rect));
        win_ctrl(VK_RIGHT);
        let there = wait_for(TIMEOUT, || shows(&device, space_c));
        let over = slides_over(app.pid());
        let seen = look.stop();
        there.map_err(|e| format!("Win+Ctrl+Right: {e}"))?;
        over?;
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || shows(&device, home)).map_err(|e| format!("Win+Ctrl+Left: {e}"))?;
        slides_over(app.pid())?;
        seen.never_old()
    };
    let leave = || {
        let mark = log_lines().len();
        b.activate();
        maximize_by_api(&b);
        full_screen_beside(&b, &[&c]).map_err(|e| format!("set-up: B: {e}"))?;
        all_over(&id_b, mark)?;
        cut()?;
        let mark = log_lines().len();
        let look = OldPictureLook::start(overlay, backdrop, spot(left.rect));
        leave_by_api(&b);
        let there = left_full_screen(&b, b_old);
        let over = all_over(&id_b, mark).and_then(|_| slides_over(app.pid()));
        let seen = look.stop();
        there.map_err(|e| format!("B's leave: {e}"))?;
        over?;
        seen.never_old()
    };
    for n in 1..=OLD_PICTURE_ROUNDS {
        let slid = tries_beside(key_slide).map_err(|e| format!("round {n}, key slide: {e}"))?;
        note(format!("key slide: {slid}"));
        let left = tries_beside(leave).map_err(|e| format!("round {n}, leave: {e}"))?;
        note(format!("leave: {left}"));
    }
    c.close();
    finish(&s)
}

/// As [`set_up_tries`], where a window stays hidden on its own space between two tries.
fn tries_beside<T>(attempt: impl Fn() -> Result<Result<T, String>, String>) -> Result<T, String> {
    let mut missed = Vec::new();
    for _ in 0..CUT_TRIES {
        match attempt()? {
            Ok(made) => return Ok(made),
            Err(why) => {
                note(format!("set-up missed: {why}"));
                missed.push(why);
            }
        }
    }
    Err(format!(
        "set-up: missed in all tries: {}",
        missed.join("; ")
    ))
}

/// Cut by the engine's watchdog with its still picture on screen: up in time, its switch made.
fn cut_in_view(t: &Told) -> bool {
    t.what == "leave"
        && t.gave_up()
        && t.shown.is_some()
        && t.watchdog
            .as_ref()
            .is_some_and(|l| l.contains(" stage=LeaveSwitched"))
}

/// `w` full screen, then left with the leave cut by the watchdog while its picture was up; `c` stays hidden.
fn cut_leave(
    overlay: HWND,
    w: &TestWindow,
    id: &str,
    old: RECT,
    c: &TestWindow,
    spot: POINT,
) -> Result<(), String> {
    tries_beside(|| {
        let mark = log_lines().len();
        w.activate();
        maximize_by_api(w);
        full_screen(w).map_err(|e| format!("set-up: {e}"))?;
        all_over(id, mark)?;
        wait_for(TIMEOUT, || {
            let there = colour_at(spot);
            ensure!(like(there, OLD_PICTURE), "set-up: {there:06x} on screen");
            Ok(())
        })?;
        let (since, about, held) = (log_lines().len(), id.to_owned(), overlay.0 as isize);
        let holder = thread::spawn(move || held_till_the_watchdog(held, &about, since));
        leave_by_api(w);
        let left = left_full_screen_except(w, old, &[c]);
        let held = holder
            .join()
            .unwrap_or_else(|_| Err("the holder panicked".to_owned()));
        left.map_err(|e| format!("set-up: the cut leave: {e}"))?;
        held?;
        let all = all_over(id, since)?;
        wait_for(TIMEOUT, || {
            ensure!(!is_window_visible(overlay), "the overlay is still up");
            let there = colour_at(spot);
            ensure!(!like(there, OLD_PICTURE), "set-up: {there:06x} still there");
            Ok(())
        })?;
        Ok(match &all[..] {
            [t] if cut_in_view(t) => Ok(()),
            all => Err(format!(
                "the leave was not cut with its picture up: {all:?}"
            )),
        })
    })
}

/// Each channel within a few levels.
fn like(a: u32, b: u32) -> bool {
    (0..3).all(|i| ((a >> (8 * i)) & 0xFF).abs_diff((b >> (8 * i)) & 0xFF) <= 8)
}

/// Stops made by [`OldPictureLook`]: what the backdrop shows is decided in its first calls, well within these.
const OLD_PICTURE_STOPS: usize = 12;

/// One spot of the screen, looked at for [`OLD_PICTURE`]: the overlay's thread is stopped as the backdrop comes up, and again in small steps, so no state it makes there is too short to read.
struct OldPictureLook {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: JoinHandle<OldPictureSeen>,
}

/// The colours at the stops in order, how long the thread ran between two at most, and the looks after them.
#[derive(Debug, Default)]
struct OldPictureSeen {
    stops: Vec<u32>,
    ran: Duration,
    looks: Vec<u32>,
}

impl OldPictureLook {
    fn start(overlay: HWND, backdrop: HWND, spot: POINT) -> OldPictureLook {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopping = std::sync::Arc::clone(&stop);
        let (overlay, backdrop) = (overlay.0 as isize, backdrop.0 as isize);
        let seen = thread::spawn(move || {
            let mut seen = OldPictureSeen::default();
            let mut let_go: Option<Instant> = None;
            while !stopping.load(Ordering::Relaxed) {
                if !is_window_visible(HWND(backdrop as *mut _)) {
                    thread::yield_now();
                } else if seen.stops.len() < OLD_PICTURE_STOPS {
                    let Ok(held) = HeldThread::hold(HWND(overlay as *mut _)) else {
                        break;
                    };
                    seen.ran = seen
                        .ran
                        .max(let_go.map_or(Duration::ZERO, |at| at.elapsed()));
                    // SAFETY: plain call; waits for the next composed frame, so its last calls are on screen.
                    let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
                    seen.stops.push(colour_at(spot));
                    drop(held);
                    let_go = Some(Instant::now());
                } else {
                    seen.looks.push(colour_at(spot));
                }
            }
            seen
        });
        OldPictureLook { stop, seen }
    }

    fn stop(self) -> OldPictureSeen {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.seen.join().unwrap_or_default()
    }
}

impl OldPictureSeen {
    /// `Ok(Err(..))`: the backdrop never came up (a stalled VM: an instant switch).
    fn never_old(&self) -> Result<Result<String, String>, String> {
        let all = || self.stops.iter().chain(&self.looks);
        ensure!(
            !all().any(|&c| like(c, OLD_PICTURE)),
            "the old picture came back: {self:06x?}"
        );
        if self.stops.is_empty() {
            return Ok(Err("the backdrop was never seen up".to_owned()));
        }
        let mut colours: Vec<u32> = all().copied().collect();
        colours.dedup();
        Ok(Ok(format!(
            "{} stops, the thread ran {} us at most between two, {} looks after; colours {colours:06x?}",
            self.stops.len(),
            self.ran.as_micros(),
            self.looks.len()
        )))
    }
}

/// The overlay's thread paused from its leave's "up" till the engine's watchdog took it down.
fn held_till_the_watchdog(overlay: isize, id: &str, since: usize) -> Result<(), String> {
    let said = |start: String, what: &str| {
        look_until(TIMEOUT, || {
            log_lines().get(since..).is_some_and(|new| {
                new.iter()
                    .any(|l| l.starts_with(&start) && l.contains(what))
            })
        })
    };
    if said(format!("anim: shown {id} "), " what=leave") {
        let _held = HeldThread::hold(HWND(overlay as *mut _))?;
        said(format!("anim: watchdog {id} "), " stage=Leave");
    }
    Ok(())
}

/// Windows shrinks the window itself before wingspan acts, so there is no shrink to check.
pub fn animated_leave_matches_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e animated leave");
    let id = log_id(&w);
    let restored = w.frame();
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
        let ran = ran_its_course(t, &mac.lines, "normal", &mac.events, overlay, w.hwnd())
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

/// `WindowFromPoint` is the real click-through check; Alt+Tab and taskbar are re-built rules.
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
        full_screen(&w).map_err(|e| format!("round {round}: {e}"))?;
        leave_by_api(&w);
        left_full_screen_anywhere(&w)
            .map_err(|e| format!("round {round}, after the leave: {e}"))?;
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
        // Left maximized by the last round, this start may have filled it already.
        if w.is_maximized() || covers(w.frame(), w.monitor()) || covers(w.frame(), w.work_area()) {
            restore_by_api(&w);
            w.place(160, 120, 640, 420);
            ensure!(
                wait_until(TIMEOUT, || !w.is_maximized()),
                "round {round}: set-up: the window did not restore"
            );
            // wingspan logs nothing on seeing an untracked window restored: pause first.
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

        // The next start reads the killed one's journal and shows what it hid.
        let again = App::start_again(&ctx.app);
        wait_for(LET_GO, || {
            at_start(&s)?;
            ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
            Ok(())
        })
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

/// One kill must land while the overlay is up; else up to five more rounds kill at `anim: shown`.
pub fn kill_during_animation_leaves_no_overlay(ctx: &Ctx) -> Result<(), String> {
    const ROUNDS: u32 = 10;
    /// Rounds added, each killing at once, while no kill has landed with the overlay up.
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
        // Left maximized by the last round, this start may have filled it already.
        if w.is_maximized() || covers(w.frame(), w.monitor()) || covers(w.frame(), w.work_area()) {
            restore_by_api(&w);
            w.place(160, 120, 640, 420);
            ensure!(
                wait_until(TIMEOUT, || !w.is_maximized()),
                "round {round}: set-up: the window did not restore"
            );
            // wingspan logs nothing on seeing an untracked window restored: pause first.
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
        // Up too late it goes instant: this round's kill then comes after it.
        ensure!(
            any_said_since(
                &["shown", "enter cut"].map(|what| format!("anim: {what} {id} ")),
                0
            ),
            "round {round}: the enter was neither animated nor instant: {:?}",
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
            // Over before the kill: the next pauses fall within the time its overlay was up.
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

        // The next start reads the killed one's journal and shows what it hid.
        let again = App::start_again(&ctx.app);
        wait_for(LET_GO, || {
            at_start(&s)?;
            ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
            Ok(())
        })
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

/// No registration really fails here (unprovokable); `wingspan::motion::step` tests that path.
pub fn thumbnail_failure_goes_instant(ctx: &Ctx) -> Result<(), String> {
    /// Destroyed by its own thread this many µs after its maximize, or closed this many ms after.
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

/// A close must land in `EnterMoved` (mid-grow); six with none is a miss, retried.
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
        "closed during the grow, each undone with no full-screen space shown: {during_grow} of 6"
    ));
    finish(&s)
}

/// Many VM grows start at their end, leaving `EnterMoved` no time: 12 rounds miss under 1 in 100.
const CLOSE_TRIES: u32 = 12;

/// Back where it was before the maximize, shown, nothing cloaked or journaled.
fn back_at(s: &Start, w: &TestWindow, old: RECT) -> Result<(), String> {
    settles(|| {
        ensure!(!w.is_maximized(), "the window is maximized");
        let frame = w.frame();
        ensure!(
            near(frame, old),
            "the window's frame is {frame:?}, want {old:?} as before the maximize"
        );
        ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
        at_start(s)
    })
}

/// When the overlay's thread is paused, so the enter waits there for the click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Before the maximize: nothing is up yet.
    Asked,
    /// Right after `anim: shown`: the window grows on screen.
    Shown,
}

/// The enter held at `at` and its button clicked there: it is undone, nothing entered, the overlay down.
fn click_in_held_enter(s: &Start, overlay: HWND, at: Held) -> Result<(), String> {
    let landed = set_up_tries_n(s, CLOSE_TRIES, || {
        let w = TestWindow::open("e2e leave during a held animation");
        let id = log_id(&w);
        let old = w.frame();
        let since = log_lines().len();
        let said = |what: &str| {
            let prefix = format!("{what} {id} ");
            log_lines()
                .get(since..)
                .is_some_and(|new| new.iter().any(|l| l.starts_with(&prefix)))
        };
        let mut held = None;
        if at == Held::Asked {
            held = Some(HeldThread::hold(overlay)?);
        }
        maximize_by_api(&w);
        let there = match at {
            Held::Asked => wait_until(TIMEOUT, || said("anim: asked")),
            Held::Shown => shown_since(&id, since),
        };
        if !there {
            drop(held);
            undo(&w)?;
            return Ok(Err("its enter was not animated".to_owned()));
        }
        if at == Held::Shown {
            held = Some(HeldThread::hold(overlay)?);
        }
        click_at(w.maximize_button_now());
        wait_until(TIMEOUT, || said("anim: over"));
        drop(held);
        let all = all_over(&id, since)?;
        // The watchdog ended the enter, a second after its start or 1.465 s once its picture was up: the click came too late for this try.
        if all.iter().any(Told::gave_up) {
            undo(&w)?;
            return Ok(Err(format!("the watchdog came before the click: {all:?}")));
        }
        let abort = all.first().and_then(|t| t.abort.clone());
        let stage = abort.as_deref().and_then(|l| field(l, "stage"));
        if at == Held::Shown && stage != Some("EnterMoved") {
            undo(&w)?;
            return Ok(Err(format!("not clicked during the grow: {all:?}")));
        }
        ensure!(
            matches!(&all[..], [one] if one.what == "enter" && one.aborted()),
            "clicked in the held enter, want that one animation aborted: {all:?}"
        );
        back_at(s, &w, old)?;
        ensure!(!said("enter"), "the undone enter was made all the same");
        ensure!(
            leave_lines(&id).is_empty(),
            "nothing was entered, yet it left: {:?}",
            leave_lines(&id)
        );
        match at {
            Held::Asked => ensure!(!visible(overlay), "the undone enter's overlay came up"),
            Held::Shown => ensure!(
                wait_until(TIMEOUT, || !visible(overlay)),
                "the undone enter's overlay is still up"
            ),
        }
        Ok(Ok(abort.unwrap_or_default()))
    })
    .map_err(|e| format!("a click in an enter held at {at:?}: {e}"))?;
    note(landed);
    Ok(())
}

/// The maximize button during the enter: a press always leaves, whatever the enter had done.
pub fn leave_during_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    click_in_held_enter(&s, overlay, Held::Asked)?;
    click_in_held_enter(&s, overlay, Held::Shown)?;
    // How far the enter is by each click is up to the machine: on a slow one its grow starts at its end.
    let mut outcomes = Vec::new();
    for delay in [0, 25, 50, 100, 200, 300] {
        let w = TestWindow::open(&format!("e2e leave during animation {delay}"));
        let id = log_id(&w);
        let old = w.frame();
        let since = log_lines().len();
        maximize_by_api(&w);
        let seen = shown_since(&id, since);
        thread::sleep(Duration::from_millis(delay));
        // Where the button is now: waiting for a caption's conceal would press after the enter.
        click_at(w.maximize_button_now());
        // Z16: a press after the conceal hit the client, so press the shown caption, as a user would.
        let conceal = format!("caption conceal {id} ");
        let took = wait_until(Duration::from_secs(1), || {
            !leave_lines(&id).is_empty() || near(w.frame(), old)
        });
        if !took && log_lines()[since..].iter().any(|l| l.starts_with(&conceal)) {
            note(format!(
                "{delay} ms: the caption hid before the press; pressed it shown"
            ));
            click_at(w.maximize_button());
        }
        back_at(&s, &w, old)
            .map_err(|e| format!("clicked {delay} ms after the overlay came up: {e}"))?;
        // Once full screen, the press is a toggle; before that, the enter is undone with no leave.
        let leaves = leave_lines(&id);
        ensure!(
            leaves.iter().all(|l| field(l, "reason") == Some("toggle")),
            "clicked {delay} ms after: leave lines {leaves:?}, want each `reason=toggle`"
        );
        let all = all_over(&id, since).map_err(|e| format!("clicked {delay} ms after: {e}"))?;
        ensure!(
            wait_until(TIMEOUT, || overlay_down(overlay, &id, since)),
            "clicked {delay} ms after: the overlay is still up"
        );
        let how: Vec<String> = all
            .iter()
            .map(|t| format!("{} {}", t.what, t.outcome()))
            .collect();
        outcomes.push(format!("{delay} ms (shown seen {seen}): {how:?}"));
    }
    note(outcomes.join("; "));
    finish(&s)
}

/// Minimized in the enter's last stage, its space made and the overlay still up: home is shown, and the keys bring it back.
pub fn minimize_during_animation(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let h = TestWindow::open("e2e minimize during animation home");
    let screen = primary_screen();
    let (w, old) = set_up_tries_n(&s, CLOSE_TRIES, || {
        let w = TestWindow::open("e2e minimize during animation");
        let old = w.frame();
        let id = log_id(&w);
        let since = log_lines().len();
        let said = |what: &str| {
            let prefix = format!("{what} {id} ");
            log_lines()
                .get(since..)
                .is_some_and(|new| new.iter().any(|l| l.starts_with(&prefix)))
        };
        maximize_by_api(&w);
        ensure!(look_until(TIMEOUT, || said("enter")), "it did not enter");
        let held = HeldThread::hold(overlay)?;
        w.minimize();
        wait_until(TIMEOUT, || said("anim: over"));
        drop(held);
        let all = all_over(&id, since)?;
        let stage = all
            .first()
            .and_then(|t| t.abort.as_deref())
            .and_then(|l| field(l, "stage"));
        if stage == Some("EnterSwitched") {
            return Ok(Ok((w, old)));
        }
        let missed = format!("not minimized in its last stage: {all:?}");
        // Seen first, or the restore overtakes it.
        wait_until(TIMEOUT, || said("minimized"));
        w.restore();
        full_screen(&w)?;
        leave_by_api(&w);
        left_full_screen(&w, old)?;
        Ok(Err(missed))
    })?;
    let own = entered_space(&log_id(&w))?;
    let home_shown = || {
        ensure!(w.is_minimized(), "the window is no longer minimized");
        ensure!(!is_cloaked(h.hwnd()), "the home window is hidden");
        let strip = strip_of(&screen.device);
        ensure!(
            strip
                .as_ref()
                .is_some_and(|x| x.shown != own && x.spaces.contains(&(own, true))),
            "want home shown and the full-screen space {own} kept: {strip:?}"
        );
        Ok(())
    };
    wait_for(TIMEOUT, home_shown).and_then(|()| holds(OBSERVE, home_shown))?;
    move_to(centre(screen.rect));
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        ensure!(!w.is_minimized(), "the window is still minimized");
        shows(&screen.device, own)
    })
    .map_err(|e| format!("its space shown by the keys: {e}"))?;
    full_screen(&w)?;
    leave_by_api(&w);
    left_full_screen(&w, old)?;
    finish(&s)
}

pub fn enter_then_leave_back_to_back(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e back to back");
    let id = log_id(&w);
    let rect = w.frame();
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
        w.click_maximize_button();
        back_at(&s, &w, rect).map_err(|e| format!("round {round}: {e}"))?;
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

pub fn no_start_rect_goes_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let w = TestWindow::open("e2e mostly off screen");
    let id = log_id(&w);
    let monitor = w.monitor();
    w.place(monitor.right - 100, monitor.top + 100, 640, 420);
    // wingspan notes the window's frame as it hears of the move; a moment for that.
    thread::sleep(OPEN_WAIT);
    if foreground() != w.hwnd() {
        w.activate();
    }
    let old = w.frame();
    let since = log_lines().len();
    maximize_by_api(&w);
    full_screen(&w)?;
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
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the leave: {e}"))?;
    finish(&s)
}

/// By its class alone a Chromium window is like any other: it grows.
pub fn chromium_window_grows(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open_chromium("e2e chromium");
    let id = log_id(&w);
    let restored = w.frame();
    let ran = set_up_tries(&s, || {
        let round = enter_round(&w, &s, &id, restored, true)?;
        let t = round.only("enter")?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        ran_its_course(t, &round.lines, "full", &round.events, overlay, w.hwnd()).map(Ok)
    })?;
    note(ran);
    drop(w);
    finish(&s)
}

/// The two colours of [`CHROME_BLINKING`]'s page, all of it one or the other.
const BLINKS: [[u8; 3]; 2] = [[255, 0, 255], [0, 255, 0]];

/// The least of the grow to look at: the page changes colour in its second half too.
const GROW_SEEN: Duration = Duration::from_millis(250);

/// Google Chrome goes on drawing under the overlay: its page changes colour during the grow too, and shows nothing else.
pub fn chrome_draws_while_it_grows(ctx: &Ctx) -> Result<(), String> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let (w, _closes) = open(&CHROME_BLINKING)?;
    let id = log_id(&w);
    let (restored, monitor) = (w.frame(), w.monitor());
    // In the page before, during and after; the other is reached by the grow only.
    let middle = centre(restored);
    let far = (monitor.right - 60, monitor.bottom - 60);
    for colour in BLINKS {
        ensure!(
            wait_until(TIMEOUT, || pixel(middle.x, middle.y) == colour),
            "set-up: the page is never {colour:?}: {:?}",
            pixel(middle.x, middle.y)
        );
    }
    let looked = set_up_tries_n(&s, CLOSE_TRIES, || {
        let started = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let looking = thread::spawn(move || {
            let mut seen: Vec<Pixels> = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                let now = (pixel(middle.x, middle.y), pixel(far.0, far.1));
                if seen.last().is_none_or(|&(_, a, b)| (a, b) != now) {
                    seen.push((started.elapsed().as_millis(), now.0, now.1));
                }
            }
            seen
        });
        let since = log_lines().len();
        maximize_by_api(&w);
        shown_since(&id, since);
        let shown = started.elapsed();
        let done = full_screen(&w).and_then(|_| all_over(&id, since));
        stop.store(true, Ordering::Relaxed);
        let seen = looking.join().unwrap_or_default();
        let all = done?;
        leave_by_api(&w);
        left_full_screen(&w, restored).map_err(|e| format!("after the leave: {e}"))?;
        all_over(&id, since)?;
        let [t] = &all[..] else {
            return Err(format!("want one enter animation: {all:?}"));
        };
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let told = |name: &str| t.shown.as_deref().and_then(|l| field(l, name));
        let start: f64 = told("start").and_then(|v| v.parse().ok()).unwrap_or(1.0);
        let before: Option<u64> = told("since_ms").and_then(|v| v.parse().ok());
        let grew = t.total_ms().zip(before).map(|(all, at)| all - at.min(all));
        let grew = Duration::from_millis(grew.unwrap_or(0));
        // Two refreshes short of its end: the window itself is not up yet.
        let end = (shown + grew).saturating_sub(Duration::from_millis(33));
        if start > 0.5 || end < shown + GROW_SEEN {
            return Ok(Err(format!(
                "too little of the grow to look at: from {start} for {} ms",
                grew.as_millis()
            )));
        }
        ensure!(
            seen.iter().all(|(_, middle, _)| BLINKS.contains(middle)),
            "the middle of the page showed something else: {seen:?}"
        );
        // Its second half: Chrome may take a moment to find itself covered.
        let during = ((shown + end) / 2).as_millis()..end.as_millis();
        let changes = seen
            .windows(2)
            .filter(|two| two[0].1 != two[1].1 && during.contains(&two[1].0))
            .count();
        ensure!(
            changes > 0,
            "the page stood still in the grow's second half, {during:?} ms: {seen:?}"
        );
        ensure!(
            seen.last().is_some_and(|(_, _, far)| BLINKS.contains(far)),
            "the page does not reach the bottom right once it is full screen: {seen:?}"
        );
        Ok(Ok(format!(
            "from {start}, {changes} changes of colour in {during:?} ms; (ms, middle, bottom right): {seen:?}"
        )))
    })?;
    note(looked);
    finish(&s)
}

/// Windows' two animation settings (see `wingspan::motion::WindowsAnimates`): `(effects, min_max)`.
fn windows_animation() -> Result<(bool, bool), String> {
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let mut effects = TRUE;
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut min_max = ANIMATIONINFO {
        cbSize: size,
        iMinAnimate: 1,
    };
    // SAFETY: plain queries into a BOOL and an ANIMATIONINFO that outlive them, sized as asked.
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

/// In this session's memory only: no `SPIF_UPDATEINIFILE`, no `SPIF_SENDCHANGE`.
fn set_windows_animation((effects, min_max): (bool, bool)) -> Result<(), String> {
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut info = ANIMATIONINFO {
        cbSize: size,
        iMinAnimate: i32::from(min_max),
    };
    // SAFETY: plain calls; effects take the BOOL as the pointer; the ANIMATIONINFO outlives it.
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

/// Put back when dropped; memory only, so even a killed driver's change ends at sign-out.
pub(crate) struct WindowsAnimation {
    found: (bool, bool),
}

impl WindowsAnimation {
    /// Notes what they are now; changes nothing yet.
    pub(crate) fn hold() -> Result<WindowsAnimation, String> {
        Ok(WindowsAnimation {
            found: windows_animation()?,
        })
    }

    /// Sets them to `want` (`(effects, min_max)`) and checks Windows says so.
    pub(crate) fn set(&self, want: (bool, bool)) -> Result<(), String> {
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

/// The leave ends in a slide, so it is instant only with the effects off; the settings are read at each enter.
pub fn windows_animations_off_goes_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let _overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animations off");
    let id = log_id(&w);
    let rect = w.frame();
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
        full_screen(&w).map_err(|e| format!("{what}: {e}"))?;
        leave_by_api(&w);
        left_full_screen(&w, rect).map_err(|e| format!("{what}, after the leave: {e}"))?;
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
        let leaves = usize::from(want.0);
        ensure!(
            count("leave") == leaves,
            "{what}: want {leaves} leave animations: {all:?}"
        );
        notes.push(format!("{what}: {}", tally(&all)));
    }
    drop(windows);
    for line in notes {
        note(line);
    }
    finish(&s)
}

/// A guest stall can freeze both threads for seconds (VM); `wingspan::motion` tests stuck ones.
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
            ensure!(
                !w.is_maximized() && covers(w.frame(), w.monitor()),
                "the window is not full screen yet"
            );
            Ok(())
        })
        .map_err(|e| format!("cycle {cycle}, enter: {e}"))?;
        // A press always leaves, however soon after the enter.
        w.click_maximize_button();
        wait_for(TIMEOUT, || {
            ensure!(logged("leave", &id).len() >= cycle, "no leave line yet");
            ensure!(
                !w.is_maximized() && !covers(w.frame(), w.monitor()),
                "the window is still full screen"
            );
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
                guarded || u128::from(up) <= 2 * WATCHDOG.as_millis() + u128::from(DURATION_MS),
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

/// How far past a second from the ask a late animation is held.
const PAST_THE_SECOND: Duration = Duration::from_millis(50);

/// A late leave's picture comes up no sooner than this after the ask: its second from "up" ends well past the ask's.
const LATE_UP: Duration = Duration::from_millis(300);

/// Held past a second from the ask, but not from "up", as a slow compositor holds it: it still runs to its end.
pub fn late_animations_run_their_course(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e late animation");
    let id = log_id(&w);
    let restored = w.frame();
    let enter = set_up_tries_n(&s, SET_UP_TRIES, || {
        if foreground() != w.hwnd() {
            w.activate();
        }
        let since = log_lines().len();
        maximize_by_api(&w);
        let ran = held_past_the_second(overlay, &id, since, "enter")?;
        full_screen(&w).map_err(|e| format!("after the enter: {e}"))?;
        if ran.is_err() {
            leave_by_api(&w);
            left_full_screen(&w, restored).map_err(|e| format!("after a missed enter: {e}"))?;
        }
        Ok(ran)
    })?;
    note(enter);
    let leave = set_up_tries_n(&s, SET_UP_TRIES, || {
        if !covers(w.frame(), w.monitor()) {
            maximize_by_api(&w);
            full_screen(&w).map_err(|e| format!("before the leave: {e}"))?;
        }
        slides_over(app.pid())?;
        let since = log_lines().len();
        leave_by_api(&w);
        let ran = held_past_the_second(overlay, &id, since, "leave")?;
        left_full_screen(&w, restored).map_err(|e| format!("after the leave: {e}"))?;
        Ok(ran)
    })?;
    note(leave);
    finish(&s)
}

/// The overlay's thread held once the switch is made, till past a second from the ask (a leave's before "up" too).
fn held_past_the_second(
    overlay: HWND,
    id: &str,
    since: usize,
    what: &str,
) -> Result<Result<String, String>, String> {
    if !said_since(&format!("anim: asked {id} "), since) {
        return Ok(Err(format!("the {what} was not animated")));
    }
    let asked = Instant::now();
    let length = if what == "enter" {
        Duration::from_millis(u64::from(DURATION_MS))
    } else {
        let held = HeldThread::hold(overlay)?;
        watch_till(asked + LATE_UP, || true);
        drop(held);
        Duration::ZERO
    };
    let switched = said_since(&format!("{what} {id} "), since);
    let held = HeldThread::hold(overlay)?;
    watch_till(asked + WATCHDOG + PAST_THE_SECOND, || true);
    drop(held);
    ensure!(switched, "no `{what}` line: {:?}", anim_about(id));
    let all = all_over(id, since)?;
    let [t] = &all[..] else {
        return Err(format!("want one {what} animation: {all:?}"));
    };
    let over = t.over_after().unwrap_or_default();
    if t.done() {
        return Ok(if over >= WATCHDOG {
            Ok(format!(
                "{what} done {} ms after the ask, overlay up {} ms",
                over.as_millis(),
                t.up_ms().unwrap_or_default()
            ))
        } else {
            Err(format!(
                "the {what} was over {} ms after the ask, before it was held",
                over.as_millis()
            ))
        });
    }
    ensure!(t.gave_up(), "the {what} did not run its course: {t:?}");
    match t.cut_after_up() {
        Some(up) if up < WATCHDOG + length => Err(format!(
            "the {what} was cut {} ms after it came up, want {} at least: {t:?}",
            up.as_millis(),
            (WATCHDOG + length).as_millis()
        )),
        Some(up) => Ok(Err(format!(
            "the {what} was not done {} ms after it came up",
            up.as_millis()
        ))),
        None => Ok(Err(format!(
            "the {what} was not up within a second of the ask"
        ))),
    }
}

/// Both threads held past a second from the ask: not up by then, it never plays, though the engine hears "up" first.
pub fn animation_up_too_late_is_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animation up too late");
    let id = log_id(&w);
    let restored = w.frame();
    let story = set_up_tries_n(&s, SET_UP_TRIES, || {
        if foreground() != w.hwnd() {
            w.activate();
        }
        let since = log_lines().len();
        maximize_by_api(&w);
        let asked = said_since(&format!("anim: asked {id} "), since).then(Instant::now);
        if let Some(asked) = asked {
            let drawing = HeldThread::hold(overlay)?;
            let engine = HeldThread::hold(app.window()?)?;
            watch_till(asked + WATCHDOG + PAST_THE_SECOND, || true);
            drop(drawing);
            // Up or cut, before the engine hears of anything.
            let told = any_said_since(
                &[
                    format!("anim: shown {id} "),
                    format!("anim: enter cut {id} "),
                ],
                since,
            );
            drop(engine);
            ensure!(told, "neither up nor cut: {:?}", anim_about(&id));
        }
        full_screen(&w)?;
        slides_over(app.pid())?;
        let all = all_over(&id, since)?;
        leave_by_api(&w);
        left_full_screen(&w, restored)?;
        slides_over(app.pid())?;
        let [t] = &all[..] else {
            return Ok(Err(format!("want one enter animation: {all:?}")));
        };
        let up_after = t
            .shown
            .as_deref()
            .and_then(|l| field(l, "in_us")?.parse().ok())
            .map(Duration::from_micros);
        Ok(match up_after {
            Some(up) if up < WATCHDOG => Err(format!(
                "it was up {} ms after the ask, before it was held",
                up.as_millis()
            )),
            Some(up) => {
                return Err(format!(
                    "it still came up {} ms after the ask: {t:?}",
                    up.as_millis()
                ));
            }
            None => {
                ensure!(t.gave_up(), "not up in time, yet not instant: {t:?}");
                Ok(format!("never up: {}", t.end.as_deref().unwrap_or("-")))
            }
        })
    })?;
    note(story);
    finish(&s)
}

/// Its overlay's thread held as the backdrop comes up, till the engine gave up on it: going on, it shows no black.
pub fn given_up_on_as_it_comes_up_shows_nothing(ctx: &Ctx) -> Result<(), String> {
    const FRAME: Duration = Duration::from_millis(17);
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animation given up on");
    let id = log_id(&w);
    let restored = w.frame();
    let backdrop = backdrop_of(app.pid()).ok_or("set-up: wingspan has no backdrop")?;
    let story = set_up_tries_n(&s, SET_UP_TRIES, || {
        if foreground() != w.hwnd() {
            w.activate();
        }
        let since = log_lines().len();
        maximize_by_api(&w);
        let asked = Instant::now();
        while !visible(backdrop) && asked.elapsed() < WATCHDOG {
            thread::yield_now();
        }
        let held = HeldThread::hold(overlay)?;
        let caught = visible(backdrop) && alpha(backdrop) == Some(0);
        let over = said_since(&format!("anim: over {id} "), since);
        drop(held);
        let went_on = Instant::now();
        let (mut first, mut opaque) = (None, Duration::ZERO);
        while went_on.elapsed() < WATCHDOG {
            if visible(backdrop) && alpha(backdrop) == Some(u8::MAX) {
                opaque = first.get_or_insert_with(Instant::now).elapsed();
            }
            thread::yield_now();
        }
        ensure!(
            over,
            "the engine did not give up on it: {:?}",
            anim_about(&id)
        );
        full_screen(&w)?;
        slides_over(app.pid())?;
        leave_by_api(&w);
        left_full_screen(&w, restored)?;
        slides_over(app.pid())?;
        if !caught {
            return Ok(Err(
                "not held between the backdrop's show and its black".to_owned()
            ));
        }
        ensure!(
            opaque < FRAME,
            "the backdrop was opaque again for {} ms after the engine cleared it: {:?}",
            opaque.as_millis(),
            anim_about(&id)
        );
        Ok(Ok(format!(
            "held as it came up, then opaque for {} us",
            opaque.as_micros()
        )))
    })?;
    note(story);
    finish(&s)
}

/// A hung animation is down this soon after its time is over; later is the guest's stall, tried again.
const HANG_SLACK: Duration = Duration::from_millis(500);

/// A thread of wingspan's that hangs during an animation.
struct Hang {
    /// `enter` or `leave`.
    what: &'static str,
    /// It hangs from this log line of the window on.
    from: &'static str,
    /// The engine's thread hangs, not the overlay's.
    engine: bool,
    /// What the animation may take from "up"; `None`: it hangs before that, so a second from the ask.
    from_up: Option<Duration>,
}

/// Either thread hung: the other clears the screen in time, the window ends where it belongs, the next animation is whole.
pub fn hung_animation_comes_down_by_itself(ctx: &Ctx) -> Result<(), String> {
    let enters = WATCHDOG + Duration::from_millis(u64::from(DURATION_MS));
    let hang = |what, from, engine, from_up| Hang {
        what,
        from,
        engine,
        from_up,
    };
    let hangs = [
        hang("enter", "anim: asked", false, None),
        hang("enter", "enter", false, Some(enters)),
        hang("enter", "anim: asked", true, Some(enters)),
        hang("leave", "leave", false, Some(WATCHDOG)),
        hang("leave", "anim: asked", true, Some(WATCHDOG)),
    ];
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e hung animation");
    let restored = w.frame();
    let home = at_left(w.monitor());
    ensure!(
        !white(home) && !black(home),
        "set-up: home is white or black at the left: {home:?}"
    );
    for hang in &hangs {
        let half = |what: &str, since: usize| {
            if hang.what == what {
                comes_down(&app, overlay, &w, hang, home, since)
            } else {
                at_full_strength(&app, &w, what, since)
            }
        };
        let story = set_up_tries_n(&s, SET_UP_TRIES, || {
            if foreground() != w.hwnd() {
                w.activate();
            }
            let entered = log_lines().len();
            maximize_by_api(&w);
            let enter = half("enter", entered)?;
            full_screen(&w)?;
            slides_over(app.pid())?;
            let left = log_lines().len();
            leave_by_api(&w);
            let leave = half("leave", left)?;
            left_full_screen(&w, restored)?;
            slides_over(app.pid())?;
            Ok(enter.and_then(|enter| leave.map(|leave| format!("{enter}; {leave}"))))
        })
        .map_err(|e| {
            format!(
                "{} hung from `{}` (engine {}): {e}",
                hang.what, hang.from, hang.engine
            )
        })?;
        note(story);
    }
    finish(&s)
}

/// One hang: down while it lasts, neither before the animation's time is over nor long after.
fn comes_down(
    app: &App,
    overlay: HWND,
    w: &TestWindow,
    hang: &Hang,
    home: [u8; 3],
    since: usize,
) -> Result<Result<String, String>, String> {
    let id = log_id(w);
    let what = hang.what;
    if !said_since(&format!("{} {id} ", hang.from), since) {
        return Ok(Err(format!("no `{}` line", hang.from)));
    }
    let hung = if hang.engine { app.window()? } else { overlay };
    let held = HeldThread::hold(hung)?;
    let before = at_left(w.monitor());
    let ends = if hang.engine {
        vec![
            format!("anim: {what} cut {id} "),
            format!("anim: {what} done {id} "),
        ]
    } else {
        vec![format!("anim: over {id} ")]
    };
    let came = any_said_since(&ends, since);
    let told = Instant::now();
    // The overlay's thread hides its own windows; with it hung, the screen itself must be clear of them.
    let mut seen = [0; 3];
    let clear = came
        && look_until(TIMEOUT, || {
            seen = at_left(w.monitor());
            if hang.engine {
                !visible(overlay) && !backdrop_of(app.pid()).is_some_and(visible)
            } else if what == "enter" {
                white(seen)
            } else {
                seen == home
            }
        });
    let (cleared, hung_for) = (told.elapsed(), held.since.elapsed());
    drop(held);
    ensure!(
        came,
        "nothing took it down in {} ms while the thread hung: {:?}",
        hung_for.as_millis(),
        anim_about(&id)
    );
    let all = all_over(&id, since)?;
    let [t] = &all[..] else {
        return Err(format!("want one {what} animation: {all:?}"));
    };
    if t.done() {
        return Ok(Err(format!("the {what} was over before the hang")));
    }
    ensure!(
        hang.engine || what == "enter" || white(before),
        "the leave's picture was not on screen as the thread hung: {before:?}: {t:?}"
    );
    ensure!(
        clear,
        "still on screen while the thread hung: {seen:?} at the left, home {home:?}: {t:?}"
    );
    let (took, want) = match (hang.from_up, t.cut_after_up()) {
        (Some(want), Some(up)) => (up, want),
        (None, None) => (t.watchdog_after().unwrap_or_default(), WATCHDOG),
        _ => {
            return Ok(Err(format!(
                "the hang came too late or too soon for its overlay: {t:?}"
            )));
        }
    };
    let early = if hang.engine {
        GUARD_SLACK
    } else {
        Duration::ZERO
    };
    ensure!(
        took + early >= want,
        "taken down after {} ms, want {}: {t:?}",
        took.as_millis(),
        want.as_millis()
    );
    if took + cleared > want + patient(HANG_SLACK) {
        return Ok(Err(format!(
            "down only after {} ms of {}, off the screen {} ms later",
            took.as_millis(),
            want.as_millis(),
            cleared.as_millis()
        )));
    }
    let taken = |l: &str| l.contains("taken_down=true");
    if !hang.engine && hang.from_up.is_some() && !t.over.as_deref().is_some_and(taken) {
        return Ok(Err(format!(
            "the thread had taken it down before it hung: {t:?}"
        )));
    }
    Ok(Ok(format!(
        "{what} hung from `{}` (engine {}): down after {} ms of {}, seen {} ms later (at the left {before:?}, then {seen:?}), over {} us after the watchdog",
        hang.from,
        hang.engine,
        took.as_millis(),
        want.as_millis(),
        cleared.as_millis(),
        t.over_after_watchdog()
            .map_or_else(|| "-".to_owned(), |us| us.as_micros().to_string())
    )))
}

/// An animation whose backdrop, cleared by the engine at the last hang, is seen opaque again.
fn at_full_strength(
    app: &App,
    w: &TestWindow,
    what: &str,
    since: usize,
) -> Result<Result<String, String>, String> {
    let id = log_id(w);
    let backdrop = backdrop_of(app.pid()).ok_or("wingspan has no backdrop")?;
    let over = format!("anim: over {id} ");
    let mut most = None;
    look_until(TIMEOUT, || {
        if visible(backdrop) {
            most = most.max(alpha(backdrop));
        }
        most == Some(u8::MAX) || logged_since(std::slice::from_ref(&over), since)
    });
    if most == Some(u8::MAX) {
        return Ok(Ok(format!("the {what}'s backdrop opaque")));
    }
    let all = all_over(&id, since)?;
    ensure!(
        most.is_none() || !all.iter().any(Told::done),
        "the {what} ran with its backdrop at {most:?} of 255: {all:?}"
    );
    Ok(Err(format!("the {what} did not run its course: {all:?}")))
}

/// Asked for while the last one's thread still hangs: that one's end does not take the new backdrop away.
pub fn next_animation_after_a_hang_keeps_its_backdrop(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animation after a hang");
    let id = log_id(&w);
    let restored = w.frame();
    let backdrop = backdrop_of(app.pid()).ok_or("set-up: wingspan has no backdrop")?;
    let story = set_up_tries_n(&s, SET_UP_TRIES, || {
        if foreground() != w.hwnd() {
            w.activate();
        }
        let entered = log_lines().len();
        maximize_by_api(&w);
        let switched = said_since(&format!("enter {id} "), entered);
        let held = HeldThread::hold(overlay)?;
        let over = said_since(&format!("anim: over {id} "), entered);
        full_screen(&w)?;
        let left = log_lines().len();
        leave_by_api(&w);
        let asked = format!("anim: asked {id} ");
        said_since(&asked, left);
        let seq = log_lines()[left..]
            .iter()
            .find(|l| l.starts_with(&asked))
            .and_then(|l| field(l, "seq").map(str::to_owned));
        drop(held);
        let shown = [format!("anim: shown {id} ")];
        let ends = ["done", "cut"]
            .map(|how| format!("anim: slide {how} seq={} ", seq.as_deref().unwrap_or("?")));
        let (mut looks, mut bare) = (0, 0);
        look_until(TIMEOUT, || {
            // In this order, so that a look counts only if it was up before and after.
            let up = logged_since(&shown, left);
            let gone = visible(overlay) && !visible(backdrop);
            let ended = logged_since(&ends, left);
            if up && !ended {
                looks += 1;
                bare += u32::from(gone);
            }
            ended
        });
        left_full_screen(&w, restored)?;
        slides_over(app.pid())?;
        let hung = all_over(&id, entered)?;
        if !switched || !over || !hung.first().is_some_and(|t| !t.done()) || looks == 0 {
            return Ok(Err(format!("no hang, or no animation after it: {hung:?}")));
        }
        ensure!(
            bare == 0,
            "the leave ran without its backdrop in {bare} of {looks} looks: {hung:?}"
        );
        Ok(Ok(format!("the leave kept its backdrop in {looks} looks")))
    })?;
    note(story);
    finish(&s)
}

/// The overlay is wingspan's, not the shell's: it shows again after the restart.
pub fn animation_survives_explorer_restart(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
    let w = TestWindow::open("e2e animation and Explorer");
    let id = log_id(&w);
    let rect = w.frame();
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
        full_screen(&w).map_err(|e| format!("{round}: {e}"))?;
        leave_by_api(&w);
        left_full_screen(&w, rect).map_err(|e| format!("{round}: {e}"))?;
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

/// If the animation was over before the quit came, that is a set-up miss, retried.
pub fn quit_during_animation(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let landed = set_up_tries(&s, || {
        let app = App::start_with(&ctx.app, Some(MAC));
        let (pid, overlay) = (app.pid(), overlay(&app)?);
        let a = TestWindow::open("e2e quit during animation A");
        let a_old = a.rect();
        maximize_by_api(&a);
        full_screen(&a).map_err(|e| format!("A: {e}"))?;
        // B opens on A's space (a dialog's frame: M9 leaves it there).
        let b = TestWindow::open_dialog("e2e quit during animation B");
        let b_old = b.rect();
        let id = log_id(&b);
        let since = log_lines().len();
        maximize_by_api(&b);
        ensure!(
            shown_since(&id, since),
            "B's grow never came up: {:?}",
            anim_lines()
        );
        let took = app.quit();
        // Its own settings are mac, whatever `--animation` says.
        let limit = patient(QUIT_WITHIN);
        ensure!(
            took < limit,
            "quit took {} ms, want under {} ms",
            took.as_millis(),
            limit.as_millis()
        );
        ensure!(!process_alive(pid), "process {pid} still exists");
        ensure!(
            windows_of(pid).is_empty() && overlay_of(pid).is_none(),
            "windows of the quit wingspan are left (its overlay among them: {})",
            windows_of(pid).contains(&overlay)
        );
        settles(|| {
            shown_maximized(&s, &[("A", &a, a_old), ("B", &b, b_old)])?;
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

/// B is filled: its grace is judged by when its maximize happened, not when its turn came.
pub fn open_maximized_during_animation_fills(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    let overlay = overlay(&app)?;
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
        // A's maximize is queued now: B's comes after it, so its turn comes after A's enter.
        let _ = go.send(());
        // A fast guest's grow is over before B's grace: held past it, as a slow guest holds it.
        let held = wait_until(TIMEOUT, || a_said(&began))
            .then(|| HeldThread::hold(overlay))
            .transpose()?;
        let a_animated = held.is_some();
        // The window says when it maximized just after it did.
        let b_done = || b.is_maximized() && b.maximized_after().is_some();
        let maximized = match held {
            Some(held) => {
                // Let go well before wingspan's watchdog, whatever B does meanwhile.
                let release = (b.appeared() + OPEN_GRACE + SIGHT_LAG + HELD_PAST)
                    .min(held.since + WATCHDOG - WATCHDOG_MARGIN);
                let done = watch_till(release, b_done);
                drop(held);
                done || wait_until(TIMEOUT, b_done)
            }
            None => wait_until(TIMEOUT, b_done),
        };
        let animated = maximized && a_animated;
        let b_id = log_id(&b);
        let b_after = b.maximized_after();
        // Only a B that maximized itself well within wingspan's grace is sure to be judged by it.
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
            undo(&a)?;
            return Ok(Err(why));
        }
        // A's enter ends as ever: full screen on its space, tracked.
        wait_for(TIMEOUT, || {
            let enters = logged("enter", &a_id);
            enters
                .last()
                .filter(|l| !l.starts_with("enter failed"))
                .ok_or_else(|| format!("A has no enter line: {enters:?}"))?;
            ensure!(
                !a.is_maximized() && covers(a.frame(), a.monitor()) && !is_cloaked(a.hwnd()),
                "A is not full screen and shown"
            );
            Ok(())
        })
        .map_err(|e| format!("A: {e}"))?;
        // B left alone; its maximize made it foreground, so one after the grace is rightly entered.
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
            Ok(())
        });
        if let Err(e) = alone {
            if b_late {
                drop(b);
                undo(&a)?;
                return Ok(Err(late(format!("was not left alone ({e})"))));
            }
            return Err(format!("B: {e}"));
        }
        // And judged by the grace, timed by when its maximize happened.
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
                undo(&a)?;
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
        ensure!(
            line_of(&format!("fill {b_id} ")) > line_of(&grace_prefix),
            "B was not filled after its `opened maximized` line: {raw:?}"
        );
        // B opened FIRST_SIGHT or more before A's maximize: its turn came this much later, or more.
        let turn = FIRST_SIGHT.as_millis() + u128::from(grace_ms.saturating_sub(began_ms));
        if turn <= (OPEN_GRACE + SIGHT_LAG).as_millis() {
            drop(b);
            undo(&a)?;
            return Ok(Err(format!(
                "B's turn came only {turn} ms or more after B opened, not surely after wingspan's grace of {} ms: a build that judged the grace by the turn would pass too",
                OPEN_GRACE.as_millis()
            )));
        }
        let b_where = if hidden_by_shell(b.hwnd()) {
            "on home, hidden"
        } else {
            "on A's space"
        };
        drop(b);
        undo(&a)?;
        wait_for(TIMEOUT, || at_start(&s)).map_err(|e| format!("A left: {e}"))?;
        Ok(Ok(format!(
            "B maximized itself {b_after} ms after it began to show, while A's enter held the turn; its turn came {turn} ms or more after B opened; filled {b_where}; by the grace: {grace}"
        )))
    })?;
    note(note_of);
    finish(&s)
}

/// wingspan has seen B open by then, and B, maximizing right after A, stays well within its grace.
const FIRST_SIGHT: Duration = Duration::from_millis(300);

/// A's enter in the VM often starts at its end and is over quickly, so many tries miss.
const SET_UP_TRIES: u32 = 12;

/// How long wingspan may take to handle B's first event when idle (a handling-time grace).
const SIGHT_LAG: Duration = Duration::from_millis(50);

/// A's overlay goes on this long after B's grace and lag are over: well short of the watchdog.
const HELD_PAST: Duration = Duration::from_millis(100);

/// The hold ends at least this long before wingspan's watchdog would fire for A.
const WATCHDOG_MARGIN: Duration = Duration::from_millis(200);

/// Below this much left, [`watch_till`] only yields: a VM sleep can wake up to ~150 ms late.
const YIELD_LAST: Duration = Duration::from_millis(200);

/// Watches `done` until `until`, never later; whether it held by then.
fn watch_till(until: Instant, mut done: impl FnMut() -> bool) -> bool {
    let mut seen = false;
    loop {
        seen = seen || done();
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return seen;
        }
        if left > YIELD_LAST {
            thread::sleep(Duration::from_millis(5));
        } else {
            thread::yield_now();
        }
    }
}

/// The thread of one of wingspan's windows paused (the overlay's, as a slow compositor holds the grow); going on when dropped.
pub(crate) struct HeldThread {
    thread: HANDLE,
    /// When it was paused.
    pub(crate) since: Instant,
}

impl HeldThread {
    pub(crate) fn hold(window: HWND) -> Result<HeldThread, String> {
        // SAFETY: plain query; the thread that made the window runs it.
        let thread = unsafe { GetWindowThreadProcessId(window, None) };
        // SAFETY: plain call; the handle is closed by `drop`, or below.
        let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, thread) }
            .map_err(|e| format!("the window's thread: {e}"))?;
        // SAFETY: a thread handle with the right to pause it.
        if unsafe { SuspendThread(handle) } == u32::MAX {
            let e = windows::core::Error::from_win32();
            // SAFETY: the handle opened above.
            let _ = unsafe { CloseHandle(handle) };
            return Err(format!("pause the window's thread: {e}"));
        }
        Ok(HeldThread {
            thread: handle,
            since: Instant::now(),
        })
    }
}

impl Drop for HeldThread {
    fn drop(&mut self) {
        // SAFETY: the handle `hold` opened and paused; closed last.
        unsafe {
            ResumeThread(self.thread);
            let _ = CloseHandle(self.thread);
        }
    }
}

/// B maximizes itself this soon after it shows, well within the grace (as the brief's 300 ms).
const OPENS_MAXIMIZED_AFTER: Duration = Duration::from_millis(300);

/// B goes on moving this long after: an app settling, its last move well past the grace.
const MOVES_ON_FOR: Duration = Duration::from_millis(1100);

/// B2 and C are maximized "by hand" this long after they begin to show.
const BY_HAND_AFTER: Duration = Duration::from_millis(2000);

/// What happens last to a window wingspan has covered already, its enter still under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastAct {
    Restored,
    MaximizedThenRestored,
    Maximized,
    Clicked,
    WinDown,
}

/// wingspan's main thread stands still from right after the cover: what was done last must count once it goes on.
pub fn last_act_during_an_enter_counts(ctx: &Ctx) -> Result<(), String> {
    use LastAct::*;
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    overlay(&app)?;
    let engine = app.window()?;
    let w = TestWindow::open("e2e last act");
    let id = log_id(&w);
    let (old, outer) = (w.frame(), w.rect());
    let covered = || !w.is_maximized() && covers(w.frame(), w.monitor());
    // Its restore rect can be the cover by now.
    let as_before = || {
        undo(&w)?;
        w.place(
            outer.left,
            outer.top,
            outer.right - outer.left,
            outer.bottom - outer.top,
        );
        wait_for(TIMEOUT, || {
            ensure!(near(w.frame(), old), "at {:?}, want {old:?}", w.frame());
            Ok(())
        })
    };
    let end = || {
        let listed = journal().iter().any(|e| e.hwnd == w.hwnd().0 as isize);
        match (listed, w.is_maximized(), w.is_minimized()) {
            (true, false, false) if covered() => "full".to_owned(),
            (true, true, false) => "maximized on its space".to_owned(),
            (false, false, false) if near(w.frame(), old) => "left".to_owned(),
            (_, maximized, minimized) => format!(
                "listed {listed}, maximized {maximized}, minimized {minimized}, at {:?}",
                w.frame()
            ),
        }
    };
    let mut wrong = Vec::new();
    for entering in [true, false] {
        for act in [Restored, MaximizedThenRestored, Maximized, Clicked, WinDown] {
            let when = if entering {
                "in the enter"
            } else {
                "after the enter"
            };
            let what = format!("{act:?} {when}");
            let want = match act {
                // Normal already, so nothing to restore; its restore rect is the cover.
                Restored | MaximizedThenRestored => "full",
                // No press, so an app that fights the enter: it stays as it is.
                Maximized => "maximized on its space",
                Clicked | WinDown => "left",
            };
            let end = set_up_tries_n(&s, SET_UP_TRIES, || {
                if foreground() != w.hwnd() {
                    w.activate();
                }
                let since = log_lines().len();
                let entered = [format!("enter {id} ")];
                maximize_by_api(&w);
                look_until(TIMEOUT, || {
                    covered() && (entering || logged_since(&entered, since))
                });
                let held = HeldThread::hold(engine)?;
                // The enter's first line after the cover: before it, the keys used to be Windows' still.
                let shown = logged_since(&["space shown ".to_owned()], since);
                let done = logged_since(&entered, since);
                let over = logged_since(&[format!("anim: over {id} ")], since);
                let missed = !covered() || over || if entering { shown } else { !done };
                if !missed {
                    match act {
                        Restored => restore_by_api(&w),
                        MaximizedThenRestored => {
                            maximize_by_api(&w);
                            restore_by_api(&w);
                        }
                        Maximized => maximize_by_api(&w),
                        Clicked => w.click_maximize_button(),
                        WinDown => crate::input::win(VK_DOWN),
                    }
                    thread::sleep(FOCUS_HOLD);
                }
                drop(held);
                all_over(&id, since)?;
                if missed {
                    as_before()?;
                    return Ok(Err(format!(
                        "{what}: not caught there (space shown {shown}, entered {done}, animation over {over})"
                    )));
                }
                // Then past wingspan's last look at a fresh full screen: it stays so.
                wait_until(TIMEOUT, || end() == want);
                thread::sleep(FILL_SETTLE + FOCUS_HOLD);
                let end = end();
                as_before()?;
                Ok(Ok(end))
            })?;
            note(format!("{what}: {end}"));
            if end != want {
                wrong.push(format!("{what}: {end}, want {want}"));
            }
        }
    }
    ensure!(wrong.is_empty(), "{}", wrong.join("; "));
    app.quit();
    finish(&s)
}

/// wingspan is paused this long from before C shows: over well before C's maximize.
const PAUSED_FOR: Duration = Duration::from_millis(1500);

/// Paused, then held by A's enter, wingspan judges an opening window by its first move (R19).
pub fn opens_maximized_while_held_up(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    overlay(&app)?;
    let pid = app.pid();
    let a = TestWindow::open("e2e A holds the turn");
    let held = set_up_tries(&s, || held_up_turn(pid, &a))?;
    leave_by_api(&a);
    left_full_screen_anywhere(&a).map_err(|e| format!("A left: {e}"))?;
    filled(&s, &held.b, held.b.work_area()).map_err(|e| format!("B: {e}"))?;
    left_maximized(&held.b2).map_err(|e| format!("B2 at the end: {e}"))?;
    note(&held.story);
    let c = set_up_tries(&s, || hand_maximize_after_pause(pid, &a))?;
    leave_by_api(&c);
    left_full_screen_anywhere(&c).map_err(|e| format!("C left: {e}"))?;
    drop((held, c, a));
    // A clean quit: a wingspan still paused would not answer it.
    app.quit();
    finish(&s)
}

/// What a held-up turn left: B filled (checked once A has left), B2 maximized, and the story.
struct HeldUp {
    b: TestWindow,
    b2: TestWindow,
    story: String,
}

/// Paused: A maximized, B opens maximized and moves on, B2 maximized by hand; A's enter then holds.
fn held_up_turn(pid: u32, a: &TestWindow) -> Result<Result<HeldUp, String>, String> {
    if foreground() != a.hwnd() {
        a.activate();
    }
    let a_id = log_id(a);
    let since = log_lines().len();
    let lines_since = || {
        let mut lines = log_lines();
        lines.split_off(since.min(lines.len()))
    };
    let about = |id: &str| -> Vec<String> {
        lines_since()
            .into_iter()
            .filter(|l| l.split(' ').any(|word| word == id))
            .collect()
    };
    let paused = Suspended::process(pid)?;
    maximize_by_api(a);
    let a_maximized = wait_until(TIMEOUT, || a.is_maximized());
    // Dialogs' frames: seen after A's enter, M9 leaves them to join A's space as M8 does.
    let b = TestWindow::open_dialog_maximizing_after(
        "e2e B opens maximized while held up",
        OPENS_MAXIMIZED_AFTER,
        MOVES_ON_FOR,
    );
    let b2 = TestWindow::open_dialog_maximizing_after(
        "e2e B2 maximized by hand while held up",
        BY_HAND_AFTER,
        Duration::ZERO,
    );
    let scripted = wait_until(TIMEOUT, || b.awake() && b2.awake());
    // Their maximizes took the foreground: A's maximize must stay a foreground one, to be entered.
    let a_in_front = a.set_foreground() && wait_until(TIMEOUT, || foreground() == a.hwnd());
    let front = foreground_text();
    let paused_ms = paused.resume()?.as_millis();
    let ms =
        |d: Option<Duration>| d.map_or("never".to_owned(), |d| format!("{} ms", d.as_millis()));
    let (b_max, b_until, b2_max) = (b.maximized_after(), b.moved_until(), b2.maximized_after());
    let timing = format!(
        "B maximized itself {} after it began to show and last moved {} after; B2 was maximized {} after it began to show",
        ms(b_max),
        ms(b_until),
        ms(b2_max)
    );
    let early = |d: Option<Duration>| d.is_some_and(|d| d + GRACE_MARGIN < OPEN_GRACE);
    let late = |d: Option<Duration>| d.is_some_and(|d| d >= OPEN_GRACE + GRACE_MARGIN);
    let miss = if !a_maximized {
        Some("A did not maximize".to_owned())
    } else if !scripted {
        Some(format!(
            "B or B2 did not finish its steps in time: {timing}"
        ))
    } else if !(early(b_max) && late(b_until) && late(b2_max)) {
        Some(format!(
            "not clear of wingspan's grace of {} ms by {} ms: {timing}",
            OPEN_GRACE.as_millis(),
            GRACE_MARGIN.as_millis()
        ))
    } else if !a_in_front {
        Some(format!(
            "A did not get the foreground back (foreground: {front}), so its maximize is no foreground one"
        ))
    } else {
        None
    };
    if let Some(why) = miss {
        return Ok(Err(give_up(why, a, [b, b2])?));
    }
    // A's enter animates: its turn lasts till the animation is over, and all that came waits.
    let asked = format!("anim: asked {a_id} ");
    if !wait_until(TIMEOUT, || {
        lines_since().iter().any(|l| l.starts_with(&asked))
    }) {
        let why = format!(
            "A's enter was not animated, so nothing held the turn: {:?}",
            about(&a_id)
        );
        return Ok(Err(give_up(why, a, [b, b2])?));
    }
    full_screen_joined(a).map_err(|e| format!("A: {e}"))?;
    let opened = |id: &str| {
        let prefix = format!("opened maximized {id} ");
        lines_since().into_iter().find(|l| l.starts_with(&prefix))
    };
    let span = |line: &str| {
        line.split(' ')
            .find_map(|word| word.strip_prefix("ms="))
            .and_then(|ms| ms.parse::<u128>().ok())
            .unwrap_or(0)
    };
    let grace = OPEN_GRACE.as_millis();
    // B: shown, maximized within its grace, moved on past it; all in the one held-up turn.
    let b_id = log_id(&b);
    wait_until(OBSERVE, || opened(&b_id).is_some());
    let Some(b_line) = opened(&b_id) else {
        let place = if is_cloaked(b.hwnd()) {
            "hidden"
        } else {
            "shown"
        };
        return Err(format!(
            "{timing}, all while wingspan was paused ({paused_ms} ms); held up by A's enter, wingspan did not judge B as opening (no `opened maximized` line for B within {:?}): it took B's maximize for a later one by hand; B is {} {place}, fill lines {:?}; B's lines: {:?}",
            patient(OBSERVE),
            if b.is_maximized() {
                "maximized"
            } else {
                "not maximized"
            },
            logged("fill", &b_id),
            about(&b_id)
        ));
    };
    if span(&b_line) < grace {
        let why = format!(
            "B's turn spanned less than the grace ({b_line}): its events were not all held up behind A's enter"
        );
        return Ok(Err(give_up(why, a, [b, b2])?));
    }
    // B2: shown, then maximized by hand past its grace; held up too, it is no opening window.
    let b2_id = log_id(&b2);
    let b2_alone = holds(OBSERVE, || left_maximized(&b2));
    if let Some(line) = opened(&b2_id) {
        if span(&line) < grace {
            let why = format!(
                "B2's turn spanned less than the grace ({line}): its events were not all held up behind A's enter"
            );
            return Ok(Err(give_up(why, a, [b, b2])?));
        }
        return Err(format!(
            "{timing}, all while wingspan was paused ({paused_ms} ms); wingspan judged B2 as opening by a move before its maximize ({line}), so it filled a maximize by hand; B2's lines: {:?}",
            about(&b2_id)
        ));
    }
    b2_alone.map_err(|e| {
        format!("B2, maximized by hand {} after it began to show while wingspan was paused, was not left alone: {e}", ms(b2_max))
    })?;
    // Their turns came after A's enter: they joined its shown space (plan rule 4), neither hidden.
    ensure!(
        !is_cloaked(b.hwnd()) && !is_cloaked(b2.hwnd()),
        "after their turns, cloaked: B {}, B2 {}",
        is_cloaked(b.hwnd()),
        is_cloaked(b2.hwnd())
    );
    let story = format!(
        "{timing}; wingspan paused {paused_ms} ms, then held by A's enter; B: {b_line}; B2 left alone"
    );
    Ok(Ok(HeldUp { b, b2, story }))
}

/// Full screen and focused, the windows that joined its space after it shown there (plan rule 4).
fn full_screen_joined(w: &TestWindow) -> Result<(), String> {
    let id = log_id(w);
    let check = || {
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
        entered_space(&id).map(|_| ())
    };
    wait_for(TIMEOUT, check)?;
    holds(FOCUS_HOLD, check).map_err(|e| format!("right after it was full screen: {e}"))
}

/// Maximized and shown, never filled or entered: a background maximize by hand, left alone.
fn left_maximized(w: &TestWindow) -> Result<(), String> {
    let id = log_id(w);
    ensure!(w.is_maximized(), "the window is not maximized");
    ensure!(!is_cloaked(w.hwnd()), "the window is cloaked");
    let fills = logged("fill", &id);
    ensure!(fills.is_empty(), "wingspan filled it: {fills:?}");
    let enters = logged("enter", &id);
    ensure!(enters.is_empty(), "wingspan entered it: {enters:?}");
    Ok(())
}

/// A missed try: its windows closed, A out of maximized or full screen ([`undo`]).
fn give_up(why: String, a: &TestWindow, windows: [TestWindow; 2]) -> Result<String, String> {
    drop(windows);
    undo(a)?;
    Ok(why)
}

/// Paused from before C shows till before C is maximized by hand: that maximize is entered.
fn hand_maximize_after_pause(
    pid: u32,
    a: &TestWindow,
) -> Result<Result<TestWindow, String>, String> {
    // C's maximize takes the foreground only while the driver has it.
    if foreground() != a.hwnd() {
        a.activate();
    }
    let paused = Suspended::process(pid)?;
    let c = TestWindow::open_maximizing_after(
        "e2e C maximized by hand after a pause",
        BY_HAND_AFTER,
        Duration::ZERO,
    );
    thread::sleep(PAUSED_FOR.saturating_sub(c.appeared().elapsed()));
    let paused_ms = paused.resume()?.as_millis();
    let went_on = c.appeared().elapsed();
    let done = wait_until(TIMEOUT, || c.awake());
    let after = c.maximized_after();
    if !done || after.is_none_or(|after| went_on + GRACE_MARGIN > after) {
        drop(c);
        return Ok(Err(format!(
            "wingspan went on {} ms after C showed, not well before C's maximize ({:?} after)",
            went_on.as_millis(),
            after
        )));
    }
    let after = after.unwrap_or_default().as_millis();
    if let Err(e) = full_screen(&c) {
        // Its show handled only after its maximize (a stall past the pause): judged as opening.
        let prefix = format!("opened maximized {} ", log_id(&c));
        if let Some(line) = log_lines().into_iter().find(|l| l.starts_with(&prefix)) {
            drop(c);
            return Ok(Err(format!(
                "wingspan saw C's show only after its maximize at {after} ms ({line}), though it went on {} ms after C showed",
                went_on.as_millis()
            )));
        }
        return Err(format!(
            "C, maximized by hand {after} ms after it began to show, {} ms after wingspan went on (paused {paused_ms} ms): {e}",
            went_on.as_millis()
        ));
    }
    note(format!(
        "C maximized {after} ms after it began to show, wingspan paused {paused_ms} ms till {} ms after: entered",
        went_on.as_millis()
    ));
    Ok(Ok(c))
}

/// wingspan's main thread paused from before a window shows till after its maximize: by hand it is entered, opening it is filled.
pub fn hand_maximize_while_held_up(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let main = app_window().ok_or("wingspan's window is gone")?;
    let a = TestWindow::open("e2e A in front");
    let opened = |title: &str, after: Duration| -> Result<Result<TestWindow, String>, String> {
        // Its maximize takes the foreground only while the driver has it.
        if foreground() != a.hwnd() {
            a.activate();
        }
        let held = HeldThread::hold(main)?;
        let w = TestWindow::open_maximizing_after(title, after, Duration::ZERO);
        let done = wait_until(TIMEOUT, || w.awake());
        // Both are past the grace by the time wingspan goes on.
        thread::sleep(BY_HAND_AFTER.saturating_sub(w.appeared().elapsed()));
        drop(held);
        let took = w.maximized_after();
        // Opening: about when asked. By hand: any time clearly past the grace.
        let in_its_time = |took: Duration| {
            if after < OPEN_GRACE {
                took <= after + GRACE_MARGIN
            } else {
                took >= OPEN_GRACE + GRACE_MARGIN
            }
        };
        if !done || !took.is_some_and(in_its_time) {
            return Ok(Err(format!("{title}: maximized {took:?} after it showed")));
        }
        Ok(Ok(w))
    };
    let by_hand = set_up_tries(&s, || {
        opened("e2e maximized by hand while held up", BY_HAND_AFTER)
    })?;
    full_screen(&by_hand).map_err(|e| format!("maximized by hand: {e}"))?;
    leave_by_api(&by_hand);
    left_full_screen_anywhere(&by_hand).map_err(|e| format!("it left: {e}"))?;
    let opening = set_up_tries(&s, || {
        opened("e2e opened maximized while held up", OPENS_MAXIMIZED_AFTER)
    })?;
    filled(&s, &opening, opening.work_area()).map_err(|e| format!("opened maximized: {e}"))?;
    finish(&s)
}

/// Out of wherever it is: restored if maximized, left if full screen; again if its enter covered it after that.
fn undo(w: &TestWindow) -> Result<(), String> {
    const TRIES: u32 = 3;
    let out = || {
        ensure!(!w.is_maximized(), "the window is still maximized");
        ensure!(
            !covers(w.frame(), w.monitor()),
            "it still covers its screen"
        );
        let listed = journal();
        ensure!(listed.is_empty(), "the journal still lists {listed:?}");
        Ok(())
    };
    let mut last = Ok(());
    for _ in 0..TRIES {
        if w.is_minimized() || w.is_maximized() {
            restore_by_api(w);
        } else if covers(w.frame(), w.monitor()) {
            leave_by_api(w);
        }
        last = wait_for(TIMEOUT, out).and_then(|()| holds(FILL_SETTLE, out));
        if last.is_ok() {
            break;
        }
    }
    last.map_err(|e| format!("undone {TRIES} times: {e}"))
}

pub const SLIDE: &str = "animation = slide\n";

/// The primary screen's backdrop of the wingspan with process id `pid`, if it has one.
fn backdrop_of(pid: u32) -> Option<HWND> {
    let found = windows_named(pid, BACKDROP_CLASS, w!("wingspan backdrop"));
    found.first().copied()
}

fn window_rect(window: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives the call.
    let _ = unsafe { GetWindowRect(window, &mut rect) };
    rect
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// What the overlays and the backdrops did, looked at every millisecond on a thread of its own.
#[derive(Debug, Default, Clone)]
struct SlideSeen {
    /// An overlay's rect each time one was seen up, each rect once.
    overlay_rects: Vec<RECT>,
    backdrop_rects: Vec<RECT>,
    /// How many times it came up, and the longest it stayed up (first to last seen).
    ups: u32,
    longest: Duration,
    /// The backdrop was up while the overlay was.
    backdrop_with_overlay: bool,
    /// Seen over the screen that must stay out of it.
    over_other: Vec<String>,
}

struct SlideWatch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: Option<JoinHandle<SlideSeen>>,
}

impl SlideWatch {
    /// `other`: the rect no window of the slide may touch.
    fn start(pid: u32, other: Option<RECT>) -> SlideWatch {
        use std::sync::atomic::{AtomicBool, Ordering};
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopping = std::sync::Arc::clone(&stop);
        let numbers = |all: Vec<HWND>| all.into_iter().map(|h| h.0 as isize).collect::<Vec<_>>();
        let (overlays, backdrops) = overlays_and_backdrops(pid);
        let (overlays, backdrops) = (numbers(overlays), numbers(backdrops));
        let seen = thread::spawn(move || {
            let started = Instant::now();
            let mut seen = SlideSeen::default();
            let mut since: Option<Duration> = None;
            let keep = |rects: &mut Vec<RECT>, rect: RECT| {
                if !rects.contains(&rect) {
                    rects.push(rect);
                }
            };
            while !stopping.load(Ordering::Relaxed) {
                let at = started.elapsed();
                let up = |all: &[isize]| -> Vec<RECT> {
                    let all = all.iter().map(|&h| HWND(h as *mut _));
                    all.filter(|&h| visible(h)).map(window_rect).collect()
                };
                let (overlay_rects, backdrop_rects) = (up(&overlays), up(&backdrops));
                let overlay_up = !overlay_rects.is_empty();
                if overlay_up {
                    let up_at = *since.get_or_insert_with(|| {
                        seen.ups += 1;
                        at
                    });
                    seen.longest = seen.longest.max(at - up_at);
                    seen.backdrop_with_overlay |= !backdrop_rects.is_empty();
                }
                for (name, rects) in [("overlay", &overlay_rects), ("backdrop", &backdrop_rects)] {
                    for &rect in rects {
                        if other.is_some_and(|other| intersects(rect, other)) {
                            seen.over_other
                                .push(format!("{name} {rect:?} {} ms in", at.as_millis()));
                        }
                    }
                }
                overlay_rects
                    .into_iter()
                    .for_each(|r| keep(&mut seen.overlay_rects, r));
                backdrop_rects
                    .into_iter()
                    .for_each(|r| keep(&mut seen.backdrop_rects, r));
                if !overlay_up {
                    since = None;
                }
                thread::sleep(LOOK_EVERY);
            }
            seen
        });
        SlideWatch {
            stop,
            seen: Some(seen),
        }
    }

    fn stop(mut self) -> SlideSeen {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.seen
            .take()
            .map(|t| t.join().unwrap_or_default())
            .unwrap_or_default()
    }
}

impl Drop for SlideWatch {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.seen.take() {
            let _ = t.join();
        }
    }
}

/// No screen's overlay or backdrop is up (a slide still running ends by itself).
fn slides_over(pid: u32) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let (overlays, backdrops) = overlays_and_backdrops(pid);
        ensure!(!overlays.into_iter().any(visible), "an overlay is still up");
        ensure!(
            !backdrops.into_iter().any(visible),
            "a backdrop is still up"
        );
        Ok(())
    })
}

/// Came up `ups` times or more, only ever on `screen`, each time gone within `curve_ms` and two seconds (one till the switch).
fn slid_on(seen: &SlideSeen, screen: RECT, ups: u32, curve_ms: u32) -> Result<String, String> {
    ensure!(
        seen.ups >= ups,
        "the overlay came up {} times, want {ups} or more: {seen:?}",
        seen.ups
    );
    ensure!(
        seen.overlay_rects.iter().all(|&r| r == screen),
        "the overlay was not exactly on the screen {screen:?}: {:?}",
        seen.overlay_rects
    );
    ensure!(
        seen.backdrop_rects.iter().all(|&r| r == screen),
        "the backdrop was not exactly on the screen {screen:?}: {:?}",
        seen.backdrop_rects
    );
    let most = patient(Duration::from_millis(u64::from(curve_ms)) + 2 * WATCHDOG);
    ensure!(
        seen.longest <= most,
        "the overlay stayed up {} ms, want {} at most",
        seen.longest.as_millis(),
        most.as_millis()
    );
    Ok(format!(
        "overlay up {} times, at most {} ms; backdrop {}",
        seen.ups,
        seen.longest.as_millis(),
        if seen.backdrop_rects.is_empty() {
            "never up"
        } else {
            "up"
        }
    ))
}

/// A slide's last line may round its time down by under a frame.
const RUN_MARGIN_MS: u64 = 17;

/// Each slide in `lines` ran to its end (`anim: slide done`, 2 frames or more over its curve); `want` or more.
fn slides_ran(lines: &[String], want: usize) -> Result<String, String> {
    let ups: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("anim: slide layers="))
        .collect();
    ensure!(
        ups.len() >= want,
        "{} `anim: slide layers=…` lines, want {want} or more: {lines:?}",
        ups.len()
    );
    let mut runs = Vec::new();
    for up in ups {
        let seq = field(up, "seq").unwrap_or("?");
        let length = if field(up, "curve") == Some("in") {
            LEAVE_MS
        } else {
            SLIDE_MS
        };
        let end = lines
            .iter()
            .find(|l| {
                (l.starts_with("anim: slide done ") || l.starts_with("anim: slide cut "))
                    && field(l, "seq") == Some(seq)
            })
            .ok_or_else(|| format!("slide seq={seq} has no last line: {lines:?}"))?;
        ensure!(
            end.starts_with("anim: slide done "),
            "slide seq={seq} did not run to its end: {end}"
        );
        let number = |key| field(end, key).and_then(|v| v.parse::<u64>().ok());
        let (frames, run_ms) = (number("frames").unwrap_or(0), number("run_ms").unwrap_or(0));
        ensure!(
            frames > 1 && run_ms + RUN_MARGIN_MS >= u64::from(length),
            "slide seq={seq} ran {frames} frames over {run_ms} ms, want 2 or more over {length} ms: {end}"
        );
        runs.push(format!("seq={seq} frames={frames} run_ms={run_ms}"));
    }
    Ok(runs.join(", "))
}

/// [`slides_ran`] on the log since line `mark`, once every slide there has its last line.
fn slides_ran_since(mark: usize, want: usize) -> Result<String, String> {
    let lines = wait_for(TIMEOUT, || {
        let lines = log_lines().split_off(mark.min(log_lines().len()));
        let open = lines
            .iter()
            .filter(|l| l.starts_with("anim: slide layers="))
            .filter_map(|l| field(l, "seq"))
            .filter_map(|seq| seq.parse::<u64>().ok())
            .any(|seq| slide_open(&lines, seq));
        ensure!(!open, "a slide has no last line yet");
        Ok(lines)
    })?;
    slides_ran(&lines, want)
}

/// The screen's strip, the foreground's title and which test windows are cloaked.
fn end_state(device: &str, windows: &[&TestWindow]) -> (Option<Strip>, String, Vec<bool>) {
    (
        strip_of(device),
        named(foreground()),
        windows.iter().map(|w| is_cloaked(w.hwnd())).collect(),
    )
}

/// `Win+Ctrl+←` from a full screen: one slide on the primary only, ending as the instant switch does.
pub fn slide_by_keys_ends_on_target(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let primary = primary_screen();
    let h = TestWindow::open("e2e slide keys home");
    let mut a = TestWindow::open("e2e slide keys A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    move_to(centre(primary.rect));
    win_ctrl(VK_LEFT);
    wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("off: Win+Ctrl+Left: {e}"))?;
    let off = end_state(&device, &[&h, &a]);
    win_ctrl(VK_RIGHT);
    wait_for(TIMEOUT, || {
        shows(&device, space_a)?;
        in_front(&a, &[&h])
    })
    .map_err(|e| format!("off: Win+Ctrl+Right: {e}"))?;

    app.write_settings(SLIDE)?;
    overlay(&app)?;
    slides_over(app.pid())?;
    let before = log_lines().len();
    let watch = SlideWatch::start(app.pid(), left_screen().map(|l| l.rect));
    win_ctrl(VK_LEFT);
    let ended = wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    });
    let over = slides_over(app.pid());
    let seen = watch.stop();
    ended.map_err(|e| format!("slide: Win+Ctrl+Left: {e}"))?;
    over.map_err(|e| format!("slide: {e}"))?;
    let story = slid_on(&seen, primary.rect, 1, SLIDE_MS).map_err(|e| format!("slide: {e}"))?;
    let ran = slides_ran_since(before, 1).map_err(|e| format!("slide: {e}"))?;
    let slide = end_state(&device, &[&h, &a]);
    ensure!(
        off == slide,
        "the ends differ: off {off:?}, slide {slide:?}"
    );
    let lines = log_lines().split_off(before.min(log_lines().len()));
    ensure!(
        lines.iter().any(
            |l| l.starts_with(&format!("space shown screen={device} space={home} "))
                && field(l, "how") == Some("slide")
        ),
        "no `space shown screen={device} space={home} … how=slide` line: {lines:?}"
    );
    note(format!("{story}; {ran}"));
    a.close();
    finish(&s)
}

/// A minimized full screen's home, and its own space once it is restored, are shown without a slide: Windows animates the window itself.
pub fn slide_not_for_a_minimized_full_screen(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    overlay(&app)?;
    let h = TestWindow::open("e2e slide minimized home");
    let mut a = TestWindow::open("e2e slide minimized A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    slides_over(app.pid())?;
    let mark = log_lines().len();
    a.minimize();
    wait_for(TIMEOUT, || shows(&device, home)).map_err(|e| format!("minimized: {e}"))?;
    // Past Windows' own animation.
    thread::sleep(Duration::from_millis(600));
    a.restore();
    wait_for(TIMEOUT, || shows(&device, space_a)).map_err(|e| format!("restored: {e}"))?;
    let shown: Vec<String> = log_lines()
        .into_iter()
        .skip(mark)
        .filter(|l| l.starts_with(&format!("space shown screen={device} ")))
        .collect();
    ensure!(
        shown.len() == 2 && shown.iter().all(|l| field(l, "how") == Some("instant")),
        "want home, then the full-screen space, both how=instant: {shown:?}"
    );
    a.close();
    finish(&s)
}

/// A slide on the primary never covers the left screen, nor cloaks its window, for a moment.
pub fn slide_covers_one_screen_only(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    overlay(&app)?;
    let primary = primary_screen();
    let l = TestWindow::open("e2e slide one screen L");
    let left = on_left_screen(&l)?;
    let h = TestWindow::open("e2e slide one screen home");
    let mut a = TestWindow::open("e2e slide one screen A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    slides_over(app.pid())?;
    move_to(centre(primary.rect));
    let cloaks = CloakWatch::start(&[&l]);
    let mark = log_lines().len();
    let watch = SlideWatch::start(app.pid(), Some(left.rect));
    win_ctrl(VK_LEFT);
    let back = wait_for(TIMEOUT, || {
        shows(&device, home)?;
        in_front(&h, &[&a])
    })
    .map_err(|e| format!("Win+Ctrl+Left: {e}"));
    let there = back.and_then(|()| {
        slides_over(app.pid())?;
        win_ctrl(VK_RIGHT);
        wait_for(TIMEOUT, || {
            shows(&device, space_a)?;
            in_front(&a, &[&h])
        })
        .map_err(|e| format!("Win+Ctrl+Right: {e}"))
    });
    let over = slides_over(app.pid());
    let seen = watch.stop();
    let cloaked = cloaks.stop();
    there?;
    over?;
    let story = slid_on(&seen, primary.rect, 2, SLIDE_MS)?;
    let ran = slides_ran_since(mark, 2)?;
    ensure!(
        seen.over_other.is_empty(),
        "a window of the slide covered the left screen {:?}: {:?}",
        left.rect,
        seen.over_other
    );
    ensure!(
        seen.backdrop_with_overlay,
        "the backdrop never showed under the full screen's space: {seen:?}"
    );
    cloaked.map_err(|e| format!("L: {e}"))?;
    ensure!(!is_cloaked(l.hwnd()), "L is cloaked");
    note(format!("{story}; {ran}"));
    a.close();
    finish(&s)
}

/// A slide on the left screen while the primary's runs: both run to their end, neither cuts the other.
pub fn two_screens_slide_at_once(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    overlay(&app)?;
    let primary = primary_screen();
    let lh = TestWindow::open("e2e two slides left home");
    let left = on_left_screen(&lh)?;
    let mut l = TestWindow::open("e2e two slides L");
    on_left_screen(&l)?;
    let h = TestWindow::open("e2e two slides home");
    let mut a = TestWindow::open("e2e two slides A");
    let (device, home, space_a) = home_and_full(&h, &a)?;
    l.activate();
    maximize_by_api(&l);
    let space_l = full_screen_beside(&l, &[&h]).map_err(|e| format!("set-up: L: {e}"))?;
    let left_home = home_of(&left.device)?;
    // Each screen's switch asked for as soon as the other's is taken.
    let both = |key, way: &str| -> Result<Vec<String>, String> {
        slides_over(app.pid())?;
        let mark = log_lines().len();
        for screen in [&primary, &left] {
            let before = keys_lines(&screen.device, way);
            move_to(centre(screen.rect));
            win_ctrl(key);
            ensure!(
                look_until(TIMEOUT, || keys_lines(&screen.device, way) == before + 1),
                "no new `keys: {} {way}` line",
                screen.device
            );
        }
        slides_ran_since(mark, 2)?;
        slides_over(app.pid())?;
        Ok(log_lines().split_off(mark))
    };
    let story = tries_beside(|| {
        let lines = both(VK_LEFT, "left").map_err(|e| format!("Win+Ctrl+Left: {e}"))?;
        wait_for(TIMEOUT, || {
            shows(&device, home)?;
            shows(&left.device, left_home)
        })?;
        both(VK_RIGHT, "right").map_err(|e| format!("Win+Ctrl+Right: {e}"))?;
        wait_for(TIMEOUT, || {
            shows(&device, space_a)?;
            shows(&left.device, space_l)
        })?;
        let ups = |l: &String| l.starts_with("anim: slide layers=");
        let second = lines.iter().rposition(ups);
        let first_end = lines
            .iter()
            .position(|l| l.starts_with("anim: slide done "));
        Ok(if second < first_end {
            Ok(format!("the second came up while the first ran: {lines:?}"))
        } else {
            Err("the first slide was over before the second came up".to_owned())
        })
    })?;
    note(story);
    l.close();
    a.close();
    finish(&s)
}

/// Killed 100 ms into a slide: the slide's windows go with the process, the keeper shows the rest.
pub fn kill_during_slide_leaves_nothing(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start_with(&ctx.app, Some(SLIDE));
    let keeper = keeper_started(None)?;
    let pid = app.pid();
    overlay(&app)?;
    let h = TestWindow::open("e2e slide kill home");
    let a = TestWindow::open("e2e slide kill A");
    let old = a.rect();
    let (_, _, _) = home_and_full(&h, &a)?;
    slides_over(pid)?;
    let overlay = overlay_of(pid).ok_or("set-up: no overlay")?;
    move_to(centre(primary_screen().rect));
    win_ctrl(VK_LEFT);
    ensure!(
        look_until(TIMEOUT, || visible(overlay)),
        "set-up: Win+Ctrl+Left showed no slide: {:?}",
        log_tail(10)
    );
    thread::sleep(Duration::from_millis(100));
    let up = visible(overlay);
    app.terminate();
    let killed = Instant::now();
    wait_for(Duration::from_secs(1), || {
        let left: Vec<String> = windows_of(pid).into_iter().map(describe).collect();
        ensure!(
            left.is_empty(),
            "windows of the killed wingspan are left: {left:?}"
        );
        Ok(())
    })?;
    let gone_ms = killed.elapsed().as_millis();
    let took = keeper_showed(keeper, &[("home", &h)], &a, old)?;
    note(format!(
        "killed 100 ms into the slide (overlay up {up}); its windows gone {gone_ms} ms later; the keeper showed every window {} ms after",
        took.as_millis()
    ));
    finish(&s)
}

/// `animation = slide`: an enter slides the primary only and ends as the instant enter does.
pub fn slide_setting_slides_one_screen(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let primary = primary_screen();
    let device = primary.device.clone();
    let w = TestWindow::open("e2e slide setting");
    let id = log_id(&w);
    let restored = w.frame();
    let off = enter_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    app.write_settings(SLIDE)?;
    overlay(&app)?;
    slides_over(app.pid())?;
    let mark = log_lines().len();
    let watch = SlideWatch::start(app.pid(), left_screen().map(|l| l.rect));
    let slide = enter_round(&w, &s, &id, restored, false).map_err(|e| format!("slide: {e}"));
    // The enter's slide and the leave's.
    let ran = slide
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|_| slides_ran_since(mark, 2));
    let seen = watch.stop();
    let slide = slide?;
    let ran = ran.map_err(|e| format!("slide: {e}"))?;
    let story = slid_on(&seen, primary.rect, 2, SLIDE_MS).map_err(|e| format!("slide: {e}"))?;
    ensure!(
        off.end == slide.end,
        "the ends differ: off {:?}, slide {:?}",
        off.end,
        slide.end
    );
    ensure!(
        slide
            .lines
            .iter()
            .any(|l| l.starts_with(&format!("space shown screen={device} "))
                && field(l, "kind") == Some("full")
                && field(l, "how") == Some("slide")),
        "no `space shown screen={device} … kind=full how=slide` line: {:?}",
        slide.lines
    );
    note(format!("{story}; {ran}"));
    finish(&s)
}

/// `animation = mac`: the grow runs over the home space sliding away over black, then ends as the instant enter.
pub fn mac_enter_slides_home_away(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let primary = primary_screen();
    let _h = TestWindow::open("e2e mac slide home");
    let w = TestWindow::open("e2e mac slide");
    let id = log_id(&w);
    let restored = w.frame();
    let off = enter_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    app.write_settings(MAC)?;
    let overlay = overlay(&app)?;
    let (mac, ran, seen) = set_up_tries(&s, || {
        slides_over(app.pid())?;
        let watch = SlideWatch::start(app.pid(), left_screen().map(|l| l.rect));
        let mac = enter_round(&w, &s, &id, restored, true).map_err(|e| format!("mac: {e}"));
        let seen = watch.stop();
        let mac = mac?;
        let t = mac.only("enter").map_err(|e| format!("mac: {e}"))?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let ran = ran_its_course(t, &mac.lines, "full", &mac.events, overlay, w.hwnd())
            .map_err(|e| format!("mac: {e}"))?;
        let layers = mac
            .lines
            .iter()
            .find(|l| l.starts_with("anim: slide ") && field(l, "seq") == Some(&t.seq.to_string()))
            .ok_or_else(|| {
                format!(
                    "mac: no `anim: slide layers=… seq={}` line: {:?}",
                    t.seq, mac.lines
                )
            })?
            .clone();
        let n: u32 = field(&layers, "layers")
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| format!("mac: no `layers=<n>` in {layers:?}"))?;
        ensure!(
            n >= 2,
            "mac: the overlay held {n} thumbnails, want 2 or more: {layers}"
        );
        // A stalled compositor shows one frame; tried again, but one in every try fails.
        let once = mac.lines.iter().find(|l| {
            l.starts_with("anim: slide done ")
                && field(l, "seq") == Some(&t.seq.to_string())
                && field(l, "frames") == Some("1")
        });
        if let Some(end) = once {
            return Ok(Err(format!("the slide was drawn only once: {end}")));
        }
        let slid = slides_ran(&mac.lines, 1).map_err(|e| format!("mac: {e}"))?;
        Ok(Ok((mac, format!("{ran}; {layers}; {slid}"), seen)))
    })?;
    ensure!(
        off.end == mac.end,
        "the ends differ: off {:?}, mac {:?}",
        off.end,
        mac.end
    );
    // The round's leave slides too (`LEAVE_MS`).
    let story = slid_on(&seen, primary.rect, 1, LEAVE_MS)?;
    ensure!(
        seen.backdrop_with_overlay && !seen.backdrop_rects.is_empty(),
        "no black backdrop on the screen while the overlay ran: {seen:?}"
    );
    note(ran);
    note(story);
    finish(&s)
}

/// The still picture under a leave keeps no GDI object, on either screen (the left one at negative coordinates).
pub fn mac_leaves_keep_no_gdi_objects(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(MAC));
    let s = Start::now();
    overlay(&app)?;
    let w = TestWindow::open("e2e mac leaves");
    let id = log_id(&w);
    let mut counts = vec![gdi_objects(app.pid())?];
    let mut cut = 0;
    for left in [false, true] {
        if left {
            let left = on_left_screen(&w)?;
            w.place(left.rect.left + 200, left.rect.top + 160, 600, 400);
        }
        let restored = w.frame();
        let mut stills = 0;
        while stills < 10 {
            let round = leave_round(&w, &s, &id, restored, true)
                .map_err(|e| format!("left={left} still {stills}: {e}"))?;
            counts.push(gdi_objects(app.pid())?);
            if let Some(still) = round.lines.iter().find_map(|l| field(l, "still_us")) {
                note(format!("left={left} still {stills}: still_us={still}"));
                stills += 1;
                continue;
            }
            // A stalled VM: the watchdog ended the leave before its picture. It must keep nothing either.
            cut += 1;
            ensure!(
                cut <= 10 && round.lines.iter().any(|l| l.contains("watchdog hwnd=")),
                "left={left}: no still picture: {:?}",
                round.lines
            );
        }
    }
    note(format!("cut by the watchdog: {cut}"));
    note(format!("GDI objects: {counts:?}"));
    // The first leave on each screen may make what is kept.
    ensure!(
        counts[counts.len() - 1] <= counts[2] + 2,
        "GDI objects grew over 20 still pictures: {counts:?}"
    );
    finish(&s)
}

fn gdi_objects(pid: u32) -> Result<u32, String> {
    // SAFETY: a query handle of ours, closed here.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION, false, pid)
            .map_err(|e| format!("open wingspan: {e}"))?;
        SetLastError(WIN32_ERROR(0));
        let count = GetGuiResources(process, GR_GDIOBJECTS);
        let error = GetLastError();
        let _ = CloseHandle(process);
        // None before the first picture is a true count.
        ensure!(count > 0 || error.0 == 0, "no GDI count: {error:?}");
        Ok(count)
    }
}

/// `animation = mac`: the leave's freeze-frame hands over to the home space sliding back in, run to its end.
pub fn mac_leave_slides_home_back(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let primary = primary_screen();
    let _h = TestWindow::open("e2e mac leave home");
    let w = TestWindow::open("e2e mac leave");
    let id = log_id(&w);
    let restored = w.frame();
    let off = leave_round(&w, &s, &id, restored, false).map_err(|e| format!("off: {e}"))?;
    app.write_settings(MAC)?;
    let overlay = overlay(&app)?;
    let (mac, ran, seen) = set_up_tries(&s, || {
        slides_over(app.pid())?;
        let watch = SlideWatch::start(app.pid(), left_screen().map(|l| l.rect));
        let mac = leave_round(&w, &s, &id, restored, true).map_err(|e| format!("mac: {e}"));
        let seen = watch.stop();
        let mac = mac?;
        let t = mac.only("leave").map_err(|e| format!("mac: {e}"))?;
        if t.gave_up() {
            return Ok(Err(gave_up_miss(t)));
        }
        let ran = ran_its_course(t, &mac.lines, "normal", &mac.events, overlay, w.hwnd())
            .map_err(|e| format!("mac: {e}"))?;
        let seq = t.seq.to_string();
        let ours: Vec<String> = mac
            .lines
            .iter()
            .filter(|l| l.starts_with("anim: slide ") && field(l, "seq") == Some(seq.as_str()))
            .cloned()
            .collect();
        ensure!(
            ours.iter()
                .any(|l| l.starts_with("anim: slide layers=") && field(l, "curve") == Some("in")),
            "mac: no `anim: slide layers=… seq={seq} … curve=in` line: {:?}",
            mac.lines
        );
        let slid = slides_ran(&ours, 1).map_err(|e| format!("mac: {e}"))?;
        Ok(Ok((mac, format!("{ran}; {slid}"), seen)))
    })?;
    ensure!(
        off.end == mac.end,
        "the ends differ: off {:?}, mac {:?}",
        off.end,
        mac.end
    );
    let story = slid_on(&seen, primary.rect, 1, LEAVE_MS)?;
    ensure!(
        seen.backdrop_with_overlay,
        "no black backdrop under the full screen's space as it went: {seen:?}"
    );
    note(ran);
    note(story);
    finish(&s)
}

/// S13: a press during a slide is taken too, and no wingspan window ever takes the foreground.
pub fn keys_work_during_the_slide(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some(SLIDE));
    let s = Start::now();
    overlay(&app)?;
    let primary = primary_screen();
    let h = TestWindow::open("e2e slide twice home");
    let mut a = TestWindow::open("e2e slide twice A");
    let mut b = TestWindow::open("e2e slide twice B");
    // B's space right of home, then A's between them: home, A, B.
    let (device, home, space_b) = home_and_full(&h, &b)?;
    move_to(centre(primary.rect));
    let back_home = || {
        slides_over(app.pid())?;
        win_ctrl(VK_LEFT);
        wait_for(TIMEOUT, || shows(&device, home))
    };
    back_home().map_err(|e| format!("set-up: from B: {e}"))?;
    a.activate();
    maximize_by_api(&a);
    full_screen(&a).map_err(|e| format!("set-up: A: {e}"))?;
    back_home().map_err(|e| format!("set-up: from A: {e}"))?;
    slides_over(app.pid())?;
    let overlay = overlay_of(app.pid()).ok_or("set-up: no overlay")?;

    let rights = keys_lines(&device, "right");
    let seen = ForegroundLog::start();
    win_ctrl(VK_RIGHT);
    let during = look_until(TIMEOUT, || visible(overlay));
    win_ctrl(VK_RIGHT);
    let done = wait_for(TIMEOUT, || {
        let taken = keys_lines(&device, "right") - rights;
        ensure!(taken == 2, "{taken} `keys: {device} right` lines, want 2");
        shows(&device, space_b)?;
        in_front(&b, &[&h, &a])
    });
    let foregrounds = seen.stop();
    ensure!(
        during,
        "set-up: the first press showed no slide, so the second could not come during it: {:?}",
        log_tail(10)
    );
    done?;
    let ours: Vec<String> = foregrounds
        .iter()
        .filter(|&&f| window_pid(f) == app.pid())
        .map(|&f| describe(f))
        .collect();
    ensure!(
        ours.is_empty(),
        "wingspan's windows took the foreground: {ours:?}"
    );
    b.close();
    a.close();
    finish(&s)
}
