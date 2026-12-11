//! The scenarios for the Mac-style animation (`animation = mac`): the
//! freeze-frame enter and the overlay it shows.

use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, TRUE, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW,
    EVENT_OBJECT_UNCLOAKED, EnumWindows, FindWindowExW, GA_ROOT, GA_ROOTOWNER, GW_OWNER,
    GWL_EXSTYLE, GetAncestor, GetLastActivePopup, GetWindow, GetWindowLongPtrW, IsWindowVisible,
    OBJID_WINDOW, PostThreadMessageW, WINEVENT_OUTOFCONTEXT, WM_QUIT, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WindowFromPoint,
};
use windows::core::PCWSTR;
use wingspan::anim::{OVERLAY_CLASS, WATCHDOG};

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::windows::*;

/// The settings that pick the Mac-style animation.
const MAC: &str = "animation = mac\n";

/// What an `anim: failed` line says when the freeze-frame was not on
/// screen in time (the guest was slow), not that it failed.
const LATE: &str = "not on screen within";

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

/// Waits for the overlay of the wingspan `app`: it makes it when it first
/// reads `animation = mac`.
fn overlay(app: &App) -> Result<HWND, String> {
    wait_for(TIMEOUT, || {
        overlay_of(app.pid()).ok_or_else(|| "wingspan has no overlay window".to_owned())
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

/// How long after a window's death the overlay may still draw anything:
/// the watchdog's bound, which counts from the freeze (asked for before
/// the death, or nothing of the window came up), and a little for its
/// timer, whose `WM_TIMER` comes a tick or so late.
const DRAWS_NOTHING_WITHIN: Duration = WATCHDOG.saturating_add(Duration::from_millis(100));

/// Whether the overlay draws nothing now, taken from what the user sees:
/// it is hidden, or wingspan's watchdog took the thumbnail of the window
/// logged as `id` down (an `anim: watchdog` line naming it, in the log
/// from line `since` on). The overlay has no content of its own: without
/// its thumbnail nothing of it shows.
///
/// `IsWindowVisible` alone is not the check: when the animation thread
/// hangs in a DWM call (seen on a CPU-starved guest), the engine's
/// watchdog unregisters the thumbnail at once, but the hide waits for that
/// thread (only the thread that owns a window can hide it; the release is
/// queued to it), so the overlay reads as visible, drawing nothing, until
/// the thread wakes.
fn draws_nothing(overlay: HWND, id: &str, since: usize) -> bool {
    !visible(overlay)
        || log_lines().get(since..).is_some_and(|new| {
            new.iter()
                .any(|l| l.starts_with("anim: watchdog") && l.split(' ').any(|word| word == id))
        })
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

// --------------------------------------------------------------- scenarios

/// With `animation = mac`, an enter is a freeze-frame over the instant
/// path, and ends exactly as the instant path does. The same window is
/// maximized and restored with `animation = off`, then with `mac` (a
/// settings reload): both times it gets its own desktop right of home, on
/// screen, maximized to the same frame and focused, with the same enter
/// line (its own desktop aside), and restored it is back home at its old
/// place, focused. With `off` wingspan has no overlay and logs no `anim:`
/// line. With `mac`:
///
/// - What Windows reported, in order: the overlay shown, then the window
///   cloaked (moved to its own desktop), then uncloaked (the switch), then
///   the overlay hidden; once each.
/// - The log: one `anim: shown` line before the switch line, one
///   `anim: hidden` line after it.
///
/// A freeze-frame the guest's compositor is too slow for is given up (the
/// enter goes the instant way): that round is tried again, at most
/// [`SET_UP_TRIES`] times in all.
pub fn freeze_frame_enter_matches_instant(ctx: &Ctx) -> Result<(), String> {
    let app = App::start_with(&ctx.app, Some("animation = off\n"));
    let s = Start::now();
    let w = TestWindow::open("e2e freeze-frame");
    let id = log_id(&w);
    let restored = w.rect();
    let mut ends = Vec::new();
    let mut notes = Vec::new();
    for mac in [false, true] {
        let what = if mac { "mac" } else { "off" };
        let overlay = if mac {
            app.write_settings(MAC)?;
            Some(overlay(&app)?)
        } else {
            ensure!(
                overlay_of(app.pid()).is_none(),
                "off: wingspan has an overlay window"
            );
            None
        };
        let mut tries = 0;
        let (own, maximized, events, lines) = loop {
            tries += 1;
            if foreground() != w.hwnd() {
                w.activate();
            }
            let before = log_lines().len();
            let events = WindowEvents::start();
            maximize_by_api(&w);
            let own = entered(&w, s.home, &s.desktops).map_err(|e| format!("{what}: {e}"))?;
            let maximized = w.rect();
            restore_by_api(&w);
            back_home(&w, s.home, &s.desktops, Some(restored))
                .map_err(|e| format!("{what}, after the restore: {e}"))?;
            let events = events.stop();
            let lines = log_lines().split_off(before);
            // A freeze-frame given up as late went the instant way: the
            // guest's compositor was slow, which says nothing here.
            let late = lines
                .iter()
                .any(|l| l.starts_with(&format!("anim: failed {id} ")) && l.contains(LATE));
            if late && tries < SET_UP_TRIES {
                note(format!(
                    "{what}: try {tries}: the freeze-frame was late; trying again"
                ));
                continue;
            }
            break (own, maximized, events, lines);
        };

        let enter = lines
            .iter()
            .find(|l| l.starts_with(&format!("enter {id} ")))
            .ok_or_else(|| format!("{what}: no enter line: {lines:?}"))?;
        // The enter line without its own desktop and the focus note (which
        // says how the focus came, not where it ended).
        let shape = enter
            .replace(&format!("{own:?}"), "<own>")
            .split(" focus=")
            .next()
            .unwrap_or_default()
            .to_owned();
        ends.push((shape, maximized));

        let Some(overlay) = overlay else {
            let anim: Vec<&String> = lines.iter().filter(|l| l.starts_with("anim:")).collect();
            ensure!(anim.is_empty(), "off: `anim:` lines {anim:?}");
            continue;
        };
        let anim: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with("anim:") && l.split(' ').any(|word| word == id))
            .collect();
        let at = |start: String| lines.iter().position(|l| l.starts_with(&start));
        let (shown, switch, hidden) = (
            at(format!("anim: shown {id} ")),
            at(format!("switch to={own:?} ")),
            at(format!("anim: hidden {id} ")),
        );
        ensure!(
            anim.len() == 2 && shown.is_some() && hidden.is_some(),
            "mac: want one `anim: shown` and one `anim: hidden` line: {anim:?}"
        );
        ensure!(
            switch.is_some() && shown < switch && switch < hidden,
            "mac: want `anim: shown`, the switch, `anim: hidden` in that order: {lines:?}"
        );
        let ours: Vec<(u32, isize)> = events
            .into_iter()
            .filter(|&(_, window)| window == overlay.0 as isize || window == w.hwnd().0 as isize)
            .collect();
        let story = describe_events(&ours, overlay, w.hwnd());
        let first = |event: u32, window: HWND| {
            ours.iter()
                .position(|&(e, h)| e == event && h == window.0 as isize)
        };
        let up = first(EVENT_OBJECT_SHOW, overlay);
        let cloaked = first(EVENT_OBJECT_CLOAKED, w.hwnd());
        let uncloaked = first(EVENT_OBJECT_UNCLOAKED, w.hwnd());
        let down = first(EVENT_OBJECT_HIDE, overlay);
        ensure!(
            up.is_some() && up < cloaked && cloaked < uncloaked && uncloaked < down,
            "mac: want the overlay shown, the window cloaked and uncloaked, the overlay hidden, in that order: {story}"
        );
        let overlay_events = ours
            .iter()
            .filter(|&&(_, h)| h == overlay.0 as isize)
            .count();
        ensure!(
            overlay_events == 2,
            "mac: want the overlay shown and hidden once: {story}"
        );
        notes.push(format!(
            "{}; {story}",
            anim.iter()
                .map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    ensure!(
        ends[0] == ends[1],
        "the ends differ: off {:?}, mac {:?}",
        ends[0],
        ends[1]
    );
    for line in notes {
        note(line);
    }
    finish(&s)
}

/// The overlay, while it shows a freeze-frame, is click-through and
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

/// wingspan is killed while a freeze-frame is on screen (the real enter,
/// killed the moment the log says `anim: shown`, while the overlay is
/// seen up; tried again until a kill lands so, at most ten times): no
/// window of the dead process is left, the overlay with them. The next
/// start removes what the enter left (rule 7): the window is back home,
/// maximized, and nothing is left over.
pub fn overlay_gone_after_kill(ctx: &Ctx) -> Result<(), String> {
    const TRIES: u32 = 10;
    let s = Start::now();
    let w = TestWindow::open("e2e kill during freeze-frame");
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
                "round {round}: killed with the freeze-frame up (last `anim:` line {:?}); the killed wingspan's windows gone {gone_ms} ms later (missed in rounds {missed:?})",
                last.unwrap_or_default()
            ));
            return finish(&s);
        }
        missed.push(round);
    }
    Err(format!(
        "no kill landed while the freeze-frame was up in {TRIES} tries"
    ))
}

/// The window an enter is about to freeze dies around it, at moments from
/// just after its maximize to half a second later: M1's
/// `close_during_enter_leaves_nothing` (the driver closes it some ms after
/// maximizing it) with `animation = mac`, and before that windows that
/// destroy themselves on their own thread µs after their maximize, the
/// nearest the driver gets to the thumbnail's registration. After each:
/// the overlay draws nothing within [`DRAWS_NOTHING_WITHIN`] of the
/// window's end (hidden, or its thumbnail taken down by the watchdog: see
/// [`draws_nothing`] for why visibility alone is not the check), the
/// desktops are as at the start, at most one `anim: failed` line names the
/// window, never together with `anim: shown` unless it says the freeze was
/// late, and an enter that went through is followed by its leave. At least
/// one freeze must have been under way.
///
/// Despite its name, no registration fails here: a failed registration
/// could not be provoked from outside wingspan. The window would have to
/// die between wingspan's look at it and the registration, about a
/// millisecond apart, and the guest's timing wanders more than that (48
/// tries of a search for that moment in the VM: none landed). Where one
/// lands, the checks above cover it (one `anim: failed` line, instant).
/// The transition itself (registration `Err` → overlay hidden → one
/// `anim: failed` line → the instant enter) has no pure part in Task 1; it
/// is left to the unit tests of Task 2's animation state machine (`step`).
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
    let mut freezes = 0;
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
        ensure!(
            wait_until(DRAWS_NOTHING_WITHIN, || draws_nothing(overlay, &id, since)),
            "{what}: the overlay still draws {DRAWS_NOTHING_WITHIN:?} after the window died"
        );
        let down_ms = died.elapsed().as_millis();
        let down = if visible(overlay) {
            "drawing nothing (watchdog)"
        } else {
            "overlay down"
        };
        wait_for(TIMEOUT, || at_start(&s)).map_err(|e| format!("{what}: {e}"))?;
        let about = anim_about(&id);
        let failed: Vec<&String> = about
            .iter()
            .filter(|l| l.starts_with("anim: failed"))
            .collect();
        let shown = about.iter().any(|l| l.starts_with("anim: shown"));
        let late = failed.iter().any(|l| l.contains(LATE));
        ensure!(
            failed.len() <= 1,
            "{what}: more than one `anim: failed` line: {about:?}"
        );
        ensure!(
            !(shown && !failed.is_empty() && !late),
            "{what}: a failure line and a shown line: {about:?}"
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
        if shown || !failed.is_empty() {
            freezes += 1;
        }
        let outcome = match (failed.first(), shown) {
            (Some(_), _) if late => "late",
            (Some(line), _) => line.as_str(),
            (None, true) => "shown",
            (None, false) => "not entered",
        };
        outcomes.push(format!("{what}: {outcome} ({down} {down_ms} ms)"));
    }
    note(outcomes.join("; "));
    ensure!(
        freezes > 0,
        "no freeze-frame was ever under way: {:?}",
        log_lines()
    );
    finish(&s)
}
