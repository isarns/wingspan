//! wingspan's one low-level keyboard hook: takes the chords in `triggers::CHORDS` while armed, and the open overview's keys.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetTickCount, GetTickCount64};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY, VK_PACKET,
    VK_RMENU,
};
use windows::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetMessageTime, GetMessageW, HC_ACTION, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_EXTENDED,
    LLKHF_UP, MSG, PBT_APMRESUMEAUTOMATIC, PM_NOREMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, RegisterClassW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_POWERBROADCAST, WM_QUIT,
    WM_TIMER, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_UNLOCK,
};
use windows::core::{PCWSTR, w};

use crate::decide::{forget_eaten, hook_lost, missed_key_lost, raw_key_missed, rearm};
use crate::log;
use crate::triggers::{
    Chord, MARK, MASK_VK, ROUTED, Routed, SILENT, Seen, Verdict, passed_shortcut, silent, too_late,
};

/// Posted to wingspan's window for a taken chord; `wParam` is the [`Chord`].
pub const WM_KEYS: u32 = WM_APP + 40;

/// Posted to the hook thread: set the hook again; `wParam` says why ([`AGAIN`]).
const WM_SET_AGAIN: u32 = WM_APP + 42;

/// Posted to wingspan's window for a key routed to the open overview; `wParam` is a [`Routed`].
pub const WM_ROUTED: u32 = WM_APP + 44;

/// Posted to wingspan's window once the hook hands Alt+Tab to Windows ([`Verdict::HandOver`]): the open overview closes.
pub const WM_HANDED: u32 = WM_APP + 45;

/// Posted to wingspan's window, which says it got it ([`answered`]): the hook's proof that its keys are acted on.
pub const WM_ASKED: u32 = WM_APP + 46;

/// Why the hook is set again, as `WM_SET_AGAIN`'s `wParam` gives it.
const AGAIN: [&str; 3] = [
    "lost; set again",
    "set again after unlock",
    "set again after resume",
];

/// Alt's scan code; with `KEYEVENTF_EXTENDEDKEY` it is the right Alt's.
const ALT_SCAN: u16 = 0x38;

/// How often the hook thread checks that Windows has not removed its hook.
const CHECK_MS: u32 = 3000;

/// How often the hook thread asks wingspan's window ([`WM_ASKED`]).
const ASK_MS: u32 = 1000;

/// The hook thread's id (for `WM_QUIT`) and handle, while it runs.
static HOOK: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

/// The hook thread is in its loop: set once the hook is, cleared when the thread ends.
static LIVE: AtomicBool = AtomicBool::new(false);

/// The hook was set at the last try: false while setting a lost one again keeps failing.
static HEALTHY: AtomicBool = AtomicBool::new(false);

/// wingspan's window, which `WM_KEYS` goes to.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// One [`Chord::bit`] per armed chord; an unarmed chord is stock Windows.
static ARMED: AtomicU32 = AtomicU32::new(0);

/// Chords posted to wingspan's window that it has not read yet.
static POSTED: AtomicU32 = AtomicU32::new(0);

/// When the question still open was asked (`GetTickCount64`); 0 once wingspan's window answered it.
static ASKED_AT: AtomicU64 = AtomicU64::new(0);

/// When the hook last let a Windows shortcut through while it routed (`GetTickCount`); 0 for none since routing last changed.
static SHORTCUT_AT: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// On the hook thread: modifiers, keys down and presses swallowed, as the hook saw them.
    static SEEN: Cell<Seen> = const { Cell::new(Seen::new()) };
    /// On the hook thread: the hook was called since the last check.
    static SAW: Cell<bool> = const { Cell::new(false) };
    /// On the hook thread: raw keyboard input came since the last check.
    static TYPED: Cell<bool> = const { Cell::new(false) };
    /// On the hook thread: key events the hook let through, and raw keys that came; a raw key with no pass is one the hook never saw.
    static PASSED: Cell<u32> = const { Cell::new(0) };
    static RAWS: Cell<u32> = const { Cell::new(0) };
    /// On the hook thread: [`PASSED`] at the last check.
    static PASSED_THEN: Cell<u32> = const { Cell::new(0) };
}

/// Without the hook every chord is stock Windows; a failure is logged once.
pub fn start(window: HWND) {
    if std::env::var_os("WINGSPAN_TEST_NO_KEYS_HOOK").is_some_and(|v| v == "1") {
        log!("keys: hook unavailable: WINGSPAN_TEST_NO_KEYS_HOOK is set");
        return;
    }
    WINDOW.store(window.0 as isize, Ordering::Relaxed);
    let (sent, told) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("keys".to_owned())
        .spawn(move || run(sent));
    let error = match spawned {
        Ok(handle) => match told.recv() {
            Ok(Ok(id)) => {
                *HOOK.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, handle));
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => "the hook thread ended".to_owned(),
        },
        Err(e) => format!("no thread: {e}"),
    };
    log!("keys: hook unavailable: {error}");
}

/// The hook thread runs and its hook was set at the last try (Windows may still drop it unseen; it is set again at the first key it missed).
pub fn healthy() -> bool {
    LIVE.load(Ordering::SeqCst) && HEALTHY.load(Ordering::SeqCst)
}

pub fn stop() {
    let Some((id, handle)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    // SAFETY: posting to the hook thread, which has a message queue.
    if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
        let _ = handle.join();
    }
}

/// Takes `chords` from Windows, or gives them back; read by the hook on its next key.
pub fn arm(chords: &[Chord], on: bool) {
    let bits = chords.iter().fold(0, |bits, &c| bits | c.bit());
    if on {
        ARMED.fetch_or(bits, Ordering::SeqCst);
    } else {
        ARMED.fetch_and(!bits, Ordering::SeqCst);
    }
}

/// On [`WM_KEYS`], first of all: one chord read.
pub fn read_one() {
    // Never below none: anyone may post that message.
    let _ = POSTED.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
}

/// A chord the hook took is still on its way to wingspan's window.
pub fn waits() -> bool {
    POSTED.load(Ordering::SeqCst) != 0
}

/// While the overview is open the hook takes the keyboard for it ([`crate::triggers::routed`]) and tells wingspan's window each key.
pub fn route(on: bool) {
    if on {
        ARMED.fetch_or(ROUTED, Ordering::Relaxed);
    } else {
        ARMED.fetch_and(!ROUTED, Ordering::Relaxed);
    }
    // A shortcut from an earlier open never counts.
    SHORTCUT_AT.store(0, Ordering::Relaxed);
}

/// When the hook last let a Windows shortcut through while it routed (`GetTickCount`): its window may come late.
pub fn shortcut_at() -> Option<u32> {
    Some(SHORTCUT_AT.load(Ordering::Relaxed)).filter(|&at| at != 0)
}

/// On [`WM_ASKED`]: wingspan's window handles its messages, so the hook may take its keys.
pub fn answered() {
    ASKED_AT.store(0, Ordering::SeqCst);
}

/// On [`WM_KEYS`] or [`WM_ROUTED`], on wingspan's main thread: that message is [`too_late`].
pub fn came_too_late(up: bool) -> bool {
    // SAFETY: plain queries; the first is about the message being handled.
    let (posted, now) = unsafe { (GetMessageTime() as u32, GetTickCount()) };
    too_late(up, posted, now)
}

/// Asks wingspan's window unless a question is open. Never waited for: a hook that answers later than a second at most (`LowLevelHooksTimeout`) is removed by Windows.
fn ask(given_back: &mut bool) {
    let waited = waited();
    if silent(waited) != *given_back {
        *given_back = !*given_back;
        if *given_back {
            log!("keys: given back: the main thread does not answer");
        } else {
            log!("keys: taken again: the main thread answers");
        }
    }
    if waited.is_none() {
        // Before the post: the answer can come at once.
        // SAFETY: plain query.
        ASKED_AT.store(unsafe { GetTickCount64() }, Ordering::SeqCst);
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        // SAFETY: posting to wingspan's window; no pointers.
        if unsafe { PostMessageW(window, WM_ASKED, WPARAM(0), LPARAM(0)) }.is_err() {
            answered();
        }
    }
}

/// How long the question has been open; `None` once it is answered.
fn waited() -> Option<Duration> {
    let asked = ASKED_AT.load(Ordering::SeqCst);
    // SAFETY: plain query.
    let now = unsafe { GetTickCount64() };
    (asked != 0).then(|| Duration::from_millis(now.saturating_sub(asked)))
}

/// The armed mask as the hook may use it now: with [`SILENT`] while the main thread does not answer.
fn armed_now() -> u32 {
    let quiet = if silent(waited()) { SILENT } else { 0 };
    ARMED.load(Ordering::Relaxed) | quiet
}

/// Unlock and resume: the hook is set again, as Windows may have dropped it meanwhile, and keys it took are forgotten, as their ups may have come unseen.
pub fn on_session(message: u32, wparam: usize) {
    let why = match (message, wparam as u32) {
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => 1,
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC) => 2,
        _ => return,
    };
    if let Some((id, _)) = HOOK.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        // SAFETY: posting to the hook thread, which has a message queue.
        let _ = unsafe { PostThreadMessageW(*id, WM_SET_AGAIN, WPARAM(why), LPARAM(0)) };
    }
}

/// Sends its thread id once the hook is set (or why not), then pumps until `WM_QUIT`.
fn run(sent: Sender<Result<u32, String>>) {
    let mut msg = MSG::default();
    // SAFETY: plain calls; `msg` outlives them. The peek gives the thread its queue for `stop`.
    unsafe {
        // Run soon however busy the machine: past LowLevelHooksTimeout Windows removes the hook.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    let mut hook = match set_hook() {
        Ok(hook) => {
            HEALTHY.store(true, Ordering::SeqCst);
            hook
        }
        Err(e) => {
            let _ = sent.send(Err(e));
            return;
        }
    };
    if std::env::var_os("WINGSPAN_TEST_KEYS_HOOK_LOST").is_some_and(|v| v == "1") {
        // As Windows removes a hook that took too long: without a word.
        // SAFETY: the hook this thread set.
        let _ = unsafe { UnhookWindowsHookEx(hook) };
    }
    let listener = listen();
    // SAFETY: plain call; a thread timer: its `WM_TIMER` comes to this loop.
    let _ = unsafe { SetTimer(None, 0, CHECK_MS, None) };
    // SAFETY: as above; its id tells the two apart.
    let asks = unsafe { SetTimer(None, 0, ASK_MS, None) };
    let mut given_back = false;
    ask(&mut given_back);
    LIVE.store(true, Ordering::SeqCst);
    // SAFETY: plain query.
    let _ = sent.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut may_lose = true;
    // Re-sets failed in a row; while some did, each check tries again.
    let mut tries = 0u32;
    // The hook is called from inside GetMessageW.
    // SAFETY: `msg` outlives each call.
    let ended = loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => break None,
            -1 => break Some(windows::core::Error::from_win32()),
            _ => {}
        }
        match msg.message {
            WM_TIMER if msg.hwnd.is_invalid() && msg.wParam.0 == asks => ask(&mut given_back),
            WM_TIMER if msg.hwnd.is_invalid() => {
                let mut seen = SEEN.get();
                seen.still(is_down);
                SEEN.set(seen);
                let saw = SAW.replace(false);
                if saw {
                    // Called since the last check: it works, whatever a re-set kept failing at, and a key it misses sets it again at once.
                    HEALTHY.store(true, Ordering::SeqCst);
                    tries = 0;
                }
                let lost = hook_lost(&mut may_lose, TYPED.replace(false), saw);
                if lost {
                    let (new, ok) = set_again(hook, AGAIN[0], &mut tries);
                    hook = new;
                    rearm(&mut may_lose, lost, ok);
                }
                // Keys a later hook took after this one let them through never get a raw key: forgotten a check later, as newer ones may still have theirs on the way.
                let mut raws = RAWS.get();
                forget_eaten(&mut raws, PASSED_THEN.replace(PASSED.get()));
                RAWS.set(raws);
            }
            WM_SET_AGAIN => {
                // Unlock and resume only: before the re-set's check drops what went up unseen.
                let mut seen = SEEN.get();
                seen.forget_taken();
                SEEN.set(seen);
                let why = AGAIN.get(msg.wParam.0).unwrap_or(&AGAIN[0]);
                let (new, ok) = set_again(hook, why, &mut tries);
                hook = new;
                // Failed: armed again, so each check after keys it missed tries once more.
                rearm(&mut may_lose, true, ok);
            }
            _ => {
                if msg.message == WM_INPUT {
                    TYPED.set(true);
                    let mut raws = RAWS.get();
                    let missed = raw_key_missed(&mut raws, PASSED.get());
                    RAWS.set(raws);
                    // The first key the hook never saw sets it again, not the next check; after a failed re-set only the checks try.
                    if missed && missed_key_lost(&mut may_lose, tries > 0) {
                        let (new, ok) = set_again(hook, AGAIN[0], &mut tries);
                        hook = new;
                        rearm(&mut may_lose, true, ok);
                    }
                }
                if !msg.hwnd.is_invalid() {
                    // SAFETY: the message GetMessageW just filled in; WM_INPUT needs its clean-up.
                    unsafe { DispatchMessageW(&msg) };
                }
            }
        }
    };
    LIVE.store(false, Ordering::SeqCst);
    // SAFETY: the hook and the window this thread made.
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
        if let Some(window) = listener {
            let _ = DestroyWindow(window);
        }
    }
    if let Some(e) = ended {
        log!("keys: hook stopped: {e}; every chord is stock Windows");
    }
}

fn set_hook() -> Result<HHOOK, String> {
    // SAFETY: plain calls; `on_key` matches HOOKPROC and lives as long as the exe.
    unsafe {
        GetModuleHandleW(None).and_then(|module| {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), HINSTANCE::from(module), 0)
        })
    }
    .map_err(|e| format!("SetWindowsHookExW: {e}"))
}

/// A new hook first, so none is missing meanwhile, then the old one goes, what it missed dropped; returns whether it was set, a run of failures logged once, its end with the tries.
fn set_again(old: HHOOK, why: &str, tries: &mut u32) -> (HHOOK, bool) {
    let mut seen = SEEN.get();
    seen.still(is_down);
    SEEN.set(seen);
    let set = set_hook();
    HEALTHY.store(set.is_ok(), Ordering::SeqCst);
    match set {
        Ok(new) => {
            if new != old {
                // SAFETY: the hook this thread set; removed by Windows already, this fails.
                let _ = unsafe { UnhookWindowsHookEx(old) };
            }
            if *tries == 0 {
                log!("keys: hook {why}");
            } else {
                log!("keys: hook set again after {} tries", *tries + 1);
            }
            *tries = 0;
            (new, true)
        }
        Err(e) => {
            if *tries == 0 {
                log!("keys: hook {why}: failed: {e}");
            }
            *tries += 1;
            // A call from before the loss is no proof the hook works.
            SAW.set(false);
            (old, false)
        }
    }
}

/// A message-only window getting every keyboard's raw input: what tells a lost hook.
fn listen() -> Option<HWND> {
    // SAFETY: plain calls; the class name is static and `listening` matches WNDPROC.
    let made = unsafe {
        GetModuleHandleW(None).and_then(|module| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(listening),
                hInstance: module.into(),
                lpszClassName: w!("wingspan-keys"),
                ..Default::default()
            };
            // Registered already by an earlier start: the window still comes.
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("wingspan-keys"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                module,
                None,
            )?;
            let keyboard = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x06,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: window,
            };
            if let Err(e) = RegisterRawInputDevices(&[keyboard], size_of::<RAWINPUTDEVICE>() as u32)
            {
                let _ = DestroyWindow(window);
                return Err(e);
            }
            Ok(window)
        })
    };
    made.map_err(|e| log!("keys: no raw keyboard input: {e}; a lost hook goes unnoticed"))
        .ok()
}

extern "system" fn listening(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: default handling, which frees WM_INPUT's data.
    unsafe { DefWindowProcW(window, msg, wparam, lparam) }
}

fn is_down(vk: u16) -> bool {
    // SAFETY: plain query.
    let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
    // The high bit means "down now".
    state < 0
}

/// Reads atomics and its own thread's state, and may stamp [`SHORTCUT_AT`]; posts at most one message, then sends at most a tap, a hand-over's keys or the key again.
unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    SAW.set(true);
    if code == HC_ACTION as i32 {
        // SAFETY: with HC_ACTION, `lparam` points at this event's KBDLLHOOKSTRUCT.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let armed = armed_now();
        if taken(event, armed) {
            return LRESULT(1);
        }
        PASSED.set(PASSED.get().wrapping_add(1));
        note_shortcut(event, armed);
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(HHOOK::default(), code, wparam, lparam) }
}

/// A Windows shortcut let through while the hook routes: stamped with its time, as `KBDLLHOOKSTRUCT` gives it on the `GetTickCount` clock.
fn note_shortcut(event: &KBDLLHOOKSTRUCT, armed: u32) {
    let up = event.flags.0 & LLKHF_UP.0 != 0;
    let marked = event.dwExtraInfo == MARK;
    if armed & (ROUTED | SILENT) == ROUTED && passed_shortcut(event.vkCode as u16, up, marked) {
        SHORTCUT_AT.store(event.time, Ordering::Relaxed);
    }
}

/// True if nobody else may see the event ([`Seen::event`]); wingspan's own keys always go on.
fn taken(event: &KBDLLHOOKSTRUCT, armed: u32) -> bool {
    let vk = event.vkCode as u16;
    let up = event.flags.0 & LLKHF_UP.0 != 0;
    let mut seen = SEEN.get();
    let verdict = seen.event(vk, up, event.dwExtraInfo == MARK, armed);
    let (message, wparam, masks) = match verdict {
        Verdict::Act(chord) => (WM_KEYS, chord as usize, chord.needs_mask()),
        // Win let go after a routed key must not open Start either; a Win shortcut that goes on needs no tap, as Windows saw its key.
        Verdict::Route { held, repeat } => {
            let key = Routed {
                vk,
                up,
                repeat,
                held,
            };
            (WM_ROUTED, key.to_wparam(), held.win && !up)
        }
        // The overview closes; Windows gets Alt+Tab below, told or not.
        Verdict::HandOver { .. } => (WM_HANDED, 0, false),
        Verdict::Resend | Verdict::Swallow | Verdict::Pass => (0, 0, false),
    };
    let told = message != 0 && {
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        let chord = u32::from(message == WM_KEYS);
        // Before the post: the main thread may read it at once.
        POSTED.fetch_add(chord, Ordering::SeqCst);
        // SAFETY: posting to wingspan's window; no pointers. Not posted: the key stays stock.
        let posted = unsafe { PostMessageW(window, message, WPARAM(wparam), LPARAM(0)) };
        if posted.is_err() {
            POSTED.fetch_sub(chord, Ordering::SeqCst);
            seen.untake(vk);
        }
        posted.is_ok()
    };
    // Before any key is sent, as each comes back through this hook.
    SEEN.set(seen);
    if told && masks {
        mask();
    }
    // The way back opens with the switch: pressed before that is made, it counts too.
    match verdict {
        Verdict::Act(Chord::SpaceLeft) if told => arm(&[Chord::SpaceRight], true),
        Verdict::Act(Chord::SpaceRight) if told => arm(&[Chord::SpaceLeft], true),
        _ => {}
    }
    match verdict {
        // Alt down, then this Tab; keys queued already reach the hook first and are resent behind them (`Seen`).
        Verdict::HandOver { alt } => {
            let side = if alt == VK_RMENU.0 {
                KEYEVENTF_EXTENDEDKEY
            } else {
                KEYBD_EVENT_FLAGS(0)
            };
            send_counted(&[marked(alt, ALT_SCAN, side), copy(event)]);
            true
        }
        // Not sent again: it goes on now, out of turn rather than lost.
        Verdict::Resend => send_counted(&[copy(event)]),
        _ => told || verdict == Verdict::Swallow,
    }
}

/// Sends keys `Seen` counts as out; those Windows refused are taken off, as they never come back. True if it took them all.
fn send_counted(keys: &[INPUT]) -> bool {
    let refused = (keys.len() as u32).saturating_sub(send(keys));
    if refused > 0 {
        let mut seen = SEEN.get();
        seen.unsent(refused);
        SEEN.set(seen);
    }
    refused == 0
}

/// One tap of [`MASK_VK`]: Windows sees a key while Win is down.
fn mask() {
    let _ = send(&[
        marked(MASK_VK, 0, KEYBD_EVENT_FLAGS(0)),
        marked(MASK_VK, 0, KEYEVENTF_KEYUP),
    ]);
}

/// `event` again: the same key, scan code and side, down or up; its own `dwExtraInfo` gives way to [`MARK`], only while a hand-over's keys are out.
fn copy(event: &KBDLLHOOKSTRUCT) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if event.flags.0 & LLKHF_UP.0 != 0 {
        flags |= KEYEVENTF_KEYUP;
    }
    // A character sent as Unicode (an IME, another program's SendInput): its UTF-16 unit rides in the scan code.
    if event.vkCode == u32::from(VK_PACKET.0) {
        return marked(0, event.scanCode as u16, flags | KEYEVENTF_UNICODE);
    }
    if event.flags.0 & LLKHF_EXTENDED.0 != 0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    marked(event.vkCode as u16, event.scanCode as u16, flags)
}

/// A key for `send`, marked so the hook lets it through.
fn marked(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                dwExtraInfo: MARK,
                ..Default::default()
            },
        },
    }
}

/// How many keys Windows took, in order, with nobody else's between them.
fn send(keys: &[INPUT]) -> u32 {
    // SAFETY: plain input call; each key comes back through this hook, marked, and goes on.
    unsafe { SendInput(keys, size_of::<INPUT>() as i32) }
}
