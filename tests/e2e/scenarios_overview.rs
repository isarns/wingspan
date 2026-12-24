//! Mission Control (M10): wingspan takes Win+Tab and Win+Ctrl+Up/Down, replaces Task View, its overview opens and closes, and its bar and cards act.

use std::panic::{self, AssertUnwindSafe};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DWM_CLOAKED_SHELL;
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F4, VK_F24, VK_LEFT, VK_LWIN,
    VK_MENU, VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_SHOW, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND, GA_ROOT,
    GW_OWNER, GWL_EXSTYLE, GetAncestor, GetLayeredWindowAttributes, GetWindow, GetWindowLongW,
    GetWindowRect, IsWindowVisible, OBJID_WINDOW, PBT_APMRESUMEAUTOMATIC, PostMessageW,
    PostThreadMessageW, SetWindowLongW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
    WM_CLOSE, WM_POWERBROADCAST, WM_QUIT, WM_WTSSESSION_CHANGE, WS_EX_APPWINDOW,
    WTS_SESSION_UNLOCK, WindowFromPoint,
};
use windows::core::w;
use wingspan::anim::WATCHDOG;
use wingspan::arrange;
use wingspan::chrome::{CLOSE_DISC, PILL_ALPHA, RING_DIP, RING_GAP_DIP};
use wingspan::expose;
use wingspan::look;
use wingspan::motion::{Rect, monotonic};
use wingspan::overview::{BACKDROP_CLASS, CARDS_CLASS, CHROME_CLASS};
use wingspan::settings::{Animation, Settings};
use wingspan::taskview::{self, Facts};
use wingspan::touchpad::{WM_SWIPE, Way};
use wingspan::triggers;

use crate::checks::*;
use crate::driver::*;
use crate::frames::Frames;
use crate::input::*;
use crate::scenarios_anim::HeldThread;
use crate::scenarios_apps::open_notepad;
use crate::scenarios_core::open_on_left_screen;
use crate::scenarios_gates::wait_for_button;
use crate::scenarios_life::{ELEVATED_TITLE, run_elevated, show_all_line};
use crate::scenarios_spaces::{self, home_and_full};
use crate::scenarios_tray::{command, windows_light};
use crate::windows::*;

/// What `overview::toggle` logs first for a chord the keyboard hook took.
fn asked(word: &str) -> String {
    format!("overview: asked chord={word} by=keys")
}

fn asked_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("overview: asked"))
        .collect()
}

/// `press` gives exactly the `asked` lines for `words`, and nothing else: no Task View, no Start.
fn taken(press: impl FnOnce(), words: &[&str]) -> Result<(), String> {
    let want: Vec<String> = words.iter().map(|w| asked(w)).collect();
    let seen = ForegroundLog::start();
    press();
    let outcome = wait_for(TIMEOUT, || {
        let lines = asked_lines();
        ensure!(lines == want, "asked lines {lines:?}, want {want:?}");
        Ok(())
    })
    .and_then(|()| {
        holds(OBSERVE, || {
            ensure!(!task_view_open(), "Task View opened");
            ensure!(!start_menu_open(), "the Start menu opened");
            let lines = asked_lines();
            ensure!(lines == want, "asked lines {lines:?}, want {want:?}");
            Ok(())
        })
    });
    let foregrounds = seen.stop();
    let stock = close_stock();
    outcome?;
    let shown: Vec<String> = foregrounds
        .iter()
        .filter(|&&h| is_start_menu(h) || is_task_view(h))
        .map(|&h| describe(h))
        .collect();
    ensure!(shown.is_empty(), "stock Windows answered: {shown:?}");
    stock?;
    nothing_held()
}

/// Closes Task View or the Start menu, if open; an error says which was.
fn close_stock() -> Result<(), String> {
    let open = if task_view_open() {
        "Task View"
    } else if start_menu_open() {
        "the Start menu"
    } else {
        return Ok(());
    };
    chord(&[VK_ESCAPE]);
    wait_until(TIMEOUT, || !task_view_open() && !start_menu_open());
    Err(format!("{open} was open"))
}

fn nothing_held() -> Result<(), String> {
    let held = release_held_input();
    ensure!(held.is_empty(), "left held down: {}", held.join(", "));
    Ok(())
}

/// Win+Tab opens stock Task View, and Esc closes it.
fn stock_task_view() -> Result<(), String> {
    chord(&[VK_LWIN, VK_TAB]);
    let opened = wait_until(TIMEOUT, task_view_open);
    let was = foreground_text();
    if !opened {
        let _ = close_stock();
    }
    ensure!(opened, "Win+Tab did not open Task View (foreground: {was})");
    note(format!("Task View: {was}"));
    chord(&[VK_ESCAPE]);
    ensure!(
        wait_until(TIMEOUT, || !task_view_open()),
        "Esc did not close Task View"
    );
    nothing_held()
}

pub fn win_tab_is_taken(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab");
    taken(|| chord(&[VK_LWIN, VK_TAB]), &["mission"])?;
    finish(&s)
}

pub fn win_ctrl_up_down_are_taken(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e win ctrl up down");
    taken(
        || {
            chord(&[VK_LWIN, VK_CONTROL, VK_UP]);
            chord(&[VK_LWIN, VK_CONTROL, VK_DOWN]);
        },
        &["mission", "app-windows"],
    )?;
    ensure!(
        !w.is_maximized() && !w.is_minimized(),
        "the keys reached the window"
    );
    // Win+Ctrl+Down switched the open overview to App windows: Esc closes it.
    close_with_esc()?;
    finish(&s)
}

/// Auto-repeat: three Tab presses with no Tab up between, Win held throughout.
pub fn win_tab_repeat_toggles_once(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab repeat");
    taken(
        || {
            send(
                &[
                    key(VK_LWIN, false),
                    key(VK_TAB, false),
                    key(VK_TAB, false),
                    key(VK_TAB, false),
                    key(VK_TAB, true),
                    key(VK_LWIN, true),
                ],
                "keys",
            );
        },
        &["mission"],
    )?;
    finish(&s)
}

pub fn win_tab_paused_is_stock(ctx: &Ctx) -> Result<(), String> {
    let paused = wingspan::settings::render(&Settings {
        enabled: false,
        ..defaults()
    });
    let _app = App::start_with(&ctx.app, Some(&paused));
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab paused");
    stock_task_view()?;
    let lines = asked_lines();
    ensure!(lines.is_empty(), "wingspan took it: {lines:?}");
    finish(&s)
}

pub fn alt_tab_untouched(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e alt tab a");
    let b = TestWindow::open("e2e alt tab b");
    b.activate();
    ensure!(
        wait_until(TIMEOUT, || foreground() == b.hwnd()),
        "set-up: B is not in front (foreground: {})",
        foreground_text()
    );
    chord(&[VK_MENU, VK_TAB]);
    ensure!(
        wait_until(TIMEOUT, || foreground() == a.hwnd()),
        "Alt+Tab did not bring A to the front (foreground: {})",
        foreground_text()
    );
    let lines = asked_lines();
    ensure!(lines.is_empty(), "wingspan took it: {lines:?}");
    nothing_held()?;
    finish(&s)
}

/// Without its keyboard hook wingspan takes no chord: Win+Tab is Task View, which wingspan replaces.
pub fn keys_hook_failure_falls_back(ctx: &Ctx) -> Result<(), String> {
    set_no_keys_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e no keys hook");
    let ours = replaces(|| {
        chord(&[VK_LWIN, VK_TAB]);
        Ok(())
    })?;
    ensure!(ours, "{NO_FOREGROUND}");
    let lines = log_lines();
    ensure!(
        lines
            .iter()
            .any(|l| l.starts_with("keys: hook unavailable")),
        "no `keys: hook unavailable` line: {lines:?}"
    );
    let by_keys: Vec<String> = asked_lines()
        .into_iter()
        .filter(|l| l.ends_with(" by=keys"))
        .collect();
    ensure!(by_keys.is_empty(), "the keyboard hook took it: {by_keys:?}");
    close_with_esc()?;
    nothing_held()?;
    finish(&s)
}

/// How long wingspan's keys thread may take to see a lost hook (it checks every 3 s).
const HOOK_CHECK: Duration = Duration::from_secs(10);

/// Windows can remove the hook without a word: raw input unseen by it sets it again; so do unlock and resume.
pub fn keys_hook_lost_is_set_again(ctx: &Ctx) -> Result<(), String> {
    set_keys_hook_lost(true);
    // Unlock and resume, posted to wingspan's window, reach the keyboard hook with no Fill hook.
    set_no_fill_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e keys hook lost");
    let said = |line: &str| log_lines().iter().any(|l| l == line);
    ensure!(
        wait_until(HOOK_CHECK, || {
            // F24: a key no app answers.
            chord(&[VK_F24]);
            thread::sleep(Duration::from_millis(100));
            said("keys: hook lost; set again")
        }),
        "no `keys: hook lost; set again` line while keys were typed: {:?}",
        log_lines()
    );
    taken(|| chord(&[VK_LWIN, VK_TAB]), &["mission"])
        .map_err(|e| format!("after the hook was set again: {e}"))?;
    let window = app_window().ok_or("wingspan's window is gone")?;
    for (message, wparam, line) in [
        (
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK,
            "keys: hook set again after unlock",
        ),
        (
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC,
            "keys: hook set again after resume",
        ),
    ] {
        // SAFETY: posting to wingspan's window; no pointers.
        unsafe { PostMessageW(window, message, WPARAM(wparam as usize), LPARAM(0)) }
            .map_err(|e| format!("post to wingspan: {e}"))?;
        ensure!(
            wait_until(TIMEOUT, || said(line)),
            "no {line:?} line: {:?}",
            log_lines()
        );
    }
    finish(&s)
}

/// Windows has the key down: the hook let its press through, not its up.
fn windows_has(vk: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query; the high bit means "down now".
    (unsafe { GetAsyncKeyState(i32::from(vk.0)) }) < 0
}

/// F24, a key no app answers, goes down or up; Windows must have it down (`want`) then, or not.
fn f24(up: bool, want: bool, when: &str) -> Result<(), String> {
    send(&[key(VK_F24, up)], "F24");
    let way = if up { "up" } else { "down" };
    let right = wait_until(TIMEOUT, || windows_has(VK_F24) == want)
        && holds(Duration::from_millis(200), || {
            ensure!(windows_has(VK_F24) == want, "changed");
            Ok(())
        })
        .is_ok();
    ensure!(
        right,
        "{when}: after F24 {way}, Windows has it down: {}",
        !want
    );
    Ok(())
}

/// wingspan's main thread hangs: for a moment its keys wait for it; past two seconds new presses are Windows' till it answers, each key's up goes where its press went, and a chord that waited that long does nothing.
pub fn keys_given_back_while_wingspan_hangs(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e keys given back");
    let window = app_window().ok_or("wingspan's window is gone")?;
    let said = |line: &str| log_lines().iter().filter(|l| l.starts_with(line)).count();
    let (back, again) = ("keys: given back", "keys: taken again");
    let hang = || {
        set_up_tries(&s, || {
            let before = said(back);
            let held = HeldThread::hold(window)?;
            if wait_until(HOOK_CHECK, || said(back) > before) {
                return Ok(Ok(held));
            }
            // Paused with a lock (the heap's, say), it stops the keys thread at its next line too: that line comes now.
            drop(held);
            thread::sleep(triggers::SILENT_AFTER);
            wait_until(HOOK_CHECK, || said(back) == said(again));
            Ok(Err(format!(
                "no new `{back}` line while it hung: {:?}",
                log_lines()
            )))
        })
    };
    let answer = |held: HeldThread| {
        let before = said(again);
        drop(held);
        ensure!(
            wait_until(HOOK_CHECK, || said(again) > before),
            "no new `{again}` line: {:?}",
            log_lines()
        );
        Ok::<(), String>(())
    };

    // Busy for a moment: the chord waits for it.
    let held = HeldThread::hold(window)?;
    chord(&[VK_LWIN, VK_TAB]);
    thread::sleep(Duration::from_millis(700));
    let pressed_within = held.since.elapsed();
    ensure!(
        pressed_within < triggers::SILENT_AFTER,
        "set-up: held for {pressed_within:?}, no moment"
    );
    taken(|| drop(held), &["mission"]).map_err(|e| format!("busy for a moment: {e}"))?;
    ensure!(
        !said_keys_by_focus(),
        "set-up: the hook does not route the overview's keys"
    );

    // With Mission Control open the hook takes every key, a press from before the hang up to its up.
    f24(false, false, "Mission Control open")?;
    let held = hang()?;
    f24(true, false, "pressed before the hang")?;
    f24(false, true, "pressed in the hang")?;
    answer(held)?;
    f24(true, false, "let go after the hang")?;
    f24(false, false, "Mission Control open again")?;
    f24(true, false, "Mission Control open again")?;
    close_with_esc()?;

    // A chord in the hang is Windows' own.
    let held = hang()?;
    let keys = [VK_LWIN, VK_CONTROL, VK_UP];
    send(&keys.map(|k| key(k, false)), "Win+Ctrl+Up down");
    let got = wait_until(TIMEOUT, || windows_has(VK_UP));
    send(
        &[VK_UP, VK_CONTROL, VK_LWIN].map(|k| key(k, true)),
        "Win+Ctrl+Up up",
    );
    ensure!(got, "Win+Ctrl+Up in the hang did not reach Windows");
    ensure!(
        wait_until(TIMEOUT, || !windows_has(VK_UP)),
        "Up stays down after the hang's chord"
    );
    answer(held)?;
    taken(|| chord(&[VK_LWIN, VK_TAB]), &["mission", "mission"])
        .map_err(|e| format!("once it answers again: {e}"))?;
    close_with_esc()?;

    // A chord taken early in the hang does nothing once wingspan is back.
    let asked = asked_lines();
    let held = HeldThread::hold(window)?;
    chord(&[VK_LWIN, VK_TAB]);
    let pressed_within = held.since.elapsed();
    ensure!(
        pressed_within < triggers::SILENT_AFTER,
        "set-up: Win+Tab came {pressed_within:?} into the hang, not early"
    );
    thread::sleep(triggers::SILENT_AFTER + Duration::from_millis(500));
    drop(held);
    ensure!(
        wait_until(TIMEOUT, || said("keys: mission dropped") > 0),
        "no `keys: mission dropped` line: {:?}",
        log_lines()
    );
    holds(OBSERVE, || {
        let lines = asked_lines();
        ensure!(lines == asked, "the late chord acted: {lines:?}");
        ensure!(!task_view_open(), "Task View opened");
        ensure!(!start_menu_open(), "the Start menu opened");
        Ok(())
    })?;
    nothing_held()?;
    finish(&s)
}

/// Each screen's device name, `rcMonitor` and `rcWork`, left to right ([`crate::windows::screens`]).
fn screens() -> Vec<(String, RECT, RECT)> {
    let mut all: Vec<(String, RECT, RECT)> = crate::windows::screens()
        .into_iter()
        .map(|s| (s.device, s.rect, s.work))
        .collect();
    all.sort_by_key(|s| (s.1.left, s.1.top));
    all
}

/// A screen's device name and work area.
type Screen = (String, RECT);

/// The primary screen (at 0,0) and the one left of it.
fn two_screens() -> Result<(Screen, Screen), String> {
    let all = screens();
    let primary = all.iter().find(|s| s.1.left == 0 && s.1.top == 0);
    let left = all.iter().find(|s| s.1.right <= 0);
    match (primary, left) {
        (Some(p), Some(l)) => Ok(((p.0.clone(), p.2), (l.0.clone(), l.2))),
        _ => Err(format!(
            "set-up: want a screen at 0,0 and one left of it: {all:?}"
        )),
    }
}

fn hex(hwnd: HWND) -> String {
    format!("{:#x}", hwnd.0 as usize)
}

pub fn close_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("overview: close by="))
        .collect()
}

fn open_count() -> usize {
    let lines = log_lines();
    lines
        .iter()
        .filter(|l| l.starts_with("overview: open "))
        .count()
}

/// Whether wingspan said `overview: no foreground` since its last `open` line.
fn said_no_foreground() -> bool {
    let lines = log_lines();
    let from = lines.iter().rposition(|l| l.starts_with("overview: open "));
    let since = from.map_or(&lines[..0], |i| &lines[i..]);
    since.iter().any(|l| l == "overview: no foreground")
}

/// Whether wingspan said `overview: keys by focus:` since its last `asked` line (it comes before the `open` line): its own window reads the keys, not the hook.
fn said_keys_by_focus() -> bool {
    let lines = log_lines();
    let from = lines
        .iter()
        .rposition(|l| l.starts_with("overview: asked "))
        .map_or(lines.len(), |i| i + 1);
    lines[from..]
        .iter()
        .any(|l| l.starts_with("overview: keys by focus: "))
}

/// Win+Tab, then settled (see [`overview_opened`]).
pub(crate) fn open_overview() -> Result<bool, String> {
    overview_opened(
        || {
            chord(&[VK_LWIN, VK_TAB]);
            Ok(())
        },
        true,
    )
}

/// `open`, then settled: a new `open` line, a shown cards window over each work area, the keyboard decided (true: the keys reach the overview). Routed by the hook, no cards window takes the foreground, and with `stays` the window in front at open keeps it; by focus, a cards window has it or wingspan said it got none.
fn overview_opened(open: impl FnOnce() -> Result<(), String>, stays: bool) -> Result<bool, String> {
    let opens = open_count();
    let before = foreground();
    open()?;
    wait_for(TIMEOUT, || {
        ensure!(
            open_count() > opens,
            "no new `overview: open` line; log tail: {:?}",
            log_tail(8)
        );
        let windows = overview_windows(CARDS_CLASS);
        let all = screens();
        ensure!(
            windows.len() == all.len(),
            "{} cards windows {windows:?} for {} screens",
            windows.len(),
            all.len()
        );
        // The whole screen on a full-screen space (see `overview_covers_a_full_screen_space`).
        for (device, monitor, work) in all {
            ensure!(
                windows.iter().any(|w| w.1 == work || w.1 == monitor),
                "no cards window over {device}'s work area {work:?} or the whole of it: {windows:?}"
            );
        }
        for &(hwnd, _) in &windows {
            // SAFETY: plain query.
            let shown = unsafe { IsWindowVisible(hwnd) }.as_bool();
            ensure!(shown, "the cards window {} is not shown yet", hex(hwnd));
        }
        let front = foreground();
        let ours = windows.iter().any(|w| w.0 == front);
        if !said_keys_by_focus() {
            ensure!(
                !ours,
                "a cards window took the foreground ({}), though the hook routes the keys",
                foreground_text()
            );
            ensure!(
                !stays || front == before,
                "the window in front changed at open: {} has it, not {}",
                foreground_text(),
                hex(before)
            );
            return Ok(true);
        }
        ensure!(
            ours || said_no_foreground(),
            "the foreground has not settled: {} has it, and no `overview: no foreground` line",
            foreground_text()
        );
        Ok(ours)
    })
    .and_then(|ours| wait_for(TIMEOUT, open_landed).map(|()| ours))
    .and_then(|ours| held().map(|()| ours))
}

/// The open's animation is over, so a probe right after it sees what stays: each backdrop up, and the frames line logged if there are cards.
fn open_landed() -> Result<(), String> {
    for (hwnd, _) in overview_windows(BACKDROP_CLASS) {
        let mut alpha = 0u8;
        // SAFETY: plain query into a byte that outlives it; a refusal cannot tell, so it holds nothing up.
        if unsafe { GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), None) }.is_ok() {
            ensure!(
                alpha == 255,
                "the backdrop {} is at alpha {alpha}",
                hex(hwnd)
            );
        }
    }
    let cards = !since_open("overview: card screen=").is_empty();
    let landed = !since_open("overview: frames ").is_empty();
    ensure!(
        !cards || landed,
        "the open's cards have not landed: no frames line yet"
    );
    Ok(())
}

/// Closed `by` within the watchdog: one new close line, none of the overview's windows left, and the foreground given back to `spaces`.
pub fn closed(by: &str, closes_before: usize) -> Result<(), String> {
    let want = vec![format!("overview: close by={by}")];
    wait_for(WATCHDOG, || {
        let lines = close_lines();
        let new = lines.get(closes_before..).unwrap_or_default();
        ensure!(
            new == want.as_slice(),
            "new close lines {new:?}, want {want:?}"
        );
        no_overview_windows()?;
        released()
    })
}

/// The last `focus:` line of `spaces`' hold.
fn last_hold() -> Option<String> {
    let lines = log_lines();
    lines.into_iter().rfind(|l| l.starts_with("focus: "))
}

/// `spaces` holds the foreground still while the overview is open: its last `focus:` line says `held`.
fn held() -> Result<(), String> {
    let last = last_hold();
    ensure!(
        last.as_deref() == Some("focus: held"),
        "the overview is open, but the last hold line is {last:?}, not `focus: held`"
    );
    Ok(())
}

/// `focus: released` came after the last close line: `spaces` moves the foreground again.
fn released() -> Result<(), String> {
    let lines = log_lines();
    let close = lines
        .iter()
        .rposition(|l| l.starts_with("overview: close by="));
    let after = close.map_or(&lines[..0], |i| &lines[i + 1..]);
    ensure!(
        after.iter().any(|l| l == "focus: released"),
        "no `focus: released` line after the close; last hold line {:?}",
        last_hold()
    );
    Ok(())
}

fn no_overview_windows() -> Result<(), String> {
    let classes = [CARDS_CLASS, BACKDROP_CLASS, CHROME_CLASS];
    let left: Vec<String> = classes
        .into_iter()
        .flat_map(overview_windows)
        .map(|(hwnd, rect)| leftover_text(hwnd, rect))
        .collect();
    ensure!(
        left.is_empty(),
        "overview windows left: {}",
        left.join("; ")
    );
    Ok(())
}

/// A window an overview left: whose, where, shown or not, its extended style and owner.
fn leftover_text(hwnd: HWND, rect: RECT) -> String {
    // SAFETY: plain queries; a stale handle answers zero.
    let (shown, ex, owner) = unsafe {
        (
            IsWindowVisible(hwnd).as_bool(),
            GetWindowLongW(hwnd, GWL_EXSTYLE) as u32,
            GetWindow(hwnd, GW_OWNER).unwrap_or_default(),
        )
    };
    format!(
        "{} pid={} at={},{},{},{} shown={shown} ex={ex:#x} owner={}",
        describe(hwnd),
        window_pid(hwnd),
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        hex(owner)
    )
}

fn rects(windows: &[&TestWindow]) -> Vec<(HWND, RECT)> {
    windows.iter().map(|w| (w.hwnd(), w.rect())).collect()
}

/// Every window visible, where it was: the overview moved, hid and minimized nothing.
fn unchanged(windows: &[&TestWindow], before: &[(HWND, RECT)]) -> Result<(), String> {
    for (w, &(hwnd, was)) in windows.iter().zip(before) {
        ensure!(w.is_visible(), "{} is hidden", hex(hwnd));
        ensure!(!w.is_minimized(), "{} is minimized", hex(hwnd));
        let now = w.rect();
        ensure!(now == was, "{} moved to {now:?} from {was:?}", hex(hwnd));
    }
    Ok(())
}

/// Each channel within a few levels: a thumbnail's filtering may round.
fn near(a: u32, b: u32) -> bool {
    (0..3).all(|i| {
        let (x, y) = ((a >> (8 * i)) & 0xFF, (b >> (8 * i)) & 0xFF);
        x.abs_diff(y) <= 8
    })
}

fn centre(r: RECT) -> POINT {
    POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    }
}

fn inside(r: RECT, outer: RECT) -> bool {
    r.left >= outer.left && r.top >= outer.top && r.right <= outer.right && r.bottom <= outer.bottom
}

fn overlap(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// A 15 by 15 grid of points inside `area`.
fn grid(area: RECT) -> Vec<POINT> {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let points = (1..16).flat_map(|i| {
        (1..16).map(move |j| POINT {
            x: area.left + w * i / 16,
            y: area.top + h * j / 16,
        })
    });
    points.collect()
}

/// At least 2 px from every card.
fn off_cards(p: POINT, cards: &[(HWND, RECT)]) -> bool {
    cards.iter().all(|&(_, r)| {
        p.x < r.left - 2 || p.x >= r.right + 2 || p.y < r.top - 2 || p.y >= r.bottom + 2
    })
}

fn card_of(cards: &[(HWND, RECT)], w: &TestWindow) -> Option<RECT> {
    cards.iter().find(|c| c.0 == w.hwnd()).map(|c| c.1)
}

/// Windows on both screens: a card per window on its own screen, live, over a backdrop hiding the real ones.
pub fn overview_opens_on_every_screen(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (pink, teal, amber) = (0xFF00FF, 0x00C0C0, 0xFFC000);
    // All the driver's own: a window opened while another process has the foreground shows behind it, where a click cannot reach.
    let a = TestWindow::open("e2e overview a");
    a.paint(pink);
    let b = TestWindow::open("e2e overview b");
    b.paint(teal);
    let (c, _) = open_on_left_screen("e2e overview c")?;
    c.paint(amber);
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let (w, h) = (wide * 3 / 8, tall * 3 / 8);
    a.place(work1.left + wide / 16, work1.top + tall / 8, w, h);
    b.place(work1.left + wide / 2, work1.top + tall / 2, w, h);
    let painted = [(&a, pink), (&b, teal), (&c, amber)];
    wait_for(TIMEOUT, || {
        for (w, rgb) in painted {
            let seen = colour_at(w.client_middle());
            ensure!(
                near(seen, rgb),
                "set-up: {} shows {seen:06x}, want {rgb:06x}",
                hex(w.hwnd())
            );
        }
        Ok(())
    })?;
    let all = [&a, &b, &c];
    let before = rects(&all);
    // Where A's own colour shows before the open (its client, not its title bar).
    let pink_spots: Vec<POINT> = grid(a.frame())
        .into_iter()
        .filter(|&p| near(colour_at(p), pink))
        .collect();
    ensure!(
        !pink_spots.is_empty(),
        "set-up: no point of A's frame {:?} shows its colour",
        a.frame()
    );
    open_overview()?;
    let (one, two) = wait_for(TIMEOUT, || {
        let (one, two) = (overview_cards(&d1), overview_cards(&d2));
        ensure!(
            card_of(&one, &a).is_some() && card_of(&one, &b).is_some(),
            "{d1}'s cards {one:?} lack A {} or B {}",
            hex(a.hwnd()),
            hex(b.hwnd())
        );
        ensure!(
            card_of(&two, &c).is_some(),
            "{d2}'s cards {two:?} lack C {}",
            hex(c.hwnd())
        );
        Ok((one, two))
    })?;
    let (ra, rb, rc) = (
        card_of(&one, &a).unwrap_or_default(),
        card_of(&one, &b).unwrap_or_default(),
        card_of(&two, &c).unwrap_or_default(),
    );
    ensure!(
        inside(ra, work1) && inside(rb, work1),
        "A {ra:?} or B {rb:?} is not inside {d1}'s work area {work1:?}"
    );
    ensure!(!overlap(ra, rb), "A {ra:?} and B {rb:?} overlap");
    ensure!(
        inside(rc, work2) && rc.left < 0,
        "C {rc:?} is not inside {d2}'s work area {work2:?}"
    );
    wait_for(TIMEOUT, || {
        for (w, rgb, r) in [(&a, pink, ra), (&b, teal, rb), (&c, amber, rc)] {
            let seen = colour_at(centre(r));
            ensure!(
                near(seen, rgb),
                "the card of {} at {r:?} shows {seen:06x} in its middle, want {rgb:06x}",
                hex(w.hwnd())
            );
        }
        Ok(())
    })?;
    let spots: Vec<POINT> = pink_spots
        .into_iter()
        .filter(|&p| off_cards(p, &one))
        .collect();
    ensure!(
        !spots.is_empty(),
        "no point that showed A's colour lies off every card {one:?}"
    );
    wait_for(TIMEOUT, || {
        for &spot in &spots {
            let seen = colour_at(spot);
            ensure!(
                !near(seen, pink),
                "A's real place {spot:?}, under no card, still shows A's colour {seen:06x}"
            );
        }
        Ok(())
    })?;
    note(format!(
        "{} points of A's real place, all hidden",
        spots.len()
    ));
    shoot("open");
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    unchanged(&all, &before)?;
    finish(&s)
}

/// `Esc`, a click on the wallpaper, `Win+Tab` again, another app in front: each closes it, and nothing moved.
pub fn overview_closes_every_way(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    // The driver's window first: the helper, started by the foreground process, may come in front; the other way round it may not.
    let w = TestWindow::open("e2e overview close");
    let other = TestWindow::open_in_process("e2e overview close other");
    let work = w.work_area();
    // Side by side, then W in front: the window at open is not the one that grabs the foreground in the last round.
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    let (top, width, height) = (work.top + tall / 4, wide * 3 / 8, tall / 2);
    w.place(work.left + wide / 16, top, width, height);
    other.place(work.left + wide * 9 / 16, top, width, height);
    w.activate();
    let all = [&other, &w];
    let before = rects(&all);
    // Below the cards' margin, far from the Spaces strip at the top: wallpaper.
    let wallpaper = POINT {
        x: work.left + 12,
        y: work.bottom - 12,
    };
    let rounds: [(&str, &str, &dyn Fn()); 4] = [
        ("Esc", "esc", &|| chord(&[VK_ESCAPE])),
        ("a click on the wallpaper", "wallpaper", &|| {
            click_at(wallpaper)
        }),
        ("Win+Tab again", "toggle", &|| chord(&[VK_LWIN, VK_TAB])),
        // With input up to the switch, as a user's switch comes: an app that comes in front with none since the overview's last look, or input only after, leaves it open.
        ("another app taking the foreground", "lost", &|| {
            let nudges = || {
                for i in 0..10 {
                    move_to(POINT {
                        x: wallpaper.x + 8 * (i % 2),
                        y: wallpaper.y,
                    });
                    thread::sleep(Duration::from_millis(40));
                }
            };
            nudges();
            other.take_foreground_itself();
            nudges();
        }),
    ];
    for (what, by, how) in rounds {
        // Settled first: `focus` can no longer take the foreground back from the round's grab.
        let ours = open_overview().map_err(|e| format!("before {what}: {e}"))?;
        let keys = if !said_keys_by_focus() {
            format!(
                "the hook routes the keys; {} stays in front",
                foreground_text()
            )
        } else if ours {
            "a cards window has the foreground".to_owned()
        } else {
            "wingspan got no foreground".to_owned()
        };
        note(format!("before {what}: {keys}"));
        let closes = close_lines().len();
        how();
        closed(by, closes)
            .map_err(|e| format!("{what}: {e}; {} has the foreground", foreground_text()))?;
        unchanged(&all, &before).map_err(|e| format!("after {what}: {e}"))?;
    }
    finish(&s)
}

/// A dialog that takes the foreground from the open overview closes it, and shows its owner's hidden space.
pub fn dialog_over_overview_shows_its_owner(ctx: &Ctx) -> Result<(), String> {
    dialog_over_overview(ctx, &[])
}

/// The same with `WS_POPUP`: hidden as it joins its owner's space.
pub fn popup_dialog_over_overview_shows_its_owner(ctx: &Ctx) -> Result<(), String> {
    dialog_over_overview(ctx, &["--popup"])
}

fn dialog_over_overview(ctx: &Ctx, style: &[&str]) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e over owner");
    let mut a = TestWindow::open("e2e over A");
    let work = a.work_area();
    home_and_full(&h, &a)?;
    open_overview()?;
    let (closes, since) = (close_lines().len(), log_lines().len());
    let owner = format!("{:#x}", h.hwnd().0 as usize);
    let flags = [&["--owned-by", owner.as_str()], style].concat();
    let done = AtomicBool::new(false);
    let d = thread::scope(|scope| {
        // Input up to the switch, as a user's comes.
        scope.spawn(|| {
            for i in 0..150 {
                if done.load(Ordering::SeqCst) {
                    break;
                }
                move_to(POINT {
                    x: work.left + 12 + 8 * (i % 2),
                    y: work.bottom - 12,
                });
                thread::sleep(Duration::from_millis(40));
            }
        });
        let d = TestWindow::open_helper(
            "e2e over dialog",
            &Helper {
                flags: &flags,
                no_activate: true,
                ..Helper::default()
            },
        );
        d.take_foreground_itself();
        thread::sleep(Duration::from_millis(400));
        done.store(true, Ordering::SeqCst);
        d
    });
    closed("lost", closes)?;
    wait_for(TIMEOUT, || scenarios_spaces::in_front(&d, &[&a]))?;
    // Whether it joined its owner's hidden space before or after the close.
    note(log_lines().split_off(since).join(" | "));
    ensure!(!is_cloaked(h.hwnd()), "its owner is cloaked");
    thread::sleep(OBSERVE);
    scenarios_spaces::in_front(&d, &[&a])?;
    a.close();
    finish(&s)
}

/// Keys typed over the open overview reach no app: letters, Alt+F4 and Esc leave the window in front with no key, and open.
pub fn overview_keys_do_not_reach_the_app_behind(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e overview keys");
    ensure!(
        wait_until(TIMEOUT, || foreground() == w.hwnd()),
        "set-up: {} has the foreground, not the driver's window",
        foreground_text()
    );
    open_overview()?;
    ensure!(
        !said_keys_by_focus(),
        "set-up: the overview took the keys by focus, so the hook's way goes untested"
    );
    // Win+Tab's own Win and mask tap went to it already.
    let (keys, closes) = (w.keys(), close_lines().len());
    for letter in *b"ASDF" {
        chord(&[VIRTUAL_KEY(u16::from(letter))]);
    }
    chord(&[VK_MENU, VK_F4]);
    // A key that leaked would have come by now.
    thread::sleep(Duration::from_millis(500));
    ensure!(
        w.exists(),
        "Alt+F4 over the overview closed the window behind it"
    );
    ensure!(
        w.keys() == keys,
        "the window behind the overview got {} key messages",
        w.keys().saturating_sub(keys)
    );
    ensure!(
        close_lines().len() == closes && !overview_windows(CARDS_CLASS).is_empty(),
        "the letters or Alt+F4 closed the overview: {:?}",
        close_lines()
    );
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    ensure!(
        w.keys() == keys,
        "Esc reached the window behind the overview ({} key messages)",
        w.keys().saturating_sub(keys)
    );
    ensure!(
        foreground() == w.hwnd(),
        "after the close {} has the foreground, not the window it was opened over",
        foreground_text()
    );
    finish(&s)
}

/// A window behind a hidden or an empty owner stands alone, so it has a card; one of a visible owner has none.
pub fn overview_shows_windows_of_unseen_owners(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let visible = TestWindow::open("e2e overview visible owner");
    let hidden = TestWindow::open("e2e overview hidden owner");
    hidden.hide();
    let empty = TestWindow::open_helper(
        "e2e overview empty owner",
        &Helper {
            flags: &["--empty"],
            // Nothing there to click.
            no_activate: true,
            ..Helper::default()
        },
    );
    ensure!(
        wait_until(TIMEOUT, || !is_window_visible(hidden.hwnd())),
        "set-up: the hidden owner is visible"
    );
    ensure!(
        is_window_visible(empty.hwnd()) && is_empty(empty.hwnd()),
        "set-up: the empty owner is not a visible empty window"
    );
    let owned_by = |owner: &TestWindow, title: &str| {
        TestWindow::open_helper(
            title,
            &Helper {
                flags: &["--owned-by", &hex(owner.hwnd())],
                ..Helper::default()
            },
        )
    };
    let of_visible = owned_by(&visible, "e2e overview of a visible owner");
    let of_hidden = owned_by(&hidden, "e2e overview of a hidden owner");
    let of_empty = owned_by(&empty, "e2e overview of an empty owner");
    // Its own owner is seen, whatever owns that one.
    let below = owned_by(&of_hidden, "e2e overview owned below a hidden owner");
    open_overview()?;
    let all_cards = || {
        let devices = screens().into_iter().map(|s| s.0);
        devices.flat_map(|d| overview_cards(&d)).collect::<Vec<_>>()
    };
    wait_for(TIMEOUT, || {
        let cards = all_cards();
        for w in [&visible, &of_hidden, &of_empty] {
            ensure!(
                card_of(&cards, w).is_some(),
                "no card for {:?} {}: {cards:?}",
                w.title(),
                hex(w.hwnd())
            );
        }
        Ok(())
    })?;
    holds(OBSERVE, || {
        let cards = all_cards();
        for w in [&hidden, &empty, &of_visible, &below] {
            ensure!(
                card_of(&cards, w).is_none(),
                "{:?} {} has a card: {cards:?}",
                w.title(),
                hex(w.hwnd())
            );
        }
        Ok(())
    })?;
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    finish(&s)
}

/// A minimized window has no card (on a Mac it sits in the Dock).
pub fn overview_skips_minimized(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let shown = TestWindow::open("e2e overview shown");
    let minimized = TestWindow::open("e2e overview minimized");
    minimized.minimize();
    ensure!(
        wait_until(TIMEOUT, || minimized.is_minimized()),
        "set-up: the window did not minimize"
    );
    open_overview()?;
    let all_cards = || {
        let devices = screens().into_iter().map(|s| s.0);
        devices.flat_map(|d| overview_cards(&d)).collect::<Vec<_>>()
    };
    wait_for(TIMEOUT, || {
        let cards = all_cards();
        ensure!(
            card_of(&cards, &shown).is_some(),
            "no card for the shown window {}: {cards:?}",
            hex(shown.hwnd())
        );
        Ok(())
    })?;
    holds(OBSERVE, || {
        let cards = all_cards();
        ensure!(
            card_of(&cards, &minimized).is_none(),
            "the minimized window {} has a card: {cards:?}",
            hex(minimized.hwnd())
        );
        Ok(())
    })?;
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    finish(&s)
}

/// A hung app's window still gets its card, and the overview still closes at once.
pub fn overview_hung_app_still_closes(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let hung = TestWindow::open_helper(
        "e2e overview hung",
        &Helper {
            flags: &["--hang-after-ms", "1000"],
            takes_foreground: true,
            no_wait: true,
            ..Helper::default()
        },
    );
    // Hung from 1 s after it showed.
    thread::sleep(Duration::from_millis(1500));
    open_overview()?;
    wait_for(TIMEOUT, || {
        let devices = screens().into_iter().map(|s| s.0);
        let cards: Vec<(HWND, RECT)> = devices.flat_map(|d| overview_cards(&d)).collect();
        ensure!(
            card_of(&cards, &hung).is_some(),
            "no card for the hung window {}: {cards:?}",
            hex(hung.hwnd())
        );
        Ok(())
    })?;
    let closes = close_lines().len();
    let asked = Instant::now();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    note(format!(
        "closed {} ms after Esc",
        asked.elapsed().as_millis()
    ));
    finish(&s)
}

/// The overview's windows are gone, and every window is shown where it was.
fn left_clean(windows: &[&TestWindow], before: &[(HWND, RECT)]) -> Result<(), String> {
    wait_for(TIMEOUT, no_overview_windows)?;
    unchanged(windows, before)
}

/// Show all windows closes an open overview before it shows anything (R120): its close line comes before the show-all line, and A, hidden on Desktop 2, shows. The menu's command is posted: the overview covers the tray.
pub fn show_all_closes_overview(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let app = App::start(&ctx.app);
    let s = Start::now();
    let (mut a, mut b, closes) = hidden_second_then_open(&d1, work1, "show all")?;
    command(&app, look::CMD_SHOW_ALL)?;
    // `show_all` lets go of the hold before its hooks run, so no `focus: released` follows the close line.
    let want = vec!["overview: close by=show-all".to_owned()];
    wait_for(WATCHDOG, || {
        let lines = close_lines();
        let new = lines.get(closes..).unwrap_or_default();
        ensure!(
            new == want.as_slice(),
            "new close lines {new:?}, want {want:?}"
        );
        no_overview_windows()?;
        let last = last_hold();
        ensure!(
            last.as_deref() == Some("focus: released"),
            "the last hold line is {last:?}, not `focus: released`"
        );
        Ok(())
    })?;
    let shown = wait_for(TIMEOUT, || show_all_line("menu"))?;
    let lines = log_lines();
    let close = lines.iter().rposition(|l| *l == want[0]);
    let show = lines.iter().rposition(|l| *l == shown);
    ensure!(
        matches!((close, show), (Some(c), Some(w)) if c < w),
        "the close line (at {close:?}) does not come before {shown:?} (at {show:?})"
    );
    ensure!(
        lines.iter().any(|l| l == "menu: show all windows"),
        "no `menu: show all windows` line"
    );
    wait_for(TIMEOUT, || {
        ensure!(
            !is_cloaked(a.hwnd()),
            "A, hidden on Desktop 2, is still cloaked after show all"
        );
        Ok(())
    })?;
    a.close();
    b.close();
    finish(&s)
}

/// Quit (the tray's Quit posts the same `WM_CLOSE`): the overview closes first, then wingspan ends.
pub fn quit_while_overview_open(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    // The driver's window before the helper (see `overview_closes_every_way`).
    let b = TestWindow::open("e2e overview quit b");
    let a = TestWindow::open_in_process("e2e overview quit a");
    let all = [&a, &b];
    let before = rects(&all);
    open_overview()?;
    let took = app.quit();
    note(format!(
        "wingspan ended {} ms after WM_CLOSE",
        took.as_millis()
    ));
    left_clean(&all, &before)?;
    let lines = log_lines();
    let close = lines.iter().position(|l| l == "overview: close by=quit");
    let close = close.ok_or_else(|| format!("no `overview: close by=quit` line: {lines:?}"))?;
    // `spaces` moves the foreground again before wingspan goes.
    ensure!(
        lines[close + 1..].iter().any(|l| l == "focus: released"),
        "no `focus: released` after `overview: close by=quit`: {lines:?}"
    );
    if let Some(rule8) = lines
        .iter()
        .position(|l| l.starts_with("quit: rule 8 done"))
    {
        ensure!(close < rule8, "the overview closed after rule 8: {lines:?}");
    }
    finish(&s)
}

/// Killed: the overview's windows die with the process; every window stays as it was.
pub fn killed_while_overview_open(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    // The driver's window before the helper (see `overview_closes_every_way`).
    let b = TestWindow::open("e2e overview killed b");
    let a = TestWindow::open_in_process("e2e overview killed a");
    let all = [&a, &b];
    let before = rects(&all);
    open_overview()?;
    app.kill();
    left_clean(&all, &before)?;
    finish(&s)
}

fn to_rect(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn from_rect(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// The latest bar line of `device` reads as `what` within `TIMEOUT`.
fn bar_is(device: &str, what: &str, check: impl Fn(&Bar) -> bool) -> Result<Bar, String> {
    wait_for(TIMEOUT, || {
        let bar = overview_bar(device)?;
        ensure!(check(&bar), "{device}'s bar is not {what}: {bar:?}");
        Ok(bar)
    })
}

/// The middle of a collapsed strip: the work area's middle, as high as its labels.
fn strip_middle(work: RECT, collapsed: &Bar) -> Result<POINT, String> {
    let label = collapsed.previews.first().ok_or("the bar has no label")?;
    Ok(POINT {
        x: (work.left + work.right) / 2,
        y: (label.top + label.bottom) / 2,
    })
}

/// `at` shows `rgb` within `TIMEOUT`; `what` says what lies there.
fn shows(at: POINT, rgb: u32, what: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let seen = colour_at(at);
        ensure!(
            near(seen, rgb),
            "{what} shows {seen:06x} at {at:?}, want {rgb:06x}"
        );
        Ok(())
    })
}

/// One shown chrome window over each work area, and no chrome failure in the log (made before the `open` line, so all of it).
fn chrome_shown() -> Result<(), String> {
    let windows = overview_windows(CHROME_CLASS);
    let works: Vec<RECT> = screens().iter().map(|s| s.2).collect();
    ensure!(
        windows.len() == works.len(),
        "{} chrome windows {windows:?} for {} screens",
        windows.len(),
        works.len()
    );
    for work in works {
        let over = windows.iter().filter(|w| w.1 == work).count();
        ensure!(
            over == 1,
            "{over} chrome windows over the work area {work:?}: {windows:?}"
        );
    }
    for &(hwnd, _) in &windows {
        // SAFETY: plain query.
        let shown = unsafe { IsWindowVisible(hwnd) }.as_bool();
        ensure!(shown, "the chrome window {} is not shown", hex(hwnd));
    }
    let failed: Vec<String> = log_lines()
        .into_iter()
        .filter(|l| {
            l.starts_with("overview: no chrome") || l.starts_with("overview: chrome not drawn")
        })
        .collect();
    ensure!(failed.is_empty(), "the chrome failed: {failed:?}");
    Ok(())
}

/// Collapsed at open, a strip of names; the pointer on it opens live previews and a "+"; off it, it collapses.
pub fn bar_collapsed_then_expanded(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = TestWindow::open_helper(
        "e2e bar a",
        &Helper {
            flags: &["--colour", "FF00FF"],
            ..Helper::default()
        },
    );
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    // Low and to the left: its mini lies away from the pointer on the strip.
    a.place(
        work1.left + wide / 8,
        work1.top + tall / 2,
        wide * 3 / 8,
        tall * 3 / 8,
    );
    shows(a.client_middle(), pink, "set-up: A")?;
    // Far from the strip, so the open does not find the pointer on it.
    move_to(POINT {
        x: work1.left + wide / 2,
        y: work1.bottom - 12,
    });
    open_overview()?;
    let collapsed = bar_is(&d1, "collapsed with one Desktop", |b| {
        !b.expanded && b.labels == ["Desktop"] && b.plus.is_none()
    })?;
    move_to(strip_middle(work1, &collapsed)?);
    let expanded = bar_is(&d1, "expanded with one preview and a +", |b| {
        b.expanded && b.previews.len() == 1 && b.plus.is_some()
    })?;
    let preview = to_rect(expanded.previews[0]);
    let mini = arrange::mini(to_rect(a.frame()), to_rect(a.monitor()), preview);
    let what = format!("A's mini {mini:?} in the preview {preview:?}");
    shows(centre(from_rect(mini)), pink, &what)?;
    wait_for(TIMEOUT, chrome_shown)?;
    // The chrome draws: the shown preview's accent border, just outside its left edge.
    let accent = look::palette(windows_light() == Some(0)).accent;
    let edge = POINT {
        x: preview.left - 2,
        y: (preview.top + preview.bottom) / 2,
    };
    shows(edge, accent, "the shown preview's border")?;
    shoot("expanded");
    move_to(centre(work1));
    bar_is(&d1, "collapsed again", |b| !b.expanded && b.plus.is_none())?;
    // Collapsed, no border: so the wallpaper there did not pass for it.
    wait_for(TIMEOUT, || {
        let seen = colour_at(edge);
        ensure!(
            !near(seen, accent),
            "collapsed, {edge:?} still shows the accent {accent:06x} ({seen:06x})"
        );
        Ok(())
    })?;
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    finish(&s)
}

/// One bar per screen; a window gone full screen there is a full-screen space, named for its app, its preview its picture.
pub fn bar_is_per_screen_and_lists_fullscreen_by_app(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let teal = 0x00C0C0;
    let full = TestWindow::open_helper(
        "e2e bar full screen",
        &Helper {
            flags: &["--colour", "00C0C0"],
            ..Helper::default()
        },
    );
    full.place(work2.left + 120, work2.top + 120, 640, 420);
    let old = go_full_screen(&full)?;
    shows(full.client_middle(), teal, "set-up: the helper")?;
    move_to(POINT {
        x: work1.left + 12,
        y: work1.bottom - 12,
    });
    open_overview()?;
    let app = test_app_name();
    let want = ["Desktop", app.as_str()];
    let two = bar_is(&d2, &want.join("|"), |b| b.labels == want)?;
    bar_is(&d1, "Desktop", |b| b.labels == ["Desktop"])?;
    move_to(strip_middle(work2, &two)?);
    let two = bar_is(&d2, "expanded with two previews", |b| {
        b.expanded && b.previews.len() == 2
    })?;
    let preview = two.previews[1];
    let what = format!("{d2}'s full-screen preview {preview:?}");
    shows(centre(preview), teal, &what)?;
    shoot("bar");
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)?;
    leave_full_screen(&full, old)?;
    finish(&s)
}

/// A Store app's full-screen space goes by its name in Start, not by its exe's ("Notepad.exe").
pub fn bar_names_a_store_app_as_start_does(ctx: &Ctx) -> Result<(), String> {
    let device = primary_screen().device;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (w, closes) = open_notepad()?;
    let old = go_full_screen(&w)?;
    open_overview()?;
    bar_is(&device, "Desktop|Notepad", |b| {
        b.labels == ["Desktop", "Notepad"]
    })?;
    close_with_esc()?;
    leave_full_screen(&w, old)?;
    drop(closes);
    finish(&s)
}

/// The preview of the taskbar button the pointer rests on, shown as the overview opens, is Explorer's: only the window gets a card.
pub fn taskbar_preview_gets_no_card(ctx: &Ctx) -> Result<(), String> {
    let device = primary_screen().device;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e overview preview");
    let button = centre(wait_for_button(&w)?);
    // From off the taskbar: Windows opens a preview only for a pointer that comes to its button.
    move_to(centre(w.work_area()));
    thread::sleep(Duration::from_millis(500));
    move_to(button);
    let preview = |&(hwnd, _): &(HWND, RECT)| is_window_visible(hwnd) && !is_cloaked(hwnd);
    wait_for(TIMEOUT, || {
        let popups = overview_windows(w!("XamlExplorerHostIslandWindow"));
        ensure!(
            popups.iter().any(preview),
            "set-up: no preview: {}",
            shell_views_text()
        );
        Ok(())
    })?;
    open_overview()?;
    cards_are(&device, &[&w])?;
    close_with_esc()?;
    finish(&s)
}

/// The lines since the last `overview: open` that start with `prefix`.
fn since_open(prefix: &str) -> Vec<String> {
    let lines = log_lines();
    let from = lines
        .iter()
        .rposition(|l| l.starts_with("overview: open "))
        .map_or(lines.len(), |i| i + 1);
    let since = lines.into_iter().skip(from);
    since.filter(|l| l.starts_with(prefix)).collect()
}

fn button_lines() -> Vec<String> {
    since_open("overview: close-button ")
}

fn button_line(device: &str, space: usize, kind: &str) -> String {
    format!("overview: close-button screen={device} space={space} kind={kind}")
}

/// `line` is in this run's log, and no ask failed; call it once a later line shows the ask was applied.
fn asked_ok(line: &str) -> Result<(), String> {
    let lines = log_lines();
    ensure!(
        lines.iter().any(|l| l == line),
        "no `{line}` line; log tail: {:?}",
        log_tail(8)
    );
    let failed: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("overview: ask failed"))
        .collect();
    ensure!(failed.is_empty(), "an ask failed: {failed:?}");
    Ok(())
}

/// The longest a rest of 0.5 s may take to show its button (the overview ticks every 250 ms).
const REST_WITHIN: Duration = Duration::from_millis(1500);

/// `button_lines()` is `want` within `TIMEOUT`, and stays so: each button logs once as it appears.
fn buttons_are(want: &[String]) -> Result<(), String> {
    let check = || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    };
    wait_for(TIMEOUT, check)?;
    holds(Duration::from_millis(600), check)
}

/// The pointer parked low on `work`, the overview opened, then the pointer on `device`'s strip: expanded.
pub fn open_expanded(device: &str, work: RECT) -> Result<Bar, String> {
    move_to(POINT {
        x: (work.left + work.right) / 2,
        y: work.bottom - 12,
    });
    open_overview()?;
    let collapsed = bar_is(device, "collapsed", |b| !b.expanded)?;
    move_to(strip_middle(work, &collapsed)?);
    bar_is(device, "expanded", |b| b.expanded)
}

/// A click on the expanded bar's "+" gives one more space; the pointer stays on the "+".
fn add_desktop(device: &str) -> Result<Bar, String> {
    let before = overview_bar(device)?;
    let plus = before
        .plus
        .ok_or_else(|| format!("{device}'s bar has no +: {before:?}"))?;
    click_at(centre(plus));
    let n = before.labels.len() + 1;
    bar_is(device, &format!("expanded with {n} spaces"), |b| {
        b.expanded && b.labels.len() == n
    })
}

/// Where a preview's close button is drawn: centred on its top-left corner.
fn corner(preview: RECT) -> POINT {
    POINT {
        x: preview.left,
        y: preview.top,
    }
}

/// A point on a close button's disc, clear of its glyph and its ring.
fn on_disc(preview: RECT) -> POINT {
    POINT {
        x: preview.left,
        y: preview.top - 5,
    }
}

pub(crate) fn close_with_esc() -> Result<(), String> {
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    closed("esc", closes)
}

/// "+" adds a desktop at the end of that screen's bar; the overview stays open and the other screen keeps its own.
pub fn bar_plus_adds_desktop(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, _)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let first = open_expanded(&d1, work1)?;
    ensure!(
        first.labels == ["Desktop"],
        "set-up: {d1} starts with {first:?}"
    );
    let closes = close_lines().len();
    let bar = add_desktop(&d1)?;
    ensure!(
        bar.labels == ["Desktop 1", "Desktop 2"] && bar.ids.first() == first.ids.first(),
        "{d1}'s bar after +: {bar:?}"
    );
    asked_ok(&format!("overview: ask new-space screen={d1} with=none"))?;
    holds(OBSERVE, || {
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        let cards = overview_windows(CARDS_CLASS);
        ensure!(
            cards.len() == screens().len(),
            "cards windows {cards:?} for {} screens",
            screens().len()
        );
        let two = overview_bar(&d2)?;
        ensure!(two.labels == ["Desktop"], "{d2}'s bar changed: {two:?}");
        Ok(())
    })?;
    shoot("plus");
    close_with_esc()?;
    finish(&s)
}

/// A click on a preview shows that space and closes; the next open has it shown.
pub fn bar_click_shows_space_and_closes(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    let closes = close_lines().len();
    click_at(centre(bar.previews[1]));
    closed("preview", closes)?;
    move_to(POINT {
        x: (work1.left + work1.right) / 2,
        y: work1.bottom - 12,
    });
    open_overview()?;
    bar_is(&d1, "Desktop 2 shown", |b| {
        b.shown == 1 && b.labels == ["Desktop 1", "Desktop 2"]
    })?;
    asked_ok(&format!("overview: ask show screen={d1} space=1"))?;
    close_with_esc()?;
    finish(&s)
}

/// Resting 0.5 s on a desktop shows its ×, which removes it; the lone desktop gets none.
pub fn bar_close_desktop(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    let preview = bar.previews[1];
    let disc = on_disc(preview);
    let rested = Instant::now();
    move_to(centre(preview));
    // The wallpaper there must not pass for the disc.
    let bare = colour_at(disc);
    ensure!(
        !near(bare, CLOSE_DISC),
        "set-up: {disc:?} shows {bare:06x} before any close button"
    );
    let early = Duration::from_millis(400).saturating_sub(rested.elapsed());
    holds(early, || {
        let lines = button_lines();
        ensure!(
            lines.is_empty(),
            "a close button before the rest: {lines:?}"
        );
        Ok(())
    })?;
    let want = [button_line(&d1, 1, "close")];
    wait_for(TIMEOUT, || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    })?;
    let took = rested.elapsed();
    note(format!(
        "close button {} ms after the pointer came",
        took.as_millis()
    ));
    ensure!(
        took <= patient(REST_WITHIN),
        "the close button took {} ms",
        took.as_millis()
    );
    shows(disc, CLOSE_DISC, "the close button's disc")?;
    shoot("close");
    buttons_are(&want)?;
    click_at(corner(preview));
    let lone = bar_is(&d1, "one Desktop", |b| b.labels == ["Desktop"])?;
    ensure!(
        lone.ids.first() == bar.ids.first() && lone.ids.len() == 1,
        "Desktop 2 {:?} was not the one removed: {lone:?}",
        bar.ids.get(1)
    );
    asked_ok(&format!("overview: ask remove-space screen={d1} space=1"))?;
    let shown = button_lines().len();
    move_to(centre(lone.previews[0]));
    holds(Duration::from_millis(1500), || {
        let lines = button_lines();
        ensure!(
            lines.len() == shown,
            "the lone Desktop got a close button: {lines:?}"
        );
        Ok(())
    })?;
    close_with_esc()?;
    finish(&s)
}

/// With `Alt` held every desktop shows its × at once; Desktop 1's leaves Desktop 2 as the one desktop.
pub fn bar_alt_shows_close_buttons(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    open_expanded(&d1, work1)?;
    // The pointer stays on the "+": no preview to rest on.
    let bar = add_desktop(&d1)?;
    holds(Duration::from_secs(1), || {
        let lines = button_lines();
        ensure!(lines.is_empty(), "a close button without Alt: {lines:?}");
        Ok(())
    })?;
    let pressed = Instant::now();
    send(&[key(VK_MENU, false)], "Alt down");
    let outcome = alt_held(&d1, &bar, pressed);
    send(&[key(VK_MENU, true)], "Alt up");
    outcome?;
    nothing_held()?;
    close_with_esc()?;
    finish(&s)
}

fn alt_held(d1: &str, bar: &Bar, pressed: Instant) -> Result<(), String> {
    let want = [button_line(d1, 0, "close"), button_line(d1, 1, "close")];
    wait_for(TIMEOUT, || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    })?;
    note(format!(
        "both close buttons {} ms after Alt",
        pressed.elapsed().as_millis()
    ));
    shows(
        on_disc(bar.previews[0]),
        CLOSE_DISC,
        "Desktop 1's close button",
    )?;
    shoot("alt");
    buttons_are(&want)?;
    // Desktop 1 goes too: Desktop 2 takes its slot first.
    click_at(corner(bar.previews[0]));
    let lone = bar_is(d1, "one Desktop", |b| b.labels == ["Desktop"])?;
    ensure!(
        lone.ids.as_slice() == bar.ids.get(1..).unwrap_or_default(),
        "Desktop 1 {:?} was not the one removed: {lone:?}",
        bar.ids.first()
    );
    asked_ok(&format!("overview: ask remove-space screen={d1} space=0"))
}

/// Dragging Desktop 2's preview onto Desktop 1's swaps them; the names go by place.
pub fn bar_drag_reorders(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    let (one, two) = (bar.previews[0], bar.previews[1]);
    let onto = POINT {
        x: one.left + (one.right - one.left) / 4,
        y: (one.top + one.bottom) / 2,
    };
    let closes = close_lines().len();
    drag_holding(centre(two), onto, || Ok(()))?;
    let flipped: Vec<u64> = bar.ids.iter().rev().copied().collect();
    let after = bar_is(&d1, &format!("ids {flipped:?}"), |b| b.ids == flipped)?;
    ensure!(
        after.labels == ["Desktop 1", "Desktop 2"],
        "the names moved with the spaces: {after:?}"
    );
    asked_ok(&format!("overview: ask reorder screen={d1} from=1 to=0"))?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    finish(&s)
}

/// A full-screen space's rest shows the exit button, and its click leaves full screen: the space leaves the bar, the overview stays.
pub fn bar_exit_fullscreen_button(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let full = TestWindow::open_helper(
        "e2e bar exit full screen",
        &Helper {
            flags: &["--colour", "00C0C0"],
            ..Helper::default()
        },
    );
    full.place(work2.left + 120, work2.top + 120, 640, 420);
    let old = go_full_screen(&full)?;
    move_to(POINT {
        x: work1.left + 12,
        y: work1.bottom - 12,
    });
    open_overview()?;
    let app = test_app_name();
    let want = ["Desktop", app.as_str()];
    let two = bar_is(&d2, &want.join("|"), |b| b.labels == want)?;
    bar_is(&d1, "Desktop", |b| b.labels == ["Desktop"])?;
    move_to(strip_middle(work2, &two)?);
    let two = bar_is(&d2, "expanded with two previews", |b| {
        b.expanded && b.previews.len() == 2
    })?;
    let preview = two.previews[1];
    let rested = Instant::now();
    move_to(centre(preview));
    let want = [button_line(&d2, 1, "exit")];
    wait_for(TIMEOUT, || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    })?;
    let took = rested.elapsed();
    ensure!(
        took <= patient(REST_WITHIN),
        "the exit button took {} ms",
        took.as_millis()
    );
    shows(on_disc(preview), CLOSE_DISC, "the exit button's disc")?;
    shoot("exit");
    buttons_are(&want)?;
    let closes = close_lines().len();
    click_at(corner(preview));
    bar_is(&d2, "Desktop alone", |b| b.labels == ["Desktop"])?;
    back_from_full_screen(&full, old)?;
    asked_ok(&format!(
        "overview: ask leave-fullscreen hwnd={}",
        hex(full.hwnd())
    ))?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    finish(&s)
}

/// "+" fifteen times: sixteen desktops, Apple's limit, all inside the screen, and the "+" is gone.
pub fn bar_plus_gone_at_sixteen(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut bar = open_expanded(&d1, work1)?;
    for _ in 0..15 {
        bar = add_desktop(&d1)?;
    }
    let want: Vec<String> = (1..=16).map(|n| format!("Desktop {n}")).collect();
    ensure!(
        bar.labels == want && bar.plus.is_none(),
        "{d1}'s bar after 15 clicks: {bar:?}"
    );
    for (i, &p) in bar.previews.iter().enumerate() {
        ensure!(inside(p, work1), "preview {i} {p:?} leaves {work1:?}");
        if let Some(&next) = bar.previews.get(i + 1) {
            ensure!(!overlap(p, next), "previews {i} and {} overlap", i + 1);
        }
    }
    shoot("sixteen");
    close_with_esc()?;
    finish(&s)
}

/// A window of this test painted `rgb`, `size` big with its middle at `at`.
fn coloured(title: &str, rgb: u32, at: POINT, size: (i32, i32)) -> Result<TestWindow, String> {
    let w = TestWindow::open(title);
    w.paint(rgb);
    w.place(at.x - size.0 / 2, at.y - size.1 / 2, size.0, size.1);
    shows(w.client_middle(), rgb, &format!("set-up: {title:?}"))?;
    Ok(w)
}

/// Low on the left of `work`: wallpaper once the overview is open, clear of every card and the bar.
fn park(work: RECT) {
    move_to(POINT {
        x: work.left + 12,
        y: work.bottom - 12,
    });
}

/// `w`'s card in `device`'s latest layout, within `TIMEOUT`.
fn card_now(device: &str, w: &TestWindow) -> Result<RECT, String> {
    wait_for(TIMEOUT, || {
        let cards = overview_cards_now(device)?;
        let card = card_of(&cards, w);
        card.ok_or_else(|| format!("{device} lays out no card for {}: {cards:?}", hex(w.hwnd())))
    })
}

/// `w` has no card in `device`'s latest layout, within `TIMEOUT`.
fn no_card_now(device: &str, w: &TestWindow) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let cards = overview_cards_now(device)?;
        ensure!(
            card_of(&cards, w).is_none(),
            "{device} still lays out {}: {cards:?}",
            hex(w.hwnd())
        );
        Ok(())
    })
}

/// In `work`'s collapsed strip straight above `p`: a card dragged there opens the bar.
fn strip_above(work: RECT, p: POINT) -> POINT {
    let half = (arrange::STRIP_DIP as f32 * scale_at(p) / 2.0) as i32;
    POINT {
        y: work.top + half,
        ..p
    }
}

/// A probe point left of `p`, clear of the pointer's arrow, which hangs right and down from it.
fn beside(p: POINT) -> POINT {
    POINT { x: p.x - 16, ..p }
}

/// `at` does not show `rgb` within `TIMEOUT`; `what` says what must have gone.
fn shows_not(at: POINT, rgb: u32, what: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let seen = colour_at(at);
        ensure!(!near(seen, rgb), "{what} still shows {seen:06x} at {at:?}");
        Ok(())
    })
}

/// A point on the left of `work`'s expanded strip, on no preview: the bar stays out.
fn strip_left(work: RECT, bar: &Bar) -> Result<POINT, String> {
    let preview = bar.previews.first().ok_or("the bar has no preview")?;
    Ok(POINT {
        x: work.left + 30,
        y: (preview.top + preview.bottom) / 2,
    })
}

/// `w`'s mini in `preview`, where its centre shows.
fn mini_middle(w: &TestWindow, preview: RECT) -> POINT {
    let mini = arrange::mini(to_rect(w.frame()), to_rect(w.monitor()), to_rect(preview));
    centre(from_rect(mini))
}

fn hover_line(w: &TestWindow) -> String {
    format!("overview: hover hwnd={}", hex(w.hwnd()))
}

/// The screen's scale at `at` (DPI / 96).
fn scale_at(at: POINT) -> f32 {
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: plain queries into two u32 that outlive them.
    let read = unsafe {
        GetDpiForMonitor(
            MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut x,
            &mut y,
        )
    };
    match read {
        Ok(()) if x > 0 => x as f32 / 96.0,
        _ => 1.0,
    }
}

/// Each channel at `1 - alpha` of `rgb`'s: black at `alpha` over it.
fn darkened(rgb: u32, alpha: f32) -> u32 {
    (0..3).fold(0, |out, i| {
        let c = (rgb >> (8 * i)) & 0xFF;
        out | (((c as f32 * (1.0 - alpha)).round() as u32) << (8 * i))
    })
}

/// `Space` for the overview (see [`press_for_overview`]).
fn press_space() -> Result<(), String> {
    press_for_overview(VK_SPACE, "Space")
}

/// `vk` for the overview, sent only while the keys reach it (routed by the hook, or a cards window in front): never typed into another app.
fn press_for_overview(vk: VIRTUAL_KEY, name: &str) -> Result<(), String> {
    let cards = overview_windows(CARDS_CLASS);
    let front = foreground();
    ensure!(
        !cards.is_empty(),
        "no overview is open, so {name} was not sent"
    );
    ensure!(
        !said_keys_by_focus() || cards.iter().any(|c| c.0 == front),
        "the keys do not reach the overview ({} has the foreground), so {name} was not sent",
        foreground_text()
    );
    chord(&[vk]);
    Ok(())
}

/// The pointer on a card: one `hover` line with its title, its accent ring and its title pill; off it, the ring goes.
pub fn card_hover_shows_title(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = coloured("e2e hover", pink, centre(work1), (460, 320))?;
    park(work1);
    open_overview()?;
    let card = card_now(&d1, &a)?;
    let scale = scale_at(centre(card));
    // The ring's middle, left of the card, and the pill's top padding, clear of its text.
    let out = ((RING_GAP_DIP + RING_DIP / 2.0) * scale).ceil() as i32;
    let ring = POINT {
        x: card.left - out,
        y: (card.top + card.bottom) / 2,
    };
    let band = expose::title_band(to_rect(card), to_rect(work1), scale);
    let pill = POINT {
        x: (band.left + band.right) / 2,
        y: band.top + 2,
    };
    let accent = look::palette(windows_light() == Some(0)).accent;
    let bare = colour_at(ring);
    ensure!(
        !near(bare, accent),
        "set-up: {ring:?} shows the accent {accent:06x} before any hover"
    );
    let under = colour_at(pill);
    let dark = darkened(under, PILL_ALPHA);
    move_to(centre(card));
    let want = [hover_line(&a)];
    let once = || {
        let lines = since_open("overview: hover ");
        ensure!(lines == want, "hover lines {lines:?}, want {want:?}");
        Ok(())
    };
    wait_for(TIMEOUT, once)?;
    shows(ring, accent, "the hovered card's ring")?;
    if near(under, dark) {
        note(format!(
            "the pill's spot {pill:?} is too dark ({under:06x}) to tell it"
        ));
    } else {
        shows(pill, dark, "the title pill, 60% black")?;
    }
    shoot("hover");
    // More moves on the same card log nothing more.
    move_to(POINT {
        x: centre(card).x + 10,
        ..centre(card)
    });
    holds(Duration::from_millis(600), once)?;
    park(work1);
    shows_not(ring, accent, "off the card, its ring")?;
    close_with_esc()?;
    finish(&s)
}

/// A click on the back window's card closes the overview and brings that window to the front; nothing moves.
pub fn card_click_activates(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let back = coloured(
        "e2e click back",
        0xFF00FF,
        POINT {
            x: work1.left + wide / 3,
            y: work1.top + tall / 2,
        },
        (420, 300),
    )?;
    let front = coloured(
        "e2e click front",
        0x00C0C0,
        POINT {
            x: work1.left + wide * 2 / 3,
            y: work1.top + tall / 2,
        },
        (420, 300),
    )?;
    wait_for(TIMEOUT, || {
        ensure!(
            foreground() == front.hwnd(),
            "set-up: the front window is not in front: {}",
            foreground_text()
        );
        Ok(())
    })?;
    let all = [&back, &front];
    let before = rects(&all);
    park(work1);
    open_overview()?;
    let card = card_now(&d1, &back)?;
    let closes = close_lines().len();
    click_at(centre(card));
    closed("card", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(
            foreground() == back.hwnd(),
            "{} has the foreground, not the clicked window {}",
            foreground_text(),
            hex(back.hwnd())
        );
        Ok(())
    })?;
    asked_ok(&format!(
        "overview: ask activate hwnd={} screen={d1} space=0",
        hex(back.hwnd())
    ))?;
    unchanged(&all, &before)?;
    finish(&s)
}

/// After "+", A's card dragged onto Desktop 2's preview draws over the bar, and A moves into that desktop.
pub fn card_drag_to_desktop(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = coloured("e2e drag desktop", pink, centre(work1), (560, 360))?;
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    let preview = bar.previews[1];
    park(work1);
    bar_is(&d1, "collapsed", |b| !b.expanded)?;
    let card = card_now(&d1, &a)?;
    let onto = centre(preview);
    let up = strip_above(work1, centre(card));
    let opened = || bar_is(&d1, "expanded under the drag", |b| b.expanded).map(|_| ());
    drag_via(centre(card), up, opened, onto, || {
        // Registered after the previews, so it draws over them.
        shows(
            beside(onto),
            pink,
            "the dragged card over Desktop 2's preview",
        )?;
        shoot("drag-over-bar");
        Ok(())
    })?;
    no_card_now(&d1, &a)?;
    asked_ok(&format!(
        "overview: ask move hwnd={} screen={d1} space=1",
        hex(a.hwnd())
    ))?;
    move_to(strip_left(work1, &bar)?);
    let bar = bar_is(&d1, "expanded with two previews", |b| {
        b.expanded && b.previews.len() == 2
    })?;
    shows(centre(bar.previews[1]), pink, "A in Desktop 2's preview")?;
    shoot("moved");
    close_with_esc()?;
    shown_on_desktop_2(&d1, work1, &a)?;
    finish(&s)
}

/// A, moved to Desktop 2, is hidden there until Desktop 2 is shown (its preview clicked); then no test window stays cloaked.
fn shown_on_desktop_2(d1: &str, work1: RECT, a: &TestWindow) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A on Desktop 2 is not cloaked");
        Ok(())
    })?;
    let bar = open_expanded(d1, work1)?;
    let closes = close_lines().len();
    click_at(centre(bar.previews[1]));
    closed("preview", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a.hwnd()), "A is still cloaked, Desktop 2 shown");
        Ok(())
    })
}

/// A's card dropped in the other screen's windows area: A goes there, keeping B where it was.
pub fn card_drag_to_other_screen(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let middle = |share: i32| POINT {
        x: work1.left + wide * share / 4,
        y: work1.top + tall / 2,
    };
    let a = coloured("e2e drag screen a", pink, middle(1), (420, 300))?;
    let b = coloured("e2e drag screen b", 0x00C0C0, middle(3), (420, 300))?;
    let b_was = b.rect();
    park(work1);
    open_overview()?;
    let card = card_now(&d1, &a)?;
    let onto = centre(work2);
    drag_holding(centre(card), onto, || {
        shows(beside(onto), pink, &format!("the dragged card on {d2}"))
    })?;
    wait_for(TIMEOUT, || {
        let now = a.rect();
        ensure!(
            inside(now, work2),
            "A {now:?} is not inside {d2}'s work area {work2:?}"
        );
        Ok(())
    })?;
    wait_for(TIMEOUT, || {
        let two = overview_cards_now(&d2)?;
        ensure!(
            card_of(&two, &a).is_some(),
            "{d2} has no card for A: {two:?}"
        );
        let one = overview_cards_now(&d1)?;
        ensure!(
            card_of(&one, &a).is_none() && card_of(&one, &b).is_some(),
            "{d1}'s cards {one:?}, want B's alone"
        );
        Ok(())
    })?;
    asked_ok(&format!(
        "overview: ask move hwnd={} screen={d2} space=0",
        hex(a.hwnd())
    ))?;
    let b_now = b.rect();
    ensure!(b_now == b_was, "B moved to {b_now:?} from {b_was:?}");
    note(format!("A landed at {:?}", a.rect()));
    shoot("other-screen");
    close_with_esc()?;
    finish(&s)
}

/// A's card dropped on "+": a new Desktop 2 holding A.
pub fn card_drag_to_plus(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = coloured("e2e drag plus", pink, centre(work1), (560, 360))?;
    let first = open_expanded(&d1, work1)?;
    let plus = first
        .plus
        .ok_or_else(|| format!("{d1}'s bar has no +: {first:?}"))?;
    park(work1);
    bar_is(&d1, "collapsed", |b| !b.expanded)?;
    let card = card_now(&d1, &a)?;
    let up = strip_above(work1, centre(card));
    let opened = || bar_is(&d1, "expanded under the drag", |b| b.expanded).map(|_| ());
    drag_via(centre(card), up, opened, centre(plus), || Ok(()))?;
    let bar = bar_is(&d1, "Desktop 1|Desktop 2", |b| {
        b.labels == ["Desktop 1", "Desktop 2"]
    })?;
    no_card_now(&d1, &a)?;
    asked_ok(&format!(
        "overview: ask new-space screen={d1} with={}",
        hex(a.hwnd())
    ))?;
    move_to(strip_left(work1, &bar)?);
    let bar = bar_is(&d1, "expanded with two previews", |b| {
        b.expanded && b.previews.len() == 2
    })?;
    let mini = mini_middle(&a, bar.previews[1]);
    shows(mini, pink, "A's mini in Desktop 2's preview")?;
    close_with_esc()?;
    shown_on_desktop_2(&d1, work1, &a)?;
    finish(&s)
}

/// A screen showing a full-screen space takes no window: A's card springs back and no move is asked.
pub fn card_drag_to_fullscreen_refused(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    // The driver's window before the helper (see `overview_closes_every_way`).
    let (a, _) = open_on_left_screen("e2e drag refused")?;
    a.paint(pink);
    shows(a.client_middle(), pink, "set-up: A")?;
    let full = TestWindow::open_helper(
        "e2e drag full screen",
        &Helper {
            flags: &["--colour", "00C0C0"],
            ..Helper::default()
        },
    );
    full.place(work1.left + 120, work1.top + 120, 640, 420);
    let old = go_full_screen(&full)?;
    park(work2);
    open_overview()?;
    let app = test_app_name();
    let want = ["Desktop", app.as_str()];
    bar_is(&d1, "its full-screen space shown", |b| {
        b.labels == want && b.shown == 1
    })?;
    let card = card_now(&d2, &a)?;
    let onto = centre(work1);
    drag_holding(centre(card), onto, || {
        shows(beside(onto), pink, &format!("the dragged card on {d1}"))?;
        shows_not(centre(card), pink, "A's resting card, while dragged")
    })?;
    shows(centre(card), pink, "A's card, back at its rect")?;
    shows_not(beside(onto), pink, "the dropped card")?;
    holds(OBSERVE, || {
        let moves = since_open("overview: ask move ");
        ensure!(moves.is_empty(), "a move was asked: {moves:?}");
        let now = overview_cards_now(&d2)?;
        ensure!(
            card_of(&now, &a) == Some(card),
            "A's card is at {:?}, was at {card:?}",
            card_of(&now, &a)
        );
        Ok(())
    })?;
    close_with_esc()?;
    leave_full_screen(&full, old)?;
    finish(&s)
}

/// `Esc` mid-drag puts the card back and keeps the overview open; a second `Esc` closes it.
pub fn card_drag_esc_cancels(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = coloured("e2e drag esc", pink, centre(work1), (460, 320))?;
    park(work1);
    open_overview()?;
    let card = card_now(&d1, &a)?;
    // Low on the left: the dragged card leaves the resting one's middle uncovered.
    let away = POINT {
        x: work1.left + 160,
        y: work1.bottom - 100,
    };
    let closes = close_lines().len();
    drag_holding(centre(card), away, || {
        shows(beside(away), pink, "the dragged card")?;
        shows_not(centre(card), pink, "A's resting card, while dragged")?;
        chord(&[VK_ESCAPE]);
        shows(centre(card), pink, "A's card, put back by Esc")?;
        shows_not(beside(away), pink, "the dragged card after Esc")
    })?;
    holds(OBSERVE, || {
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        let asks = since_open("overview: ask ");
        ensure!(asks.is_empty(), "asked: {asks:?}");
        Ok(())
    })?;
    close_with_esc()?;
    finish(&s)
}

/// `Space` on a hovered card shows its window at its own size; `Space` again puts it back.
pub fn card_space_enlarges(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let middle = |share: i32| POINT {
        x: work1.left + wide * share / 8,
        y: work1.top + tall / 2,
    };
    // Too big to sit side by side: their cards are smaller than their frames.
    let a = coloured("e2e enlarge a", pink, middle(3), (600, 420))?;
    let _b = coloured("e2e enlarge b", 0x00C0C0, middle(5), (600, 420))?;
    park(work1);
    let ours = open_overview()?;
    ensure!(
        ours,
        "the keys do not reach the overview ({} has the foreground), so Space cannot",
        foreground_text()
    );
    let card = card_now(&d1, &a)?;
    let frame = a.frame();
    let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
    ensure!(
        size(card).0 < size(frame).0,
        "set-up: A's card {card:?} is not smaller than its frame {frame:?}"
    );
    move_to(centre(card));
    let hovered = hover_line(&a);
    wait_for(TIMEOUT, || {
        let lines = since_open("overview: hover ");
        ensure!(lines.contains(&hovered), "no `{hovered}` line: {lines:?}");
        Ok(())
    })?;
    let closes = close_lines().len();
    press_space()?;
    let prefix = format!("overview: enlarge hwnd={} at=", hex(a.hwnd()));
    let at = wait_for(TIMEOUT, || {
        let lines = since_open(&prefix);
        let line = lines.last().ok_or_else(|| format!("no `{prefix}…` line"))?;
        let text = line.strip_prefix(&prefix).unwrap_or_default();
        rect(text).ok_or_else(|| format!("unreadable enlarge line {line:?}"))
    })?;
    ensure!(
        size(at) == size(frame),
        "enlarged to {at:?}, not A's frame size {frame:?}"
    );
    // A spot of A's enlarged client that its card leaves bare.
    let clear = |p: &POINT| {
        p.x < card.left - 12
            || p.x >= card.right + 12
            || p.y < card.top - 12
            || p.y >= card.bottom + 12
    };
    let mut bottom = (at.left + 12..at.right - 12).step_by(20).map(|x| POINT {
        x,
        y: at.bottom - 12,
    });
    let spot = bottom.find(clear);
    let spot =
        spot.ok_or_else(|| format!("set-up: no spot of {at:?} clear of the card {card:?}"))?;
    shows(spot, pink, "A, enlarged")?;
    shoot("enlarged");
    press_space()?;
    shows_not(spot, pink, "A's enlarged window")?;
    shows(centre(card), pink, "A's card, back")?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    finish(&s)
}

/// A bar preview dragged sideways takes its thumbnails with it; `Esc` puts it back and reorders nothing.
pub fn bar_preview_follows_drag(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let pink = 0xFF00FF;
    let a = coloured("e2e preview drag", pink, centre(work1), (560, 360))?;
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    let (one, two) = (bar.previews[0], bar.previews[1]);
    let dx = (two.left - one.left) / 2;
    let home = beside(mini_middle(&a, one));
    let moved = POINT {
        x: home.x + dx,
        ..home
    };
    shows(home, pink, "set-up: A's mini in Desktop 1's preview")?;
    let bare = colour_at(moved);
    ensure!(
        !near(bare, pink),
        "set-up: {moved:?} shows A's colour before the drag"
    );
    let grab = centre(one);
    let to = POINT {
        x: grab.x + dx,
        ..grab
    };
    let closes = close_lines().len();
    drag_holding(grab, to, || {
        shows(moved, pink, "A's mini, gone along with its preview")?;
        shows_not(home, pink, "A's mini in its slot, while dragged")?;
        shoot("drag-preview");
        chord(&[VK_ESCAPE]);
        shows(home, pink, "A's mini, back in its slot after Esc")?;
        shows_not(moved, pink, "the dragged preview after Esc")
    })?;
    holds(OBSERVE, || {
        let asks = since_open("overview: ask reorder");
        ensure!(asks.is_empty(), "a reorder was asked: {asks:?}");
        let now = overview_bar(&d1)?;
        ensure!(now.ids == bar.ids, "the spaces moved: {now:?}");
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        Ok(())
    })?;
    close_with_esc()?;
    finish(&s)
}

/// `w` full screen by its maximize button, as `spaces` makes it: its own space, shown, right of the one shown before. Its frame before.
fn go_full_screen(w: &TestWindow) -> Result<RECT, String> {
    let old = w.frame();
    w.activate();
    in_front(w)?;
    w.click_maximize_button();
    full_screen(w).map_err(|e| format!("set-up: {} did not go full screen: {e}", hex(w.hwnd())))?;
    Ok(old)
}

/// `w` leaves full screen by its maximize button: back at `old`, in front, its screen's windows shown.
fn leave_full_screen(w: &TestWindow, old: RECT) -> Result<(), String> {
    w.click_maximize_button();
    left_full_screen(w, old)
        .map(|_| ())
        .map_err(|e| format!("leaving full screen: {e}"))
}

/// `w` left full screen while the overview stays open: framed at `old` again, shown, not maximized.
fn back_from_full_screen(w: &TestWindow, old: RECT) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let frame = w.frame();
        ensure!(!w.is_maximized(), "{} is still maximized", hex(w.hwnd()));
        ensure!(
            near_by(frame, old, 1),
            "{}'s frame is {frame:?}, want {old:?} as before full screen",
            hex(w.hwnd())
        );
        ensure!(!is_cloaked(w.hwnd()), "{} is cloaked", hex(w.hwnd()));
        Ok(())
    })
}

const PINK: u32 = 0xFF00FF;
const TEAL: u32 = 0x00C0C0;
const AMBER: u32 = 0xFFC000;

/// H (pink) left and A (teal) right on `work1`, B (amber) on the left screen; then A full screen by its maximize button. A's frame before.
fn a_full_screen(work1: RECT) -> Result<(TestWindow, TestWindow, TestWindow, RECT), String> {
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let size = (wide * 3 / 10, tall / 3);
    let at = |quarter: i32| POINT {
        x: work1.left + wide * quarter / 4,
        y: work1.top + tall / 2,
    };
    let h = coloured("e2e real h", PINK, at(1), size)?;
    let a = coloured("e2e real a", TEAL, at(3), size)?;
    let (b, _) = open_on_left_screen("e2e real b")?;
    b.paint(AMBER);
    shows(b.client_middle(), AMBER, "set-up: B")?;
    let old = go_full_screen(&a)?;
    Ok((h, a, b, old))
}

/// A window looked at every 20 ms on a thread of its own: whether it was cloaked, and its rect.
struct Watched {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Vec<(bool, RECT)>>,
}

impl Watched {
    fn start(w: &TestWindow) -> Watched {
        let hwnd = w.hwnd().0 as isize;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            let h = HWND(hwnd as *mut _);
            let mut seen = Vec::new();
            loop {
                let mut r = RECT::default();
                // SAFETY: plain query into a RECT that outlives it.
                let _ = unsafe { GetWindowRect(h, &mut r) };
                seen.push((is_cloaked(h), r));
                if flag.load(Ordering::SeqCst) {
                    return seen;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        Watched { stop, thread }
    }

    /// Never cloaked, always at `rect`, at every look.
    fn untouched(self, rect: RECT) -> Result<(), String> {
        self.stop.store(true, Ordering::SeqCst);
        let seen = self
            .thread
            .join()
            .map_err(|_| "the watch thread panicked".to_owned())?;
        let cloaked = seen.iter().filter(|s| s.0).count();
        let moved = seen.iter().map(|s| s.1).find(|&r| r != rect);
        note(format!("watched {} times", seen.len()));
        ensure!(cloaked == 0, "cloaked at {cloaked} of {} looks", seen.len());
        ensure!(moved.is_none(), "left {rect:?} for {moved:?}");
        Ok(())
    }
}

/// `device`'s latest cards are exactly `want`'s windows, within `TIMEOUT`.
fn cards_are(device: &str, want: &[&TestWindow]) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let cards = overview_cards_now(device)?;
        let have: Vec<HWND> = cards.iter().map(|c| c.0).collect();
        let wanted: Vec<HWND> = want.iter().map(|w| w.hwnd()).collect();
        ensure!(
            have.len() == wanted.len() && wanted.iter().all(|h| have.contains(h)),
            "{device}'s cards {cards:?}, want only {wanted:?}"
        );
        Ok(())
    })
}

/// Wingspan's real full-screen space: DISPLAY1 lists Desktop and A's app with A's card alone, Desktop still holding H though it is hidden; DISPLAY2 is B's.
pub fn overview_real_fullscreen_space(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (h, a, b, old) = a_full_screen(work1)?;
    park(work2);
    open_overview()?;
    let app = test_app_name();
    let want = ["Desktop", app.as_str()];
    let one = bar_is(&d1, &format!("{}, A's shown", want.join("|")), |b| {
        b.labels == want && b.shown == 1
    })?;
    ensure!(
        one.holds(0, h.hwnd()) && one.holds(1, a.hwnd()),
        "{d1}'s bar does not have H {} on Desktop and A {} on its own space: {one:?}",
        hex(h.hwnd()),
        hex(a.hwnd())
    );
    cards_are(&d1, &[&a])?;
    bar_is(&d2, "Desktop", |b| b.labels == ["Desktop"])?;
    cards_are(&d2, &[&b])?;
    shoot("real-full-screen");
    close_with_esc()?;
    leave_full_screen(&a, old)?;
    finish(&s)
}

/// Over A's full-screen space the overview covers all of DISPLAY1, with no strip of A along the bottom; on Desktop it leaves the taskbar free, and it follows the space shown behind it.
pub fn overview_covers_a_full_screen_space(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (_, work2)) = two_screens()?;
    let monitor1 = screens()
        .into_iter()
        .find(|s| s.0 == d1)
        .map(|s| s.1)
        .ok_or("set-up: no DISPLAY1")?;
    ensure!(
        work1.bottom < monitor1.bottom,
        "set-up: {d1} has no taskbar along its bottom ({work1:?} of {monitor1:?})"
    );
    let strip = POINT {
        x: work1.left + 12,
        y: (work1.bottom + monitor1.bottom) / 2,
    };
    let covers = |want: RECT, on_strip: &dyn Fn(&str) -> bool| {
        wait_for(TIMEOUT, || {
            for class in [CARDS_CLASS, BACKDROP_CLASS, CHROME_CLASS] {
                let windows = overview_windows(class);
                let rects: Vec<RECT> = windows.iter().map(|w| w.1).collect();
                ensure!(
                    rects.contains(&want) && rects.contains(&work2),
                    "the overview's windows cover {rects:?}, want {want:?} and {work2:?}"
                );
            }
            // SAFETY: plain queries.
            let under = unsafe { GetAncestor(WindowFromPoint(strip), GA_ROOT) };
            let class = class_name(under);
            ensure!(
                on_strip(&class),
                "at {strip:?}, where the taskbar goes, is {class} {}",
                hex(under)
            );
            Ok(())
        })
    };
    let is_cards = |class: &str| class == "wingspan-overview";
    let is_taskbar = |class: &str| class.ends_with("TrayWnd");
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (h, a, _b, old) = a_full_screen(work1)?;
    park(work1);
    open_overview()?;
    covers(monitor1, &is_cards).map_err(|e| format!("over A's space: {e}"))?;
    shoot("covers-full-screen");
    let closes = close_lines().len();
    chord(&[VK_LWIN, VK_CONTROL, VK_LEFT]);
    cards_are(&d1, &[&h])?;
    covers(work1, &is_taskbar).map_err(|e| format!("on Desktop: {e}"))?;
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    cards_are(&d1, &[&a])?;
    covers(monitor1, &is_cards).map_err(|e| format!("back on A's space: {e}"))?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    click_at(strip);
    closed("wallpaper", closes)?;
    nothing_held()?;
    leave_full_screen(&a, old)?;
    finish(&s)
}

/// From A's full-screen space, a click on DISPLAY1's Desktop preview shows Desktop: A cloaked, H shown and in front; B never touched.
pub fn bar_click_switches_real_space(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (h, mut a, b, _) = a_full_screen(work1)?;
    let b_rect = b.rect();
    let bar = open_expanded(&d1, work1)?;
    let app = test_app_name();
    ensure!(
        bar.labels == ["Desktop", app.as_str()] && bar.shown == 1 && bar.previews.len() == 2,
        "set-up: {d1}'s bar {bar:?}"
    );
    let watched = Watched::start(&b);
    let closes = close_lines().len();
    click_at(centre(bar.previews[0]));
    let switched = closed("preview", closes).and_then(|()| {
        wait_for(TIMEOUT, || {
            let flags = cloak_flags(a.hwnd());
            ensure!(
                flags == DWM_CLOAKED_SHELL,
                "A's DWMWA_CLOAKED is {flags}, want {DWM_CLOAKED_SHELL}"
            );
            ensure!(!is_cloaked(h.hwnd()), "H is still cloaked");
            Ok(())
        })?;
        shows(h.client_middle(), PINK, "H, shown")?;
        in_front(&h).map_err(|e| format!("Desktop's top window: {e}"))
    });
    let b_alone = watched.untouched(b_rect).map_err(|e| format!("B: {e}"));
    switched?;
    b_alone?;
    asked_ok(&format!("overview: ask show screen={d1} space=0"))?;
    a.close();
    finish(&s)
}

/// "+", then Desktop 2: DISPLAY1's windows are cloaked; the overview again lists them on Desktop 1, and × on Desktop 2 brings them back, the overview open.
pub fn bar_plus_then_close_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let h = coloured(
        "e2e real plus h",
        PINK,
        POINT {
            x: work1.left + wide / 3,
            y: work1.top + tall / 2,
        },
        (wide / 3, tall / 3),
    )?;
    let (b, _) = open_on_left_screen("e2e real plus b")?;
    open_expanded(&d1, work1)?;
    let bar = add_desktop(&d1)?;
    asked_ok(&format!("overview: ask new-space screen={d1} with=none"))?;
    let closes = close_lines().len();
    click_at(centre(bar.previews[1]));
    closed("preview", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(h.hwnd()), "H on Desktop 1 is not cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B on the other screen is cloaked");
        Ok(())
    })?;
    let bar = open_expanded(&d1, work1)?;
    ensure!(
        bar.labels == ["Desktop 1", "Desktop 2"] && bar.shown == 1,
        "{d1}'s bar after the switch: {bar:?}"
    );
    ensure!(
        bar.holds(0, h.hwnd()),
        "hidden Desktop 1 does not hold H {}: {bar:?}",
        hex(h.hwnd())
    );
    let preview = bar.previews[1];
    move_to(centre(preview));
    let want = [button_line(&d1, 1, "close")];
    wait_for(TIMEOUT, || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    })?;
    let closes = close_lines().len();
    click_at(corner(preview));
    let lone = bar_is(&d1, "Desktop alone, shown", |b| {
        b.labels == ["Desktop"] && b.shown == 0
    })?;
    ensure!(lone.holds(0, h.hwnd()), "Desktop lost H: {lone:?}");
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(h.hwnd()), "H is still cloaked");
        Ok(())
    })?;
    asked_ok(&format!("overview: ask remove-space screen={d1} space=1"))?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    // Seen once the overview no longer covers it.
    shows(h.client_middle(), PINK, "H, back")?;
    finish(&s)
}

/// A's exit button: A is back at its frame and shown, its space gone from the bar, and the overview stays open.
pub fn bar_exit_fullscreen_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (h, a, _b, old) = a_full_screen(work1)?;
    let bar = open_expanded(&d1, work1)?;
    let app = test_app_name();
    ensure!(
        bar.labels == ["Desktop", app.as_str()] && bar.previews.len() == 2,
        "set-up: {d1}'s bar {bar:?}"
    );
    let preview = bar.previews[1];
    move_to(centre(preview));
    let want = [button_line(&d1, 1, "exit")];
    wait_for(TIMEOUT, || {
        let lines = button_lines();
        ensure!(lines == want, "close-button lines {lines:?}, want {want:?}");
        Ok(())
    })?;
    let closes = close_lines().len();
    click_at(corner(preview));
    let lone = bar_is(&d1, "Desktop alone", |b| b.labels == ["Desktop"])?;
    ensure!(
        lone.holds(0, a.hwnd()) && lone.holds(0, h.hwnd()),
        "Desktop does not hold A and H: {lone:?}"
    );
    back_from_full_screen(&a, old)?;
    ensure!(!is_cloaked(h.hwnd()), "H is still cloaked");
    asked_ok(&format!(
        "overview: ask leave-fullscreen hwnd={}",
        hex(a.hwnd())
    ))?;
    left_by(&log_id(&a), "toggle")?;
    holds(OBSERVE, || {
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        held()
    })?;
    close_with_esc()?;
    finish(&s)
}

/// `Win+Ctrl+→` in the open overview shows DISPLAY1's next space behind it: its cards change and it stays open; after `Esc` that space is shown; DISPLAY2 is left alone. Waits on M8's arrows.
pub fn win_ctrl_arrow_inside_overview(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, _)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (h, mut a, b, _) = a_full_screen(work1)?;
    // Back on Desktop, A's space right of it.
    let bar = open_expanded(&d1, work1)?;
    let closes = close_lines().len();
    click_at(centre(bar.previews[0]));
    closed("preview", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(h.hwnd()), "set-up: H is still cloaked");
        ensure!(hidden_by_shell(a.hwnd()), "set-up: A is not cloaked");
        Ok(())
    })?;
    park(work1);
    open_overview()?;
    cards_are(&d1, &[&h])?;
    cards_are(&d2, &[&b])?;
    let b_rect = b.rect();
    let watched = Watched::start(&b);
    let closes = close_lines().len();
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    let inside = cards_are(&d1, &[&a])
        .map_err(|e| format!("after Win+Ctrl+Right (waits on M8's arrows): {e}"))
        .and_then(|()| {
            let lines = close_lines();
            ensure!(lines.len() == closes, "the overview closed: {lines:?}");
            cards_are(&d2, &[&b])?;
            held()
        });
    let shown = inside.and_then(|()| {
        close_with_esc()?;
        wait_for(TIMEOUT, || {
            ensure!(!is_cloaked(a.hwnd()), "A's space is not shown");
            ensure!(hidden_by_shell(h.hwnd()), "H on Desktop is not cloaked");
            Ok(())
        })
    });
    let b_alone = watched.untouched(b_rect).map_err(|e| format!("B: {e}"));
    let _ = close_stock();
    if !overview_windows(CARDS_CLASS).is_empty() {
        chord(&[VK_ESCAPE]);
    }
    shown?;
    b_alone?;
    nothing_held()?;
    a.close();
    finish(&s)
}

/// The touchpad's swipes from their message on (no touchpad can be faked): left and right switch the space under the pointer, up opens Mission Control and down App Exposé, each closed by the swipe back.
pub fn touchpad_swipes(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e swipe home");
    let a = TestWindow::open("e2e swipe A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    park(a.work_area());
    swipe(Way::Right)?;
    wait_for(TIMEOUT, || scenarios_spaces::shows(&device, home))
        .map_err(|e| format!("fingers to the right: {e}"))?;
    swipe(Way::Left)?;
    wait_for(TIMEOUT, || scenarios_spaces::shows(&device, of_a))
        .map_err(|e| format!("fingers to the left: {e}"))?;
    swipe(Way::Right)?;
    wait_for(TIMEOUT, || scenarios_spaces::shows(&device, home))?;
    for (there, back) in [(Way::Up, Way::Down), (Way::Down, Way::Up)] {
        overview_opened(|| swipe(there), true).map_err(|e| format!("{there:?}: {e}"))?;
        let closes = close_lines().len();
        // The same way again leaves it open.
        swipe(there)?;
        held()?;
        ensure!(close_lines().len() == closes, "{there:?} twice closed it");
        swipe(back)?;
        closed("toggle", closes).map_err(|e| format!("{back:?}: {e}"))?;
    }
    swipe(Way::Left)?;
    wait_for(TIMEOUT, || scenarios_spaces::in_front(&a, &[&h]))?;
    leave_full_screen(&a, old)?;
    finish(&s)
}

/// As wingspan's touchpad thread tells it.
fn swipe(way: Way) -> Result<(), String> {
    let window = app_window().ok_or("no wingspan window")?;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_SWIPE, WPARAM(way as usize), LPARAM(0)) }
        .map_err(|e| format!("post {way:?}: {e}"))
}

/// `Win+Ctrl+→` in the open overview to a space whose full screen is minimized: it comes back, the overview stays open and the foreground where it was; after `Esc` the full screen has it.
pub fn keys_inside_overview_to_a_minimized_full_screen(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let h = TestWindow::open("e2e inside home");
    let a = TestWindow::open("e2e inside A");
    let old = a.frame();
    let (device, home, of_a) = home_and_full(&h, &a)?;
    a.minimize();
    wait_for(TIMEOUT, || {
        ensure!(a.is_minimized(), "set-up: A is not minimized");
        scenarios_spaces::shows(&device, home).map_err(|e| format!("set-up: {e}"))
    })?;
    park(a.work_area());
    open_overview()?;
    let front = foreground();
    let closes = close_lines().len();
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    let inside = wait_for(TIMEOUT, || {
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        scenarios_spaces::shows(&device, of_a)?;
        ensure!(!a.is_minimized(), "A is still minimized");
        Ok(())
    })
    .and_then(|()| front_kept(front, closes));
    let closed = inside.and_then(|()| close_with_esc());
    if !overview_windows(CARDS_CLASS).is_empty() {
        chord(&[VK_ESCAPE]);
    }
    closed?;
    nothing_held()?;
    wait_for(TIMEOUT, || scenarios_spaces::in_front(&a, &[&h]))
        .map_err(|e| format!("after Esc: {e}"))?;
    leave_full_screen(&a, old)?;
    finish(&s)
}

/// A window on a space not shown closes while the overview is open: it leaves that space's preview, and no card has it.
pub fn overview_sees_spaces_changed(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let mut c = coloured(
        "e2e real gone c",
        AMBER,
        POINT {
            x: work1.left + wide / 2,
            y: work1.top + tall / 4,
        },
        (wide / 4, tall / 4),
    )?;
    let (h, a, _b, old) = a_full_screen(work1)?;
    park(work2);
    open_overview()?;
    let bar = bar_is(&d1, "Desktop holding H and C", |b| {
        b.holds(0, h.hwnd()) && b.holds(0, c.hwnd())
    })?;
    ensure!(bar.shown == 1, "set-up: A's space is not shown: {bar:?}");
    let gone = c.hwnd();
    let closes = close_lines().len();
    c.close();
    bar_is(&d1, "Desktop without C", |b| {
        b.holds(0, h.hwnd()) && !b.holds(0, gone)
    })?;
    for device in [&d1, &d2] {
        let cards = overview_cards_now(device)?;
        ensure!(
            cards.iter().all(|card| card.0 != gone),
            "{device} still lays out the closed C: {cards:?}"
        );
    }
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    leave_full_screen(&a, old)?;
    finish(&s)
}

/// Two windows side by side on `work`, A (pink) left and B (teal) right, B opened first so A is in front.
fn a_and_b(work: RECT, name: &str) -> Result<(TestWindow, TestWindow), String> {
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    let size = (wide * 3 / 10, tall / 3);
    let at = |quarter: i32| POINT {
        x: work.left + wide * quarter / 4,
        y: work.top + tall / 2,
    };
    let b = coloured(&format!("e2e {name} b"), TEAL, at(3), size)?;
    let a = coloured(&format!("e2e {name} a"), PINK, at(1), size)?;
    Ok((a, b))
}

/// With `device`'s bar expanded and its "+" clicked, `w`'s card dragged onto the new Desktop 2's preview: the bar then has `w` there, and the move was asked. The foreground right after the open.
fn drag_to_new_desktop(device: &str, work: RECT, w: &TestWindow) -> Result<HWND, String> {
    open_expanded(device, work)?;
    let front = foreground();
    let bar = add_desktop(device)?;
    let preview = *bar
        .previews
        .get(1)
        .ok_or_else(|| format!("{device}'s bar has no Desktop 2: {bar:?}"))?;
    park(work);
    bar_is(device, "collapsed", |b| !b.expanded)?;
    let card = card_now(device, w)?;
    let up = strip_above(work, centre(card));
    let opened = || bar_is(device, "expanded under the drag", |b| b.expanded).map(|_| ());
    drag_via(centre(card), up, opened, centre(preview), || Ok(()))?;
    bar_is(device, "Desktop 2 holding the dragged window", |b| {
        b.holds(1, w.hwnd()) && !b.holds(0, w.hwnd())
    })?;
    asked_ok(&format!(
        "overview: ask move hwnd={} screen={device} space=1",
        hex(w.hwnd())
    ))?;
    Ok(front)
}

/// `Win+Ctrl+→` while a window is dragged by its title bar: it stays under the pointer and is on the next space.
pub fn keys_take_a_held_window_along(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (a, b) = a_and_b(work1, "held")?;
    let mut stays = TestWindow::open("e2e held stays");
    drag_to_new_desktop(&d1, work1, &b)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(b.hwnd()), "set-up: B is not cloaked");
        ensure!(!is_cloaked(a.hwnd()), "set-up: A is cloaked");
        Ok(())
    })?;
    let from = a.caption_point();
    let at = |dx: i32, dy: i32| POINT {
        x: from.x + dx,
        y: from.y + dy,
    };
    let along = || {
        ensure!(!is_cloaked(a.hwnd()), "A, held, is cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B's space is not shown");
        ensure!(
            hidden_by_shell(stays.hwnd()),
            "the window left behind is still shown"
        );
        Ok(())
    };
    let before = a.rect();
    drag_via(
        from,
        at(40, 40),
        || {
            ensure!(a.in_move_loop(), "set-up: A is not being dragged");
            chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
            wait_for(TIMEOUT, along)
        },
        at(80, 60),
        along,
    )?;
    wait_for(TIMEOUT, || {
        let (now, want) = (a.rect(), (before.left + 80, before.top + 60));
        ensure!(
            now.left.abs_diff(want.0) <= 2 && now.top.abs_diff(want.1) <= 2,
            "A did not go on with the pointer: it is at {now:?}, want its corner at {want:?}"
        );
        Ok(())
    })?;
    holds(OBSERVE, along).map_err(|e| format!("let go: {e}"))?;
    stays.close();
    finish(&s)
}

/// `Win+Ctrl+→` while a dialog of A's is dragged by its title bar: A goes along with it, the window left behind is hidden.
pub fn keys_take_a_held_dialogs_owner_along(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (a, b) = a_and_b(work1, "held family")?;
    let mut stays = TestWindow::open("e2e held family stays");
    drag_to_new_desktop(&d1, work1, &b)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(b.hwnd()), "set-up: B is not cloaked");
        ensure!(!is_cloaked(a.hwnd()), "set-up: A is cloaked");
        Ok(())
    })?;
    let owner = format!("{:#x}", a.hwnd().0 as usize);
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let frame = frame_arg(RECT {
        left: work1.left + wide / 3,
        top: work1.top + tall / 6,
        right: work1.left + wide * 2 / 3,
        bottom: work1.top + tall / 2,
    });
    let mut d = TestWindow::open_helper(
        "e2e held family dialog",
        &Helper {
            flags: &["--owned-by", &owner, "--frame", &frame],
            ..Helper::default()
        },
    );
    let from = d.caption_point();
    let at = |dx: i32, dy: i32| POINT {
        x: from.x + dx,
        y: from.y + dy,
    };
    let along = || {
        ensure!(!is_cloaked(d.hwnd()), "the held dialog is cloaked");
        ensure!(!is_cloaked(a.hwnd()), "its owner A is cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B's space is not shown");
        ensure!(
            hidden_by_shell(stays.hwnd()),
            "the window left behind is still shown"
        );
        Ok(())
    };
    drag_via(
        from,
        at(40, 40),
        || {
            ensure!(d.in_move_loop(), "set-up: the dialog is not being dragged");
            chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
            wait_for(TIMEOUT, along)
        },
        at(80, 60),
        along,
    )?;
    holds(OBSERVE, along).map_err(|e| format!("let go: {e}"))?;
    let taken = format!("keys: {} taken along to space=", log_id(&d));
    let with = format!(" with its owner {}", log_id(&a));
    let lines = log_lines();
    ensure!(
        lines
            .iter()
            .any(|l| l.starts_with(&taken) && l.ends_with(&with)),
        "no `{taken}<n>{with}` line: {:?}",
        lines
            .iter()
            .filter(|l| l.starts_with("keys: "))
            .collect::<Vec<_>>()
    );
    d.close();
    stays.close();
    finish(&s)
}

/// For `OBSERVE`: the overview stays open, the foreground stays `front`, and `spaces` keeps holding it (S18).
fn front_kept(front: HWND, closes: usize) -> Result<(), String> {
    holds(OBSERVE, || {
        let lines = close_lines();
        ensure!(lines.len() == closes, "the overview closed: {lines:?}");
        ensure!(
            foreground() == front,
            "the foreground moved to {}, from {}",
            foreground_text(),
            hex(front)
        );
        held()
    })
}

/// After a close, `moved` gone hidden: the foreground goes to `front`, the shown space's front window, within `TIMEOUT`.
fn focus_left(moved: &TestWindow, front: &TestWindow) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let now = foreground();
        ensure!(
            now != moved.hwnd(),
            "the hidden {} still has the foreground",
            hex(moved.hwnd())
        );
        ensure!(
            now == front.hwnd(),
            "{} has the foreground, not {}, the shown space's front window",
            foreground_text(),
            hex(front.hwnd())
        );
        Ok(())
    })
}

/// "+", A dragged onto Desktop 2, `Esc`: A is cloaked and B shown; Desktop 2 clicked later shows A where it was and hides B.
pub fn card_drag_to_desktop_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (a, mut b) = a_and_b(work1, "real move")?;
    let a_rect = a.rect();
    let closes = close_lines().len();
    let front = drag_to_new_desktop(&d1, work1, &a)?;
    shoot("dropped");
    front_kept(front, closes)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A on Desktop 2 is not cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B on Desktop 1 is cloaked");
        Ok(())
    })?;
    focus_left(&a, &b)?;
    let bar = open_expanded(&d1, work1)?;
    ensure!(
        bar.labels == ["Desktop 1", "Desktop 2"] && bar.shown == 0 && bar.previews.len() == 2,
        "set-up: {d1}'s bar {bar:?}"
    );
    let closes = close_lines().len();
    click_at(centre(bar.previews[1]));
    closed("preview", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a.hwnd()), "A on Desktop 2 is still cloaked");
        ensure!(hidden_by_shell(b.hwnd()), "B on Desktop 1 is not cloaked");
        Ok(())
    })?;
    shows(a.client_middle(), PINK, "A, on Desktop 2")?;
    shoot("desktop-2");
    let now = a.rect();
    ensure!(now == a_rect, "A moved to {now:?} from {a_rect:?}");
    asked_ok(&format!("overview: ask show screen={d1} space=1"))?;
    b.close();
    finish(&s)
}

/// Windows says Tab is up; one left held down is let go.
fn tab_not_held() -> Result<(), String> {
    // SAFETY: plain query; the high bit means "down now".
    let down = unsafe { GetAsyncKeyState(i32::from(VK_TAB.0)) } < 0;
    if down {
        send(&[key(VK_TAB, true)], "Tab up");
    }
    ensure!(!down, "left held down: Tab");
    Ok(())
}

/// A (in front) and B on `work1`; A goes to a new Desktop 2 and Esc closes: B has the foreground and the hidden A is second in Alt+Tab's order; then Win+Tab opens the overview. A and B, and the close lines so far.
fn hidden_second_then_open(
    d1: &str,
    work1: RECT,
    name: &str,
) -> Result<(TestWindow, TestWindow, usize), String> {
    let (a, b) = a_and_b(work1, name)?;
    drag_to_new_desktop(d1, work1, &a)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(
            hidden_by_shell(a.hwnd()),
            "set-up: A on Desktop 2 is not cloaked"
        );
        ensure!(!is_cloaked(b.hwnd()), "set-up: B on Desktop 1 is cloaked");
        Ok(())
    })?;
    focus_left(&a, &b).map_err(|e| format!("set-up: {e}"))?;
    park(work1);
    open_overview()?;
    Ok((a, b, close_lines().len()))
}

/// After the close by Alt+Tab: its pick A has the foreground and shows, no key is held, and `d1` shows A's Desktop 2, B hidden (waits on M8's follow).
fn went_to_hidden_space(d1: &str, a: &TestWindow, b: &TestWindow) -> Result<(), String> {
    let picked = wait_for(TIMEOUT, || {
        ensure!(
            foreground() == a.hwnd(),
            "Alt+Tab's pick A {} does not have the foreground: {}",
            hex(a.hwnd()),
            foreground_text()
        );
        ensure!(!is_cloaked(a.hwnd()), "A is still cloaked");
        Ok(())
    });
    // A key left held explains a missing pick, so it is told first.
    nothing_held()
        .and_then(|()| tab_not_held())
        .map_err(|e| format!("after Alt+Tab: {e}"))?;
    picked?;
    wait_for(TIMEOUT, || {
        ensure!(
            hidden_by_shell(b.hwnd()),
            "B on Desktop 1 is not cloaked: {d1} does not show A's Desktop 2 (waits on M8's follow)"
        );
        Ok(())
    })
}

/// Alt+Tab in the open overview is Windows' switcher's (R102): closed by=alt-tab, the hold let go, and its pick A, on a hidden Desktop 2, has the foreground with that space shown; no key stays held. The space switch waits on M8's follow.
pub fn alt_tab_inside_overview_goes_to_hidden_space(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (a, mut b, closes) = hidden_second_then_open(&d1, work1, "real alt tab")?;
    // One batch: Tab's and Alt's ups reach the hook before the keys it hands over.
    chord(&[VK_MENU, VK_TAB]);
    closed("alt-tab", closes)?;
    went_to_hidden_space(&d1, &a, &b)?;
    b.close();
    finish(&s)
}

/// Between a hand's key presses.
const KEY_GAP: Duration = Duration::from_millis(50);

/// The same, as a hand types it: Alt held while Tab goes down and up, each its own send; closed with Alt still down and Windows' switcher up; then Alt let go picks A.
pub fn alt_tab_held_inside_overview(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (a, mut b, closes) = hidden_second_then_open(&d1, work1, "real alt held")?;
    send(&[key(VK_MENU, false)], "Alt down");
    thread::sleep(KEY_GAP);
    send(&[key(VK_TAB, false)], "Tab down");
    thread::sleep(KEY_GAP);
    send(&[key(VK_TAB, true)], "Tab up");
    let shut = closed("alt-tab", closes);
    send(&[key(VK_MENU, true)], "Alt up");
    shut?;
    went_to_hidden_space(&d1, &a, &b)?;
    b.close();
    finish(&s)
}

/// Shown dialog-class top-level windows not wingspan's: the Run dialog is one, whatever its title in this language.
fn shown_dialogs() -> Vec<HWND> {
    overview_windows(w!("#32770"))
        .into_iter()
        .map(|(hwnd, _)| hwnd)
        .filter(|&hwnd| {
            is_window_visible(hwnd)
                && !exe_name(window_pid(hwnd)).eq_ignore_ascii_case("wingspan.exe")
        })
        .collect()
}

/// Windows' own Win shortcuts reach it over the open overview, as over Task View: Win+R opens Run, and the overview closes as Run takes the foreground (R113).
pub fn win_key_shortcuts_reach_windows_inside_overview(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e overview win shortcut");
    ensure!(
        wait_until(TIMEOUT, || foreground() == w.hwnd()),
        "set-up: {} has the foreground, not the driver's window",
        foreground_text()
    );
    open_overview()?;
    ensure!(
        !said_keys_by_focus(),
        "set-up: the overview took the keys by focus, so the hook's way goes untested"
    );
    let (before, closes) = (shown_dialogs(), close_lines().len());
    chord(&[VK_LWIN, VIRTUAL_KEY(u16::from(b'R'))]);
    let new = || -> Vec<HWND> {
        shown_dialogs()
            .into_iter()
            .filter(|h| !before.contains(h))
            .collect()
    };
    let run = wait_for(TIMEOUT, || {
        let run = new().first().copied();
        run.ok_or_else(|| {
            format!(
                "Win+R opened no Run dialog; {} has the foreground",
                foreground_text()
            )
        })
    });
    let shut = run.and_then(|run| {
        // SAFETY: plain query.
        let owner = unsafe { GetWindow(run, GW_OWNER) }.unwrap_or_default();
        note(format!(
            "Run: {} {:?}, owner {}",
            describe(run),
            window_title(run),
            describe(owner)
        ));
        wait_for(WATCHDOG, || {
            let lines = close_lines();
            let new = lines.get(closes..).unwrap_or_default();
            ensure!(new.len() == 1, "new close lines {new:?}, want one");
            no_overview_windows()?;
            released()
        })
    });
    let held = nothing_held();
    for run in new() {
        // SAFETY: posting to a window; a stale handle just fails.
        let _ = unsafe { PostMessageW(run, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    let gone = wait_until(TIMEOUT, || new().is_empty());
    shut?;
    held?;
    ensure!(gone, "the Run dialog did not close at WM_CLOSE");
    finish(&s)
}

/// Where `spaces` puts a window moved across screens: shifted by the work areas' offset, clamped into `to` at its size, a larger one cut to it (R101).
pub fn card_drag_cut_to_other_screen(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let mut a = TestWindow::open("e2e drag cut a");
    a.paint(PINK);
    let (wide, tall) = (work2.right - work2.left, work2.bottom - work2.top);
    a.place(work1.left + 40, work1.top + 30, wide + 100, tall + 60);
    let was = size_of_rect(a.frame());
    ensure!(
        was.0 > wide && was.1 > tall,
        "set-up: A's frame is {was:?}, want it larger than {wide}x{tall}"
    );
    park(work1);
    open_overview()?;
    let card = card_now(&d1, &a)?;
    let onto = centre(work2);
    drag_holding(centre(card), onto, || {
        shows(beside(onto), PINK, &format!("the dragged card on {d2}"))
    })?;
    wait_for(TIMEOUT, || {
        let now = a.frame();
        ensure!(
            near_by(now, work2, 1),
            "A's frame is {now:?}, want {d2}'s work area {work2:?}"
        );
        Ok(())
    })?;
    asked_ok(&format!(
        "overview: ask move hwnd={} screen={d2} space=0",
        hex(a.hwnd())
    ))?;
    close_with_esc()?;
    a.close();
    finish(&s)
}

fn moved_across(rect: RECT, from: RECT, to: RECT) -> RECT {
    let (wide, tall) = (rect.right - rect.left, rect.bottom - rect.top);
    let left = (rect.left + to.left - from.left)
        .min(to.right - wide)
        .max(to.left);
    let top = (rect.top + to.top - from.top)
        .min(to.bottom - tall)
        .max(to.top);
    RECT {
        left,
        top,
        right: left + wide,
        bottom: top + tall,
    }
}

/// The left screen given a Desktop 2, then A dragged onto its windows area: in its work area at the same relative place, shown, on its shown space; `Win+Ctrl+→` there then hides A with C, DISPLAY1's B never touched.
pub fn card_drag_to_other_screen_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, work2)) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    // The driver's windows: C first, so A ends in front.
    let (mut c, _) = open_on_left_screen("e2e real screen c")?;
    c.paint(AMBER);
    shows(c.client_middle(), AMBER, "set-up: C")?;
    let (mut a, b) = a_and_b(work1, "real screen")?;
    let want = moved_across(a.rect(), work1, work2);
    let closes = close_lines().len();
    open_expanded(&d2, work2)?;
    let front = foreground();
    add_desktop(&d2)?;
    park(work1);
    bar_is(&d2, "collapsed, Desktop 1 shown", |b| {
        !b.expanded && b.labels.len() == 2 && b.shown == 0
    })?;
    let card = card_now(&d1, &a)?;
    let onto = centre(work2);
    drag_holding(centre(card), onto, || {
        shows(beside(onto), PINK, &format!("the dragged card on {d2}"))
    })?;
    wait_for(TIMEOUT, || {
        let now = a.rect();
        ensure!(
            inside(now, work2) && near_by(now, want, 1),
            "A is at {now:?}, want {want:?} in {d2}'s work area {work2:?}"
        );
        ensure!(!is_cloaked(a.hwnd()), "A is cloaked");
        Ok(())
    })?;
    bar_is(&d2, "its shown space holding A and C", |b| {
        b.holds(b.shown, a.hwnd()) && b.holds(b.shown, c.hwnd())
    })?;
    bar_is(&d1, "without A", |b| {
        b.windows
            .iter()
            .flatten()
            .all(|&h| h != a.hwnd().0 as usize)
    })?;
    asked_ok(&format!(
        "overview: ask move hwnd={} screen={d2} space=0",
        hex(a.hwnd())
    ))?;
    shoot("dropped");
    front_kept(front, closes)?;
    close_with_esc()?;
    park(work2);
    let b_rect = b.rect();
    let watched = Watched::start(&b);
    chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]);
    let switched = wait_for(TIMEOUT, || {
        ensure!(
            hidden_by_shell(a.hwnd()),
            "after Win+Ctrl+Right on {d2}, A is not cloaked with its Desktop 1"
        );
        ensure!(
            hidden_by_shell(c.hwnd()),
            "after Win+Ctrl+Right on {d2}, C is not cloaked with its Desktop 1"
        );
        Ok(())
    });
    shoot("switched");
    let b_alone = watched.untouched(b_rect).map_err(|e| format!("B: {e}"));
    switched?;
    b_alone?;
    nothing_held()?;
    a.close();
    c.close();
    finish(&s)
}

/// `w`'s card dragged onto `device`'s "+". The foreground right before the drag.
fn drag_to_plus(device: &str, work: RECT, w: &TestWindow) -> Result<HWND, String> {
    let first = open_expanded(device, work)?;
    let plus = first
        .plus
        .ok_or_else(|| format!("{device}'s bar has no +: {first:?}"))?;
    park(work);
    bar_is(device, "collapsed", |b| !b.expanded)?;
    let card = card_now(device, w)?;
    let front = foreground();
    let up = strip_above(work, centre(card));
    let opened = || bar_is(device, "expanded under the drag", |b| b.expanded).map(|_| ());
    drag_via(centre(card), up, opened, centre(plus), || Ok(()))?;
    Ok(front)
}

/// The card of a window A owns, dropped on another desktop of their screen, takes A along, as on a Mac.
pub fn owned_card_drag_takes_its_owner(ctx: &Ctx) -> Result<(), String> {
    owned_card_drag(ctx, false)
}

/// The same, dropped on "+".
pub fn owned_card_drag_to_plus_takes_its_owner(ctx: &Ctx) -> Result<(), String> {
    owned_card_drag(ctx, true)
}

fn owned_card_drag(ctx: &Ctx, plus: bool) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut a, b) = a_and_b(work1, "owned card")?;
    let owner = format!("{:#x}", a.hwnd().0 as usize);
    let mut d = TestWindow::open_helper(
        "e2e owned card d",
        &Helper {
            flags: &["--owned-by", &owner, "--no-activate"],
            no_activate: true,
            ..Helper::default()
        },
    );
    // Only such an owned window has a card of its own.
    // SAFETY: an extended style of this test's own window.
    unsafe {
        let ex = GetWindowLongW(d.hwnd(), GWL_EXSTYLE);
        SetWindowLongW(d.hwnd(), GWL_EXSTYLE, ex | WS_EX_APPWINDOW.0 as i32);
    }
    let closes = close_lines().len();
    let front = if plus {
        drag_to_plus(&d1, work1, &d)?
    } else {
        drag_to_new_desktop(&d1, work1, &d)?
    };
    bar_is(&d1, "Desktop 1 holding B, Desktop 2 the family", |bar| {
        bar.labels == ["Desktop 1", "Desktop 2"]
            && bar.holds(0, b.hwnd())
            && [&a, &d]
                .iter()
                .all(|w| bar.holds(1, w.hwnd()) && !bar.holds(0, w.hwnd()))
    })?;
    if plus {
        let hwnd = hex(d.hwnd());
        asked_ok(&format!("overview: ask new-space screen={d1} with={hwnd}"))?;
    }
    shoot("dropped");
    front_kept(front, closes)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A on Desktop 2 is not cloaked");
        ensure!(hidden_by_shell(d.hwnd()), "its window is not cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B on Desktop 1 is cloaked");
        Ok(())
    })?;
    focus_left(&a, &b)?;
    d.close();
    a.close();
    finish(&s)
}

/// A dropped on "+": a new Desktop 2 holds A, the foreground stays put while open, and A is cloaked after the close; B stays shown.
pub fn card_drag_to_plus_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut a, b) = a_and_b(work1, "real plus")?;
    let closes = close_lines().len();
    let front = drag_to_plus(&d1, work1, &a)?;
    bar_is(
        &d1,
        "Desktop 1 holding B, a new Desktop 2 holding A",
        |bar| {
            bar.labels == ["Desktop 1", "Desktop 2"]
                && bar.shown == 0
                && bar.holds(0, b.hwnd())
                && bar.holds(1, a.hwnd())
                && !bar.holds(0, a.hwnd())
        },
    )?;
    asked_ok(&format!(
        "overview: ask new-space screen={d1} with={}",
        hex(a.hwnd())
    ))?;
    shoot("dropped");
    front_kept(front, closes)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "A on Desktop 2 is not cloaked");
        ensure!(!is_cloaked(b.hwnd()), "B on Desktop 1 is cloaked");
        Ok(())
    })?;
    focus_left(&a, &b)?;
    shows(b.client_middle(), TEAL, "B, on Desktop 1")?;
    a.close();
    finish(&s)
}

/// A1 on Desktop 1, A2 moved to a new Desktop 2 (cloaked), A1 in front: App windows shows both; `Return` on A2 shows Desktop 2 and gives A2 the foreground.
pub fn app_windows_other_space_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (mut a1, a2) = a_and_b(work1, "real apps")?;
    drag_to_new_desktop(&d1, work1, &a2)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a2.hwnd()), "set-up: A2 is not cloaked");
        ensure!(!is_cloaked(a1.hwnd()), "set-up: A1 is cloaked");
        Ok(())
    })?;
    if foreground() != a1.hwnd() {
        a1.activate();
    }
    in_front(&a1)?;
    park(work1);
    let ours = open_app_windows(&own_app()?)?;
    ensure!(
        ours,
        "the keys do not reach the overview ({} has the foreground)",
        foreground_text()
    );
    let cards = wait_for(TIMEOUT, || only_cards(&[&a1, &a2]))?;
    let c1 = card_of(&cards, &a1).ok_or("A1 has no card")?;
    let c2 = card_of(&cards, &a2).ok_or("A2 has no card")?;
    ensure!(
        c1.right <= c2.left,
        "set-up: A1's card {c1:?} is not left of A2's {c2:?}"
    );
    press_for_overview(VK_RIGHT, "Right")?;
    selected_is(&a1)?;
    press_for_overview(VK_RIGHT, "Right")?;
    selected_is(&a2)?;
    shoot("selected");
    let closes = close_lines().len();
    press_for_overview(VK_RETURN, "Return")?;
    closed("card", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(a2.hwnd()), "A2 is still cloaked");
        ensure!(
            hidden_by_shell(a1.hwnd()),
            "A1 is not cloaked: {d1} does not show Desktop 2"
        );
        ensure!(
            foreground() == a2.hwnd(),
            "{} has the foreground, not A2 {}",
            foreground_text(),
            hex(a2.hwnd())
        );
        Ok(())
    })?;
    asked_ok(&format!(
        "overview: ask activate hwnd={} screen={d1} space=1",
        hex(a2.hwnd())
    ))?;
    shoot("picked");
    a1.close();
    finish(&s)
}

/// A moved to a new Desktop 2, then quit: every test window is shown, each where it was (M8's quit, after M10's moves).
pub fn quit_after_moves_shows_everything_real(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let app = App::start(&ctx.app);
    let s = Start::now();
    let (c, _) = open_on_left_screen("e2e real quit c")?;
    let (a, b) = a_and_b(work1, "real quit")?;
    drag_to_new_desktop(&d1, work1, &a)?;
    close_with_esc()?;
    wait_for(TIMEOUT, || {
        ensure!(hidden_by_shell(a.hwnd()), "set-up: A is not cloaked");
        Ok(())
    })?;
    let all = [&a, &b, &c];
    let before = rects(&all);
    let took = app.quit();
    note(format!(
        "wingspan ended {} ms after WM_CLOSE",
        took.as_millis()
    ));
    wait_for(TIMEOUT, || {
        for w in all {
            ensure!(!is_cloaked(w.hwnd()), "{} is still cloaked", hex(w.hwnd()));
        }
        Ok(())
    })?;
    unchanged(&all, &before)?;
    let shown = show_all_line("quit")?;
    note(shown);
    finish(&s)
}

/// `overview: frames hwnd=<0x…> at=<l,t,r,b;…>`: the window, and each rect its card was drawn at relative to its work area.
fn frames_of(line: &str) -> Option<(String, Vec<Rect>)> {
    let rest = line.strip_prefix("overview: frames hwnd=")?;
    let (hwnd, at) = rest.split_once(" at=")?;
    let rects = at.split(';').map(|r| rect(r).map(to_rect));
    Some((hwnd.to_owned(), rects.collect::<Option<Vec<_>>>()?))
}

/// The frames lines since the last line that starts with `prefix`, oldest first.
fn frames_after(prefix: &str) -> Vec<(String, Vec<Rect>)> {
    let lines = log_lines();
    let from = lines.iter().rposition(|l| l.starts_with(prefix));
    let since = lines.get(from.map_or(lines.len(), |i| i + 1)..);
    since
        .unwrap_or_default()
        .iter()
        .filter_map(|l| frames_of(l))
        .collect()
}

/// The first frames line since the last line that starts with `prefix`, within `TIMEOUT`.
fn first_frames(prefix: &str) -> Result<(String, Vec<Rect>), String> {
    wait_for(TIMEOUT, || {
        let first = frames_after(prefix).into_iter().next();
        first.ok_or_else(|| {
            format!(
                "no frames line since `{prefix}`; log tail: {:?}",
                log_tail(8)
            )
        })
    })
}

/// `r` relative to `work`, as the frames lines give it.
fn rel(r: RECT, work: RECT) -> Rect {
    to_rect(r).relative_to(to_rect(work))
}

fn within_one(a: Rect, b: Rect) -> bool {
    let edges = |r: Rect| [r.left, r.top, r.right, r.bottom];
    edges(a)
        .iter()
        .zip(edges(b))
        .all(|(x, y)| x.abs_diff(y) <= 1)
}

/// `frames` are of `w`'s card: at least three, one of them on the way, from about `from` to about `to`, each edge only ever going one way.
fn flew(
    w: &TestWindow,
    frames: &(String, Vec<Rect>),
    from: Rect,
    to: Rect,
    what: &str,
) -> Result<(), String> {
    let (hwnd, rects) = frames;
    let effects = wingspan::anim::windows_animates().effects;
    ensure!(
        *hwnd == hex(w.hwnd()),
        "the {what}'s frames are of {hwnd}, not {}",
        hex(w.hwnd())
    );
    ensure!(
        rects.len() >= 3,
        "the {what} drew {} frames {rects:?}; Windows' animation effects are on: {effects}",
        rects.len()
    );
    let (Some(&first), Some(&last)) = (rects.first(), rects.last()) else {
        return Err(format!("the {what} drew no frames"));
    };
    ensure!(
        within_one(first, from),
        "the {what} began at {first:?}, not {from:?}"
    );
    ensure!(
        within_one(last, to),
        "the {what} ended at {last:?}, not {to:?}"
    );
    ensure!(
        monotonic(rects, first, last),
        "the {what}'s edges went back and forth: {rects:?}"
    );
    // The first rect may be drawn twice (into the hidden windows, then the first frame shown): one between proves the flight.
    ensure!(
        rects.iter().any(|&r| r != first && r != last),
        "the {what} drew no frame between {first:?} and {last:?}: {rects:?}; Windows' animation effects are on: {effects}"
    );
    Ok(())
}

/// Set-up: a frames line is of the first screen's first card, so A must be the only one to have one.
fn a_alone(d1: &str, d2: &str, a: &TestWindow) -> Result<(), String> {
    let left = overview_cards_now(d2)?;
    ensure!(
        left.is_empty(),
        "set-up: the left screen lays out cards: {left:?}"
    );
    let cards = overview_cards_now(d1)?;
    ensure!(
        cards.first().map(|c| c.0) == Some(a.hwnd()),
        "set-up: A {} is not {d1}'s first card: {cards:?}",
        hex(a.hwnd())
    );
    Ok(())
}

/// The settings file for `animation`, the rest as every scenario has them.
fn animated(animation: Animation) -> String {
    wingspan::settings::render(&Settings {
        animation,
        ..defaults()
    })
}

/// Low and to the left of `work`'s middle, smaller than its card would be: its card moves every edge.
fn off_centre(title: &str, work: RECT) -> Result<TestWindow, String> {
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    let at = POINT {
        x: work.left + wide / 4,
        y: work.top + tall * 2 / 3,
    };
    coloured(title, 0xFF00FF, at, (420, 300))
}

/// With `animation = mac` the card flies from its window to its place as the overview opens, and back as Esc closes it.
pub fn overview_flies_in_and_out(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, _)) = two_screens()?;
    let _app = App::start_with(&ctx.app, Some(&animated(Animation::Mac)));
    let s = Start::now();
    let a = off_centre("e2e flies a", work1)?;
    let frame = rel(a.frame(), work1);
    park(work1);
    open_overview()?;
    let card = rel(card_now(&d1, &a)?, work1);
    a_alone(&d1, &d2, &a)?;
    // Its frames line comes once the open's animation has ended.
    let opened = first_frames("overview: open ")?;
    flew(&a, &opened, frame, card, "open")?;
    ensure!(
        opened.1.last() == Some(&card),
        "the open ended at {:?}, not on the card {card:?}",
        opened.1.last()
    );
    close_with_esc()?;
    let closed = first_frames("overview: close by=")?;
    flew(&a, &closed, card, frame, "close")?;
    ensure!(
        closed.1.first() == Some(&card),
        "the close began at {:?}, not on the card {card:?}",
        closed.1.first()
    );
    finish(&s)
}

/// The rows a screen shows from here on, frame by frame.
struct Rows {
    stop: Arc<AtomicBool>,
    seen: JoinHandle<Result<Vec<Vec<u32>>, String>>,
}

impl Rows {
    /// Row `y` of the screen at `monitor`; returns once it is looking.
    fn start(monitor: RECT, y: i32) -> Rows {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let (ready, looking) = mpsc::channel();
        let seen = thread::spawn(move || {
            let frames = Frames::of(monitor, y).map_err(|e| format!("set-up: no frames: {e}"))?;
            let mut rows = Vec::new();
            let _ = ready.send(());
            while !stopping.load(Ordering::Relaxed) {
                rows.extend(frames.next(4).map_err(|e| format!("frames: {e}"))?);
            }
            Ok(rows)
        });
        // An error: it could not start, and says why at the stop.
        let _ = looking.recv();
        Rows { stop, seen }
    }

    fn stop(self) -> Result<Vec<Vec<u32>>, String> {
        self.stop.store(true, Ordering::Relaxed);
        let panicked = |_| Err("the frame reader panicked".to_owned());
        self.seen.join().unwrap_or_else(panicked)
    }
}

/// With `animation = mac` nothing but the windows moves: in every frame of the open and the close a pixel is the desktop as it was, the wallpaper, or the window's own colour, never one through the other.
pub fn overview_moves_only_the_windows(ctx: &Ctx) -> Result<(), String> {
    /// The scaled card's two soft edges, and bare wallpaper where the window's shadow was and its card will be.
    const EDGES: usize = 48;
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start_with(&ctx.app, Some(&animated(Animation::Mac)));
    let s = Start::now();
    let a = off_centre("e2e only windows a", work1)?;
    let own = 0xFF00FF;
    park(work1);
    // The pointer has left it, and nothing else changes.
    thread::sleep(OBSERVE);
    for round in 1..=3 {
        let rows = Rows::start(a.monitor(), a.client_middle().y);
        let opened = open_overview().and_then(|_| card_now(&d1, &a));
        // The open's last picture, then the close's.
        thread::sleep(OBSERVE);
        let still = rows.stop()?;
        opened?;
        let rows = Rows::start(a.monitor(), a.client_middle().y);
        close_with_esc()?;
        thread::sleep(OBSERVE);
        let left = rows.stop()?;
        let (Some(open), Some(desk)) = (still.last(), left.last()) else {
            return Err(format!("round {round}: set-up: no frames"));
        };
        for (what, rows) in [("open", &still), ("close", &left)] {
            // Each odd pixel's place and colour.
            let mixed = |row: &Vec<u32>| -> Vec<String> {
                let ends = open.iter().zip(desk);
                let odd = row.iter().zip(ends).enumerate();
                odd.filter(|(_, (p, (o, d)))| ![**o, **d, own].iter().any(|&c| near(**p, c)))
                    .map(|(x, (p, _))| format!("{x}:{p:06x}"))
                    .collect()
            };
            let odd: Vec<(usize, Vec<String>)> = rows
                .iter()
                .map(mixed)
                .enumerate()
                .filter(|(_, odd)| odd.len() > EDGES)
                .collect();
            let first = odd.first().map(|(n, odd)| {
                let some: Vec<&String> = odd.iter().take(40).collect();
                format!("frame {n}, {} pixels: {some:?}", odd.len())
            });
            ensure!(
                odd.is_empty(),
                "round {round}, {what}: {} of {} frames show something that is neither the desktop, the wallpaper nor the window; {first:?}",
                odd.len(),
                rows.len()
            );
        }
        note(format!(
            "round {round}: {} and {} frames",
            still.len(),
            left.len()
        ));
    }
    finish(&s)
}

/// With `animation = mac` a click on another space in the bar slides the screen there: the shown space's card goes one screen's width aside as the other space comes in from the other side.
pub fn overview_click_slides_to_the_space(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, _)) = two_screens()?;
    let _app = App::start_with(&ctx.app, Some(&animated(Animation::Mac)));
    let s = Start::now();
    let h = off_centre("e2e slides h", work1)?;
    let mut a = TestWindow::open("e2e slides a");
    go_full_screen(&a)?;
    // Home is left of A's space.
    let bar = open_expanded(&d1, work1)?;
    a_alone(&d1, &d2, &a)?;
    // The expanded bar's layout is at rest.
    thread::sleep(OBSERVE);
    let monitor = a.monitor();
    let card = rel(card_now(&d1, &a)?, monitor);
    let closes = close_lines().len();
    click_at(centre(bar.previews[0]));
    closed("preview", closes)?;
    let slid = first_frames("overview: close by=")?;
    let width = monitor.right - monitor.left;
    flew(&a, &slid, card, expose::shifted(card, width), "click")?;
    ensure!(
        slid.1
            .iter()
            .all(|r| (r.top, r.bottom) == (card.top, card.bottom)),
        "the card did not only go sideways: {slid:?}"
    );
    wait_for(TIMEOUT, || {
        ensure!(!is_cloaked(h.hwnd()), "home is still hidden");
        ensure!(hidden_by_shell(a.hwnd()), "A is not hidden");
        Ok(())
    })?;
    a.close();
    finish(&s)
}

/// With `animation = off` the open, a new layout and the close each draw one frame.
pub fn overview_instant_when_animation_off(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), (d2, _)) = two_screens()?;
    let _app = App::start_with(&ctx.app, Some(&animated(Animation::Off)));
    let s = Start::now();
    let a = off_centre("e2e instant a", work1)?;
    let frame = rel(a.frame(), work1);
    park(work1);
    open_overview()?;
    let card = rel(card_now(&d1, &a)?, work1);
    a_alone(&d1, &d2, &a)?;
    let opened = first_frames("overview: open ")?;
    let want = (hex(a.hwnd()), vec![card]);
    ensure!(opened == want, "the open drew {opened:?}, want {want:?}");
    let collapsed = bar_is(&d1, "collapsed", |b| !b.expanded)?;
    move_to(strip_middle(work1, &collapsed)?);
    bar_is(&d1, "expanded", |b| b.expanded)?;
    let moved = rel(card_now(&d1, &a)?, work1);
    // The expanded bar takes room from the cards: A's moves, in one frame.
    if moved != card {
        let lines = wait_for(TIMEOUT, || {
            let lines = frames_after("overview: open ");
            ensure!(
                lines.len() >= 2,
                "no frames line for the expanded bar's layout: {lines:?}"
            );
            Ok(lines)
        })?;
        let want = (hex(a.hwnd()), vec![moved]);
        ensure!(
            lines.get(1) == Some(&want),
            "the expanded bar's layout drew {:?}, want {want:?}",
            lines.get(1)
        );
    }
    close_with_esc()?;
    let closed = first_frames("overview: close by=")?;
    ensure!(
        closed.0 == hex(a.hwnd()) && closed.1.len() == 1,
        "the close drew {closed:?}, want one frame of {}",
        hex(a.hwnd())
    );
    ensure!(
        closed.1.first().is_some_and(|&r| within_one(r, frame)),
        "the close's one frame {:?} is not A's frame {frame:?}",
        closed.1
    );
    let all = frames_after("overview: open ");
    ensure!(
        all.iter().all(|f| f.1.len() == 1),
        "some frames line has more than one frame: {all:?}"
    );
    finish(&s)
}

/// A window closed while the overview shows: its card goes and the others take the room.
pub fn overview_follows_a_closing_window(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let size = (wide * 3 / 10, tall / 3);
    let at = |sixths: i32| POINT {
        x: work1.left + wide * sixths / 6,
        y: work1.top + tall / 2,
    };
    let a = coloured("e2e follows close a", 0xFF00FF, at(1), size)?;
    let mut b = coloured("e2e follows close b", 0x00C0C0, at(3), size)?;
    let c = coloured("e2e follows close c", 0xC0C000, at(5), size)?;
    park(work1);
    open_overview()?;
    let before = wait_for(TIMEOUT, || {
        let cards = overview_cards_now(&d1)?;
        let all = [&a, &b, &c].iter().all(|w| card_of(&cards, w).is_some());
        ensure!(all, "set-up: not every window has a card: {cards:?}");
        Ok(cards)
    })?;
    let closes = close_lines().len();
    let gone = b.hwnd();
    b.close();
    let after = wait_for(TIMEOUT, || {
        let cards = overview_cards_now(&d1)?;
        ensure!(
            cards.iter().all(|c| c.0 != gone),
            "B's card stays: {cards:?}"
        );
        Ok(cards)
    })?;
    ensure!(
        after.len() + 1 == before.len(),
        "{} cards before B closed, {} after: {after:?}",
        before.len(),
        after.len()
    );
    for w in [&a, &c] {
        let (was, now) = (card_of(&before, w), card_of(&after, w));
        ensure!(
            now.is_some() && now != was,
            "{}'s card stayed at {was:?}: {after:?}",
            hex(w.hwnd())
        );
    }
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    finish(&s)
}

/// A window opened while the overview shows gets a card, and the overview stays open.
pub fn overview_follows_a_new_window(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = coloured("e2e follows new a", 0xFF00FF, centre(work1), (420, 300))?;
    park(work1);
    open_overview()?;
    card_now(&d1, &a)?;
    let closes = close_lines().len();
    let b = TestWindow::open_unactivated("e2e follows new b");
    let devices: Vec<String> = screens().into_iter().map(|s| s.0).collect();
    wait_for(TIMEOUT, || {
        let laid_out = |d: &String| overview_cards_now(d).is_ok_and(|c| card_of(&c, &b).is_some());
        ensure!(
            devices.iter().any(laid_out),
            "no screen lays out a card for B {}; log tail: {:?}",
            hex(b.hwnd()),
            log_tail(8)
        );
        Ok(())
    })?;
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    close_with_esc()?;
    finish(&s)
}

/// App B of the App windows scenarios: a renamed copy of the driver, which is app A.
const OTHER_APP: &str = "e2e-other.exe";

fn open_other(title: &str) -> TestWindow {
    let exe = renamed_driver(OTHER_APP);
    TestWindow::open_helper(
        title,
        &Helper {
            exe: Some(&exe),
            ..Helper::default()
        },
    )
}

/// The driver's exe file name, lowercased, as wingspan names App windows' app.
fn own_app() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("the driver's own exe: {e}"))?;
    let name = exe.file_name().map(|n| n.to_string_lossy().to_lowercase());
    name.ok_or_else(|| format!("the driver's exe {} has no file name", exe.display()))
}

/// What a switch, or an open, to App windows of `app` logs.
fn app_windows_line(app: &str, by: &str) -> String {
    let n = screens().len();
    format!("overview: open mode=app-windows app={app} by={by} screens={n}")
}

fn mission_line(by: &str) -> String {
    let n = screens().len();
    format!("overview: open mode=mission by={by} screens={n}")
}

fn last_open_line() -> String {
    let lines = log_lines();
    let open = lines
        .into_iter()
        .rfind(|l| l.starts_with("overview: open "));
    open.unwrap_or_default()
}

/// `w` has the foreground within `TIMEOUT`.
fn in_front(w: &TestWindow) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        ensure!(
            foreground() == w.hwnd(),
            "set-up: {} is not in front: {}",
            hex(w.hwnd()),
            foreground_text()
        );
        Ok(())
    })
}

/// `ours` left, a step apart, and B right, then the last of `ours` clicked to the front: no click lands on a covered window.
fn apart(work: RECT, ours: &[&TestWindow], other: &TestWindow) -> Result<(), String> {
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    let (top, width, height) = (work.top + tall / 4, wide * 3 / 8, tall / 2);
    for (step, w) in (0..).zip(ours) {
        w.place(
            work.left + wide / 16 + 24 * step,
            top + 24 * step,
            width,
            height,
        );
    }
    other.place(work.left + wide * 9 / 16, top, width, height);
    let front = ours
        .last()
        .ok_or_else(|| "set-up: no window of ours".to_owned())?;
    front.activate();
    in_front(front)
}

/// Every screen's latest cards are exactly `want`'s windows.
fn only_cards(want: &[&TestWindow]) -> Result<Vec<(HWND, RECT)>, String> {
    let mut cards = Vec::new();
    for (device, _, _) in screens() {
        cards.extend(overview_cards_now(&device)?);
    }
    let mut have: Vec<usize> = cards.iter().map(|c| c.0.0 as usize).collect();
    let mut wanted: Vec<usize> = want.iter().map(|w| w.hwnd().0 as usize).collect();
    have.sort_unstable();
    wanted.sort_unstable();
    let names: Vec<String> = want.iter().map(|w| hex(w.hwnd())).collect();
    ensure!(
        have == wanted,
        "cards {cards:?}, want only {}",
        names.join(" ")
    );
    Ok(cards)
}

/// Win+Ctrl+Down, settled as [`overview_opened`] has it: App windows of `app`.
fn open_app_windows(app: &str) -> Result<bool, String> {
    let ours = overview_opened(
        || {
            chord(&[VK_LWIN, VK_CONTROL, VK_DOWN]);
            Ok(())
        },
        true,
    )?;
    let (opened, want) = (last_open_line(), app_windows_line(app, "keys"));
    ensure!(opened == want, "opened with `{opened}`, want `{want}`");
    Ok(ours)
}

/// `press` switches the open overview: a new `open` line, `want`, in the same windows, its cards landed.
fn switched(press: impl FnOnce() -> Result<(), String>, want: &str) -> Result<(), String> {
    let cards_windows = || {
        let mut all: Vec<usize> = overview_windows(CARDS_CLASS)
            .iter()
            .map(|w| w.0.0 as usize)
            .collect();
        all.sort_unstable();
        all
    };
    let windows = cards_windows();
    let (opens, closes) = (open_count(), close_lines().len());
    press()?;
    wait_for(TIMEOUT, || {
        ensure!(
            open_count() > opens,
            "no new `overview: open` line; log tail: {:?}",
            log_tail(8)
        );
        let opened = last_open_line();
        ensure!(opened == want, "switched with `{opened}`, want `{want}`");
        Ok(())
    })?;
    wait_for(TIMEOUT, open_landed)?;
    let now = cards_windows();
    ensure!(
        now == windows,
        "the cards windows {now:?} are not the ones before the switch {windows:?}"
    );
    let lines = close_lines();
    ensure!(lines.len() == closes, "the overview closed: {lines:?}");
    Ok(())
}

/// A chord for [`switched`].
fn keys(vks: &'static [VIRTUAL_KEY]) -> impl FnOnce() -> Result<(), String> {
    move || {
        chord(vks);
        Ok(())
    }
}

/// The last `select` line since the open names `w`, within `TIMEOUT`.
fn selected_is(w: &TestWindow) -> Result<(), String> {
    let want = format!("overview: select hwnd={}", hex(w.hwnd()));
    wait_for(TIMEOUT, || {
        let lines = since_open("overview: select ");
        ensure!(
            lines.last() == Some(&want),
            "select lines {lines:?}, want the last to be `{want}`"
        );
        Ok(())
    })
}

/// `overview: tile screen=<device> hwnd=<0x…> at=<rect>` lines since the last open.
fn tiles_since_open() -> Vec<(String, HWND, RECT)> {
    let tile = |line: &str| {
        let rest = line.strip_prefix("overview: tile ")?;
        let field = |name: &str| rest.split(' ').find_map(|w| w.strip_prefix(name));
        let hwnd = field("hwnd=")?.strip_prefix("0x")?;
        let hwnd = usize::from_str_radix(hwnd, 16).ok()?;
        let screen = field("screen=")?.to_owned();
        Some((screen, HWND(hwnd as *mut _), rect(field("at=")?)?))
    };
    let lines = since_open("overview: tile ");
    lines.iter().filter_map(|l| tile(l)).collect()
}

/// Win+Ctrl+Down shows only the front app's windows, with no bar; pressed again, it closes.
pub fn app_windows_shows_one_app(ctx: &Ctx) -> Result<(), String> {
    let ((_, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a1 = TestWindow::open("e2e app windows a1");
    let a2 = TestWindow::open("e2e app windows a2");
    // The driver's windows before the helper (see `overview_closes_every_way`).
    let b = open_other("e2e app windows b");
    apart(work1, &[&a1, &a2], &b)?;
    park(work1);
    open_app_windows(&own_app()?)?;
    wait_for(TIMEOUT, || only_cards(&[&a1, &a2]))?;
    holds(OBSERVE, || {
        only_cards(&[&a1, &a2])?;
        let bars = since_open("overview: bar ");
        ensure!(bars.is_empty(), "App windows has a bar: {bars:?}");
        Ok(())
    })?;
    shoot("app-windows");
    let closes = close_lines().len();
    chord(&[VK_LWIN, VK_CONTROL, VK_DOWN]);
    closed("toggle", closes)?;
    finish(&s)
}

/// The first arrow picks the front window and Left the one beside it, each logged; Return brings the pick to the front and closes.
pub fn app_windows_keys(ctx: &Ctx) -> Result<(), String> {
    let ((d1, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let (wide, tall) = (work1.right - work1.left, work1.bottom - work1.top);
    let at = |quarters: i32| POINT {
        x: work1.left + wide * quarters / 4,
        y: work1.top + tall / 2,
    };
    let left = coloured("e2e app keys left", 0xFF00FF, at(1), (360, 260))?;
    let right = coloured("e2e app keys right", 0x00C0C0, at(3), (360, 260))?;
    in_front(&right)?;
    park(work1);
    let ours = open_app_windows(&own_app()?)?;
    ensure!(
        ours,
        "the keys do not reach the overview ({} has the foreground)",
        foreground_text()
    );
    let cards = wait_for(TIMEOUT, || only_cards(&[&left, &right]))?;
    let (l, r) = (card_of(&cards, &left), card_of(&cards, &right));
    let (l, r) = (l.unwrap_or_default(), r.unwrap_or_default());
    ensure!(
        l.right <= r.left,
        "set-up: the left window's card {l:?} is not left of the right one's {r:?}"
    );
    press_for_overview(VK_RIGHT, "Right")?;
    selected_is(&right)?;
    press_for_overview(VK_LEFT, "Left")?;
    selected_is(&left)?;
    let closes = close_lines().len();
    press_for_overview(VK_RETURN, "Return")?;
    closed("card", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(
            foreground() == left.hwnd(),
            "{} has the foreground, not the picked window {}",
            foreground_text(),
            hex(left.hwnd())
        );
        Ok(())
    })?;
    asked_ok(&format!(
        "overview: ask activate hwnd={} screen={d1} space=0",
        hex(left.hwnd())
    ))?;
    finish(&s)
}

/// The hidden label a screen reader hears: the spaces and windows at open, in App Exposé the arrows' pick; nothing after a close. Whether Narrator says it is for a person to hear.
pub fn overview_is_said(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e said");
    park(w.work_area());
    open_overview()?;
    let label = wait_for(TIMEOUT, || {
        let labels = overview_windows(w!("Static")).into_iter().map(|l| l.0);
        labels
            .into_iter()
            .find(|&l| window_title(l).starts_with("Mission Control. "))
            .ok_or_else(|| "no label says Mission Control".to_owned())
    })?;
    let said = window_title(label);
    ensure!(
        said.contains("Spaces: Desktop") && said.contains("e2e said"),
        "it says {said:?}"
    );
    // SAFETY: plain query.
    let shown = unsafe { IsWindowVisible(label) }.as_bool();
    ensure!(!shown, "the label shows");
    close_with_esc()?;
    says(label, "")?;
    ensure!(
        open_app_windows(&own_app()?)?,
        "the keys do not reach the overview ({} has the foreground)",
        foreground_text()
    );
    press_for_overview(VK_RIGHT, "Right")?;
    selected_is(&w)?;
    says(label, "e2e said")?;
    close_with_esc()?;
    says(label, "")?;
    finish(&s)
}

fn says(label: HWND, want: &str) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let said = window_title(label);
        ensure!(said == want, "the label says {said:?}, want {want:?}");
        Ok(())
    })
}

/// Tab shows the next app's windows in a fresh layout, in the same overview windows.
pub fn app_windows_tab_next_app(ctx: &Ctx) -> Result<(), String> {
    let ((_, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e app tab a");
    // The driver's window before the helper (see `overview_closes_every_way`).
    let b = open_other("e2e app tab b");
    apart(work1, &[&a], &b)?;
    park(work1);
    let ours = open_app_windows(&own_app()?)?;
    ensure!(
        ours,
        "the keys do not reach the overview ({} has the foreground), so Tab cannot",
        foreground_text()
    );
    wait_for(TIMEOUT, || only_cards(&[&a]))?;
    let want = app_windows_line(OTHER_APP, "next-app");
    switched(|| press_for_overview(VK_TAB, "Tab"), &want)?;
    wait_for(TIMEOUT, || only_cards(&[&b]))?;
    holds(OBSERVE, || only_cards(&[&b]).map(|_| ()))?;
    asked_ok("overview: ask next-app back=false")?;
    close_with_esc()?;
    finish(&s)
}

/// A minimized window gets a tile in the bottom row; a click on it restores the window and brings it to the front.
pub fn app_windows_minimized_row(ctx: &Ctx) -> Result<(), String> {
    let ((_, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let shown = TestWindow::open("e2e app row shown");
    let gone = TestWindow::open("e2e app row minimized");
    gone.minimize();
    ensure!(
        wait_until(TIMEOUT, || gone.is_minimized()),
        "set-up: the window did not minimize"
    );
    if foreground() != shown.hwnd() {
        shown.activate();
    }
    in_front(&shown)?;
    park(work1);
    open_app_windows(&own_app()?)?;
    let tile = wait_for(TIMEOUT, || {
        let tiles = tiles_since_open();
        let found = tiles.iter().find(|t| t.1 == gone.hwnd()).map(|t| t.2);
        found.ok_or_else(|| {
            format!(
                "no tile line for the minimized window {}: {tiles:?}",
                hex(gone.hwnd())
            )
        })
    })?;
    wait_for(TIMEOUT, || only_cards(&[&shown]))?;
    shoot("app-windows-tiles");
    let closes = close_lines().len();
    click_at(centre(tile));
    closed("tile", closes)?;
    wait_for(TIMEOUT, || {
        ensure!(!gone.is_minimized(), "the tile's window is still minimized");
        ensure!(
            foreground() == gone.hwnd(),
            "{} has the foreground, not the restored window {}",
            foreground_text(),
            hex(gone.hwnd())
        );
        Ok(())
    })?;
    asked_ok(&format!("overview: ask restore hwnd={}", hex(gone.hwnd())))?;
    finish(&s)
}

/// In the same windows: Win+Ctrl+Down switches Mission Control to App windows (the front app's, or the hovered card's), Win+Tab and Win+Ctrl+Up back.
pub fn app_windows_switch_with_mission(ctx: &Ctx) -> Result<(), String> {
    let ((_, work1), _) = two_screens()?;
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let a = TestWindow::open("e2e app switch a");
    // The driver's window before the helper (see `overview_closes_every_way`).
    let b = open_other("e2e app switch b");
    apart(work1, &[&a], &b)?;
    park(work1);
    open_overview()?;
    // B's card, once Mission Control lays out both windows.
    let both = || {
        let devices = screens().into_iter().map(|s| s.0);
        let cards: Vec<(HWND, RECT)> = devices.flat_map(|d| overview_cards(&d)).collect();
        let (ca, cb) = (card_of(&cards, &a), card_of(&cards, &b));
        ensure!(
            ca.is_some() && cb.is_some(),
            "Mission Control lacks A {} or B {}: {cards:?}",
            hex(a.hwnd()),
            hex(b.hwnd())
        );
        Ok(cb.unwrap_or_default())
    };
    wait_for(TIMEOUT, both)?;
    let own = own_app()?;
    let down: &'static [VIRTUAL_KEY] = &[VK_LWIN, VK_CONTROL, VK_DOWN];
    switched(keys(down), &app_windows_line(&own, "keys"))?;
    wait_for(TIMEOUT, || only_cards(&[&a]))?;
    switched(keys(&[VK_LWIN, VK_TAB]), &mission_line("keys"))?;
    wait_for(TIMEOUT, both)?;
    wait_for(TIMEOUT, || {
        let bars = since_open("overview: bar ");
        ensure!(!bars.is_empty(), "Mission Control again, with no bar line");
        Ok(())
    })?;
    switched(keys(down), &app_windows_line(&own, "keys"))?;
    switched(keys(&[VK_LWIN, VK_CONTROL, VK_UP]), &mission_line("keys"))?;
    // The pointer on B's card: App windows shows B's app.
    let card = wait_for(TIMEOUT, both)?;
    move_to(centre(card));
    let hovered = hover_line(&b);
    wait_for(TIMEOUT, || {
        let lines = since_open("overview: hover ");
        ensure!(lines.contains(&hovered), "no `{hovered}` line: {lines:?}");
        Ok(())
    })?;
    switched(keys(down), &app_windows_line(OTHER_APP, "keys"))?;
    wait_for(TIMEOUT, || only_cards(&[&b]))?;
    park(work1);
    let closes = close_lines().len();
    chord(down);
    closed("toggle", closes)?;
    finish(&s)
}

/// The desktop in front: Explorer has no window to show, so Win+Ctrl+Down says so and opens nothing.
pub fn app_windows_none_for_an_app_without_windows(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    // In front first, so the click gives the desktop the foreground.
    let w = TestWindow::open("e2e app windows none");
    let work = w.work_area();
    let (wide, tall) = (work.right - work.left, work.bottom - work.top);
    // Clear of the wallpaper spot below, which a window's default place can reach.
    w.place(
        work.left + wide / 16,
        work.top + tall / 8,
        wide / 2,
        tall / 2,
    );
    in_front(&w)?;
    let wallpaper = POINT {
        x: work.right - 24,
        y: work.bottom - 24,
    };
    // SAFETY: plain queries.
    let under = unsafe { GetAncestor(WindowFromPoint(wallpaper), GA_ROOT) };
    ensure!(
        is_desktop(under),
        "set-up: not the wallpaper at {wallpaper:?}: {}",
        describe(under)
    );
    click_at(wallpaper);
    ensure!(
        wait_until(TIMEOUT, || is_desktop(foreground())),
        "set-up: the click did not give the desktop the foreground (foreground: {})",
        foreground_text()
    );
    let opens = open_count();
    chord(&[VK_LWIN, VK_CONTROL, VK_DOWN]);
    let want = "overview: app windows: none for explorer.exe";
    wait_for(TIMEOUT, || {
        let lines = log_lines();
        ensure!(
            lines.iter().any(|l| l == want),
            "no `{want}` line; log tail: {:?}",
            log_tail(8)
        );
        Ok(())
    })?;
    holds(OBSERVE, || {
        ensure!(open_count() == opens, "it opened: `{}`", last_open_line());
        no_overview_windows()
    })?;
    nothing_held()?;
    finish(&s)
}

/// Win+Ctrl+Down while Mission Control flies out, one of its windows still in front: App windows of the app that was in front, not wingspan's.
pub fn app_windows_right_after_a_close(ctx: &Ctx) -> Result<(), String> {
    let ((_, work1), _) = two_screens()?;
    let _app = App::start_with(&ctx.app, Some(&animated(Animation::Mac)));
    let s = Start::now();
    let a = TestWindow::open("e2e app after close");
    in_front(&a)?;
    park(work1);
    let ours = open_overview()?;
    ensure!(
        ours,
        "set-up: the keys do not reach the overview ({} has the foreground)",
        foreground_text()
    );
    let closes = close_lines().len();
    chord(&[VK_ESCAPE]);
    wait_for(TIMEOUT, || {
        let lines = close_lines();
        ensure!(lines.len() > closes, "no new close line: {lines:?}");
        Ok(())
    })?;
    // Still flying out: a cards window in front where it took the foreground, else still shown.
    let front = foreground();
    let cards = overview_windows(CARDS_CLASS);
    let flying = cards.iter().any(|c| c.0 == front) || !said_keys_by_focus() && !cards.is_empty();
    ensure!(
        flying,
        "set-up: the close ended before Win+Ctrl+Down ({} has the foreground)",
        foreground_text()
    );
    open_app_windows(&own_app()?)?;
    wait_for(TIMEOUT, || only_cards(&[&a]))?;
    close_with_esc()?;
    finish(&s)
}

/// Explorer's verb for Task View, as a shortcut runs it: wingspan's keyboard hook never sees it.
const TASK_VIEW_VERB: &str = "shell:::{3080F90E-D7AD-11D9-BD98-0000947B0257}";

fn task_view_by_verb() -> Result<(), String> {
    Command::new("explorer.exe")
        .arg(TASK_VIEW_VERB)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("set-up: explorer.exe {TASK_VIEW_VERB}: {e}"))?;
    Ok(())
}

fn taskview_lines() -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with("taskview:"))
        .collect()
}

/// Logged in this order: Task View closed, Mission Control asked for by it, and opened.
fn replaced_lines() -> Result<String, String> {
    let lines = log_lines();
    let find = |prefix: &str| {
        lines
            .iter()
            .position(|l| l.starts_with(prefix))
            .ok_or_else(|| format!("no `{prefix}` line; log tail: {:?}", log_tail(8)))
    };
    let replaced = find("taskview: replaced ms=")?;
    let asked = find("overview: asked chord=mission by=task-view")?;
    let opened = find("overview: open mode=mission by=task-view ")?;
    ensure!(
        replaced < asked && asked < opened,
        "out of order: {:?}",
        [&lines[replaced], &lines[asked], &lines[opened]]
    );
    Ok(lines[replaced].clone())
}

/// Without the keyboard hook only the overview's own window takes Esc.
const NO_FOREGROUND: &str =
    "no foreground after the replace: Esc cannot reach the overview without the hook";

/// `show` brings up Task View past wingspan's keyboard hook: wingspan closes it, then opens Mission Control on every screen.
fn replaces(show: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    let outcome = overview_opened(show, false).and_then(|ours| {
        let line = wait_for(TIMEOUT, || {
            ensure!(!task_view_open(), "Task View is open");
            replaced_lines()
        })?;
        note(line);
        Ok(ours)
    });
    outcome.map_err(|e| match close_stock() {
        Err(open) => format!("{e}; {open}"),
        Ok(()) => e,
    })
}

/// Task View by Explorer's verb: Mission Control opens in its place.
pub fn task_view_is_replaced(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e task view verb");
    replaces(task_view_by_verb)?;
    close_with_esc()?;
    nothing_held()?;
    finish(&s)
}

/// No keyboard hook, as with an elevated window in front: Win+Tab is Task View, replaced.
pub fn win_tab_without_hook_is_replaced(ctx: &Ctx) -> Result<(), String> {
    set_no_keys_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _w = TestWindow::open("e2e win tab without hook");
    let ours = replaces(|| {
        chord(&[VK_LWIN, VK_TAB]);
        Ok(())
    })?;
    ensure!(
        said_keys_by_focus(),
        "no `overview: keys by focus:` line, though the hook is off"
    );
    ensure!(ours, "{NO_FOREGROUND}");
    close_with_esc()?;
    nothing_held()?;
    finish(&s)
}

/// An elevated window in front, then Explorer's verb: replaced all the same.
pub fn task_view_over_elevated_window_is_replaced(ctx: &Ctx) -> Result<(), String> {
    let app = App::start(&ctx.app);
    let s = Start::now();
    if let Some(old) = find_test_window(ELEVATED_TITLE) {
        return Err(format!(
            "set-up: an Elevated window from an earlier run is still open ({old:?})"
        ));
    }
    let e2e = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    run_elevated(&format!(
        "start \"\" \"{}\" --window {ELEVATED_TITLE} --self-activate\r\n",
        e2e.display()
    ))?;
    let hwnd = wait_for(READY_TIMEOUT, || {
        find_test_window(ELEVATED_TITLE).ok_or_else(|| "no Elevated window".to_owned())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    let outcome = elevated_in_front(hwnd).and_then(|()| {
        let ours = replaces(task_view_by_verb)?;
        if ours {
            return close_with_esc();
        }
        // Esc would go to the elevated window, which wingspan's hook cannot see.
        let took = app.quit();
        note(format!(
            "no foreground over the elevated window: closed by a quit after {} ms",
            took.as_millis()
        ));
        wait_for(TIMEOUT, no_overview_windows)
    });
    // It closes itself; the driver cannot (reset would wait on it).
    let gone = wait_until(SELF_CLOSE_AFTER + TIMEOUT, || {
        find_test_window(ELEVATED_TITLE).is_none()
    });
    outcome?;
    ensure!(gone, "the Elevated window did not close itself");
    finish(&s)
}

fn elevated_in_front(hwnd: HWND) -> Result<(), String> {
    // SAFETY: a message the window ignores; Windows refuses it from a non-elevated program.
    let posted = unsafe { PostMessageW(hwnd, WM_APP + 2, WPARAM(0), LPARAM(0)) };
    ensure!(
        posted.is_err(),
        "set-up: the Elevated window takes messages from the driver: it is not elevated"
    );
    ensure!(
        wait_until(TIMEOUT, || foreground() == hwnd),
        "set-up: the Elevated window did not take the foreground (foreground: {})",
        foreground_text()
    );
    Ok(())
}

/// Explorer's popups that show now: Task View, Alt+Tab's switcher, the Snap and desktop flyouts.
fn explorer_popups() -> Vec<HWND> {
    let all = overview_windows(w!("XamlExplorerHostIslandWindow"));
    // SAFETY: plain query; a stale handle answers false.
    let shown = |h: &HWND| unsafe { IsWindowVisible(*h) }.as_bool() && !is_cloaked(*h);
    all.into_iter().map(|(h, _)| h).filter(shown).collect()
}

/// Alt+Tab's switcher, held open 1 s, is Explorer's popup much like Task View: left alone.
pub fn alt_tab_is_not_replaced(ctx: &Ctx) -> Result<(), String> {
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let _a = TestWindow::open("e2e alt tab held a");
    let b = TestWindow::open("e2e alt tab held b");
    b.activate();
    ensure!(
        wait_until(TIMEOUT, || foreground() == b.hwnd()),
        "set-up: B is not in front (foreground: {})",
        foreground_text()
    );
    let untouched = || {
        let lines = taskview_lines();
        ensure!(lines.is_empty(), "wingspan acted on it: {lines:?}");
        let cards = overview_windows(CARDS_CLASS);
        ensure!(cards.is_empty(), "the overview opened: {cards:?}");
        Ok(())
    };
    let before = explorer_popups();
    send(
        &[key(VK_MENU, false), key(VK_TAB, false), key(VK_TAB, true)],
        "keys",
    );
    let switcher = wait_until(TIMEOUT, || {
        explorer_popups().iter().any(|h| !before.contains(h))
    });
    let held = holds(Duration::from_secs(1), untouched);
    send(&[key(VK_MENU, true)], "keys");
    ensure!(switcher, "set-up: Alt+Tab's switcher never showed");
    held?;
    holds(OBSERVE, untouched).map_err(|e| format!("after Alt went up: {e}"))?;
    nothing_held()?;
    finish(&s)
}

/// Paused, Task View by Explorer's verb is Windows' own and stays.
pub fn task_view_paused_stays(ctx: &Ctx) -> Result<(), String> {
    let paused = wingspan::settings::render(&Settings {
        enabled: false,
        ..defaults()
    });
    let _app = App::start_with(&ctx.app, Some(&paused));
    let s = Start::now();
    let _w = TestWindow::open("e2e task view paused");
    task_view_by_verb()?;
    ensure!(
        wait_until(TIMEOUT, task_view_open),
        "set-up: Explorer's verb did not open Task View (foreground: {})",
        foreground_text()
    );
    let stayed = holds(OBSERVE, || {
        ensure!(
            task_view_open(),
            "Task View closed (foreground: {})",
            foreground_text()
        );
        let lines = taskview_lines();
        ensure!(lines.is_empty(), "wingspan acted on it: {lines:?}");
        Ok(())
    });
    chord(&[VK_ESCAPE]);
    let closed = wait_until(TIMEOUT, || !task_view_open());
    stayed?;
    ensure!(closed, "Esc did not close Task View");
    let opens = open_count();
    ensure!(opens == 0, "the overview opened: {:?}", log_tail(8));
    nothing_held()?;
    finish(&s)
}

fn is_desktop(window: HWND) -> bool {
    ["Progman", "WorkerW"].contains(&class_name(window).as_str())
}

/// `taskview:` lines but the one more Esc's.
fn taskview_outcomes() -> Vec<String> {
    taskview_lines()
        .into_iter()
        .filter(|l| !l.ends_with("; Esc again"))
        .collect()
}

/// How a try at Explorer's desktop bug went.
enum Staged {
    /// Only closed, as wanted: wingspan's line, and the open and `taskview:` line counts from before Win+Tab.
    Dismissed(String, usize, usize),
    /// Task View came this many ms after the desktop, past the bug window: rightly replaced.
    TooSlow(u128),
}

/// What wingspan did with one Task View, from its `taskview:` lines since `before`.
enum Outcome {
    Dismissed(String),
    Replaced(String, Option<u128>),
}

/// Tries at the desktop bug before the machine counts as too slow to stage it.
const DESKTOP_TRIES: usize = 3;

/// Task View right after a click on the wallpaper (Explorer's bug opens it so): only closed, no Mission Control.
pub fn task_view_after_desktop_click_only_dismissed(ctx: &Ctx) -> Result<(), String> {
    // Win+Tab past the hook: Task View with no new explorer.exe inside the 1 s.
    set_no_keys_hook(true);
    let _app = App::start(&ctx.app);
    let s = Start::now();
    let w = TestWindow::open("e2e desktop click");
    let work = w.work_area();
    // The top-left quarter, clear of the wallpaper spot at the bottom right.
    w.place(
        work.left + 40,
        work.top + 40,
        (work.right - work.left) / 2 - 80,
        (work.bottom - work.top) / 2 - 80,
    );
    let mut slow = Vec::new();
    let (dismissed, opens, outcomes) = loop {
        match desktop_bug_try(&w)? {
            Staged::Dismissed(line, opens, outcomes) => break (line, opens, outcomes),
            Staged::TooSlow(ms) => slow.push(ms),
        }
        ensure!(
            slow.len() < DESKTOP_TRIES,
            "set-up: Task View came {slow:?} ms after the desktop, past the {} ms bug window",
            triggers::DESKTOP_BUG.as_millis()
        );
    };
    if !slow.is_empty() {
        note(format!("too slow first, ms after the desktop: {slow:?}"));
    }
    note(dismissed);
    holds(OBSERVE, || {
        ensure!(
            open_count() == opens,
            "the overview opened: {:?}",
            log_tail(8)
        );
        let lines = taskview_outcomes();
        let new = lines.get(outcomes..).unwrap_or_default();
        ensure!(
            new.len() == 1,
            "taskview lines since Win+Tab {new:?}, want one"
        );
        ensure!(!task_view_open(), "Task View opened again");
        Ok(())
    })?;
    nothing_held()?;
    finish(&s)
}

/// The window in front, a click on the wallpaper, then Win+Tab; a replace past the bug window is closed again.
fn desktop_bug_try(w: &TestWindow) -> Result<Staged, String> {
    // In front first, so the click gives the desktop the foreground.
    w.activate();
    ensure!(
        wait_until(TIMEOUT, || foreground() == w.hwnd()),
        "set-up: the window is not in front (foreground: {})",
        foreground_text()
    );
    let work = w.work_area();
    let wallpaper = POINT {
        x: work.right - 24,
        y: work.bottom - 24,
    };
    // SAFETY: plain queries.
    let under = unsafe { GetAncestor(WindowFromPoint(wallpaper), GA_ROOT) };
    ensure!(
        is_desktop(under),
        "set-up: not the wallpaper at {wallpaper:?}: {}",
        describe(under)
    );
    click_at(wallpaper);
    let clicked = Instant::now();
    ensure!(
        wait_until(Duration::from_millis(250), || is_desktop(foreground())),
        "set-up: the click did not give the desktop the foreground (foreground: {})",
        foreground_text()
    );
    let before = taskview_outcomes().len();
    let opens = open_count();
    chord(&[VK_LWIN, VK_TAB]);
    let pressed = clicked.elapsed().as_millis();
    let mut seen = None;
    let outcome = wait_for(TIMEOUT, || {
        if seen.is_none() && task_view_open() {
            seen = Some(clicked.elapsed().as_millis());
        }
        let lines = taskview_outcomes();
        let new = lines.get(before..).unwrap_or_default();
        let replaced = new.iter().find(|l| l.starts_with("taskview: replaced ms="));
        if let Some(line) = replaced {
            let ms = line
                .split(" desktop_ms=")
                .nth(1)
                .and_then(|v| v.parse().ok());
            return Ok(Outcome::Replaced(line.clone(), ms));
        }
        let line = new
            .iter()
            .find(|l| l.starts_with("taskview: dismissed after desktop ms="))
            .ok_or_else(|| format!("no `taskview: dismissed after desktop` line: {new:?}"))?;
        ensure!(!task_view_open(), "Task View is open");
        ensure!(new.len() == 1, "taskview lines {new:?}, want one");
        Ok(Outcome::Dismissed(line.clone()))
    });
    let shown = seen.map_or("never seen open".to_owned(), |ms| format!("at {ms} ms"));
    let timing = format!("after the click: Win+Tab at {pressed} ms, Task View {shown}");
    let outcome = outcome.map_err(|e| match close_stock() {
        Err(open) => format!("{e}; {timing}; {open}"),
        Ok(()) => format!("{e}; {timing}"),
    })?;
    let bug = triggers::DESKTOP_BUG.as_millis();
    match outcome {
        Outcome::Dismissed(line) => {
            let ms: Option<u128> = line
                .strip_prefix("taskview: dismissed after desktop ms=")
                .and_then(|v| v.parse().ok());
            ensure!(
                ms.is_some_and(|ms| ms < bug),
                "dismissed, but not within the {bug} ms bug window: {line}; {timing}"
            );
            let line = format!("{line}; {timing}");
            Ok(Staged::Dismissed(line, opens, before))
        }
        Outcome::Replaced(line, Some(ms)) if ms >= bug => {
            ensure!(
                seen.is_none_or(|seen| ms <= seen + 100),
                "desktop_ms {ms} is past Task View seen in front {timing}: a stale desktop stamp ({line})"
            );
            let ours = wait_for(TIMEOUT, || {
                ensure!(
                    open_count() > opens,
                    "no `overview: open` line after {line}"
                );
                let cards = overview_windows(CARDS_CLASS);
                ensure!(
                    !said_keys_by_focus() || cards.iter().any(|c| c.0 == foreground()),
                    "the overview has no foreground: Esc cannot reach it without the hook ({})",
                    foreground_text()
                );
                Ok(())
            });
            ours.map_err(|e| format!("set-up, too slow a try: {e}"))?;
            close_with_esc().map_err(|e| format!("set-up, too slow a try: {e}"))?;
            Ok(Staged::TooSlow(ms))
        }
        Outcome::Replaced(line, _) => Err(format!(
            "replaced, not only closed (bug window {bug} ms): {line}; {timing}"
        )),
    }
}

/// What the facts diagnostic saw of one window at one event.
struct Sighting {
    ms: u128,
    event: &'static str,
    hwnd: isize,
    facts: Facts,
    visible: bool,
    cloaked: bool,
}

static SIGHTINGS: Mutex<Vec<Sighting>> = Mutex::new(Vec::new());
static SIGHTED_SINCE: Mutex<Option<Instant>> = Mutex::new(None);

unsafe extern "system" fn on_shell_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    // SAFETY: plain query; only a top-level window can be Task View.
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd;
    if hwnd.is_invalid() || !root || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    let facts = taskview::facts(hwnd);
    if event != EVENT_SYSTEM_FOREGROUND && !facts.explorer {
        return;
    }
    let event = match event {
        EVENT_SYSTEM_FOREGROUND => "foreground",
        EVENT_OBJECT_SHOW => "show",
        _ => "uncloaked",
    };
    let since = *SIGHTED_SINCE.lock().unwrap_or_else(PoisonError::into_inner);
    let sighting = Sighting {
        ms: since.map_or(0, |t| t.elapsed().as_millis()),
        event,
        hwnd: hwnd.0 as isize,
        facts,
        // SAFETY: plain query.
        visible: unsafe { IsWindowVisible(hwnd) }.as_bool(),
        cloaked: is_cloaked(hwnd),
    };
    SIGHTINGS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(sighting);
}

/// Explorer's windows showing or uncloaking, and every foreground change, on a thread of its own.
struct ShellEvents {
    thread: u32,
    pump: Option<JoinHandle<()>>,
}

impl ShellEvents {
    fn start() -> Result<ShellEvents, String> {
        SIGHTINGS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *SIGHTED_SINCE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        let (sent, received) = mpsc::channel();
        let pump = thread::spawn(move || {
            let events = [
                EVENT_SYSTEM_FOREGROUND,
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_UNCLOAKED,
            ];
            // SAFETY: `on_shell_event` is a WINEVENTPROC; this thread pumps messages until told.
            let hooks = events.map(|event| unsafe {
                SetWinEventHook(
                    event,
                    event,
                    None,
                    Some(on_shell_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            });
            let all = hooks.iter().all(|h| !h.is_invalid());
            // SAFETY: plain query.
            let _ = sent.send((unsafe { GetCurrentThreadId() }, all));
            if all {
                pump_messages();
            }
            for hook in hooks {
                // SAFETY: a hook this thread set (an invalid one just fails).
                let _ = unsafe { UnhookWinEvent(hook) };
            }
        });
        match received.recv_timeout(patient(TIMEOUT)) {
            Ok((thread, true)) => Ok(ShellEvents {
                thread,
                pump: Some(pump),
            }),
            Ok((_, false)) => Err("SetWinEventHook failed".to_owned()),
            Err(e) => Err(format!("the event thread: {e}")),
        }
    }

    fn stop(mut self) -> Vec<Sighting> {
        self.end();
        std::mem::take(&mut *SIGHTINGS.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn end(&mut self) {
        if let Some(pump) = self.pump.take() {
            // SAFETY: posting to a thread of this driver.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = pump.join();
        }
    }
}

impl Drop for ShellEvents {
    fn drop(&mut self) {
        self.end();
    }
}

/// Opens Task View by `open` and tells how long it took to come to the front.
fn facts_task_view(name: &str, open: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let asked = Instant::now();
    open()?;
    let opened = wait_until(TIMEOUT, task_view_open);
    let took = asked.elapsed().as_millis();
    if opened {
        println!("facts: {name}: Task View in front after {took} ms");
    } else {
        println!("facts: {name}: Task View not in front within {took} ms");
    }
    thread::sleep(Duration::from_millis(1000));
    Ok(())
}

fn facts_alt_tab_held() -> Result<(), String> {
    let _a = TestWindow::open("e2e facts a");
    let b = TestWindow::open("e2e facts b");
    b.activate();
    send(
        &[key(VK_MENU, false), key(VK_TAB, false), key(VK_TAB, true)],
        "keys",
    );
    thread::sleep(Duration::from_millis(1500));
    send(&[key(VK_MENU, true)], "keys");
    thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn facts_ctrl_alt_tab() -> Result<(), String> {
    let _a = TestWindow::open("e2e facts a");
    let b = TestWindow::open("e2e facts b");
    b.activate();
    chord(&[VK_CONTROL, VK_MENU, VK_TAB]);
    thread::sleep(Duration::from_millis(1500));
    chord(&[VK_ESCAPE]);
    thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn facts_snap_flyout() -> Result<(), String> {
    let w = TestWindow::open("e2e facts snap");
    w.activate();
    move_to(w.maximize_button());
    thread::sleep(Duration::from_millis(2000));
    move_to(w.client_middle());
    thread::sleep(Duration::from_millis(500));
    Ok(())
}

fn facts_wallpaper_click() -> Result<(), String> {
    let w = TestWindow::open("e2e facts click");
    w.activate();
    let work = w.work_area();
    click_at(POINT {
        x: work.right - 24,
        y: work.bottom - 24,
    });
    thread::sleep(Duration::from_millis(1000));
    println!(
        "facts: a click on the wallpaper: foreground {}",
        foreground_text()
    );
    Ok(())
}

/// One way of opening a popup, recorded; true if a window it showed reads as Task View.
fn facts_of(name: &str, case: impl FnOnce() -> Result<(), String>) -> Result<bool, String> {
    let events = ShellEvents::start()?;
    let outcome = panic::catch_unwind(AssertUnwindSafe(case)).unwrap_or_else(|p| {
        let text = p.downcast_ref::<String>().map(String::as_str);
        Err(format!(
            "panicked: {}",
            text.or(p.downcast_ref::<&str>().copied()).unwrap_or("?")
        ))
    });
    let sightings = events.stop();
    let mut printed: Vec<String> = Vec::new();
    let mut matched = false;
    for s in &sightings {
        let f = &s.facts;
        let task_view = triggers::is_task_view(f.window());
        matched |= task_view && s.visible && !s.cloaked;
        let line = format!(
            "{} {:#x} class={:?} explorer={} band={:?} thread={:?} title={:?} visible={} cloaked={} is_task_view={task_view}",
            s.event, s.hwnd, f.class, f.explorer, f.band, f.thread, f.title, s.visible, s.cloaked
        );
        if !printed.contains(&line) {
            println!("facts: {name}: +{} ms {line}", s.ms);
            printed.push(line);
        }
    }
    println!(
        "facts: {name}: {} events, Task View {}",
        sightings.len(),
        if matched { "matched" } else { "not matched" }
    );
    outcome.map(|()| matched)
}

fn facts_shell_verb() -> Result<(), String> {
    facts_task_view("shell verb", task_view_by_verb)
}

fn facts_win_tab() -> Result<(), String> {
    facts_task_view("Win+Tab, no wingspan running", || {
        chord(&[VK_LWIN, VK_TAB]);
        Ok(())
    })
}

/// One way of opening a popup, for the facts diagnostic.
type FactsCase = fn() -> Result<(), String>;

/// `--task-view-facts`: what wingspan reads of each window Explorer shows per way of opening a popup; never fails.
pub fn task_view_facts() {
    let cases: [(&str, FactsCase); 6] = [
        ("shell verb", facts_shell_verb),
        ("Win+Tab, no wingspan running", facts_win_tab),
        ("Alt+Tab held", facts_alt_tab_held),
        ("Ctrl+Alt+Tab", facts_ctrl_alt_tab),
        ("Snap flyout", facts_snap_flyout),
        ("a click on the wallpaper", facts_wallpaper_click),
    ];
    let mut matched = Vec::new();
    for (name, case) in cases {
        match facts_of(name, case) {
            Ok(true) => matched.push(name),
            Ok(false) => {}
            Err(e) => println!("facts: {name}: {e}"),
        }
        if let Err(open) = close_stock() {
            println!("facts: {name}: closed afterwards: {open}");
        }
        let held = release_held_input();
        if !held.is_empty() {
            println!("facts: {name}: let go of {}", held.join(", "));
        }
        thread::sleep(Duration::from_millis(500));
    }
    println!(
        "facts: Task View matched in {matched:?}; want only [\"shell verb\", \"Win+Tab, no wingspan running\"]"
    );
}
