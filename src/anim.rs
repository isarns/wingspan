//! The Mac-style animation's overlay (PRD section 5, `animation = mac`).
//!
//! The overlay is one hidden, click-through, always-on-top tool window of
//! wingspan's, made once on a thread of its own, the animation thread. It
//! draws nothing itself (`WS_EX_NOREDIRECTIONBITMAP`): all it shows is one
//! live DWM thumbnail of a window, while it is up. It is never activated,
//! has no taskbar button, is not in Alt+Tab, and needs no pinning: the
//! shell never cloaks it, so it stays on screen across a desktop switch,
//! and the thumbnail keeps showing a window the switch has cloaked. If
//! wingspan dies, Windows takes it away with the process.
//!
//! The event engine drives it through an [`Animator`]: it hands the
//! animation thread commands through a channel and wakes it with a posted
//! message; the animation thread never sends a message to a window of the
//! engine. Enter with `animation = mac` is, for now, a freeze-frame:
//! [`Animator::freeze`] puts the window's thumbnail up exactly on the
//! window, the engine does the desktop work underneath, and
//! [`Animator::release`] takes it down once the switch is on screen.
//!
//! Every call logs one `anim:` line, with `us=` the time in µs since
//! wingspan started (see [`log::micros`]).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_EXTENDED_FRAME_BOUNDS, DwmFlush,
    DwmGetWindowAttribute, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_TOPMOST,
    IsWindowVisible, KillTimer, LWA_ALPHA, MSG, PostMessageW, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetLayeredWindowAttributes, SetTimer, SetWindowPos,
    ShowWindow, WM_APP, WM_DPICHANGED, WM_GETDPISCALEDSIZE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::log;
use crate::motion::{self, Rect, Watchdog};

/// The overlay's window class (the end-to-end driver looks for it).
pub const OVERLAY_CLASS: PCWSTR = w!("wingspan-overlay");

/// How long the engine waits for a freeze-frame to be on screen before it
/// gives up on it and enters the instant way. Not a comfortable margin:
/// measured with this code in the test VM (no GPU), from the freeze call
/// to the overlay on screen, p50 75–90 ms and p95 168–359 ms, nearly all
/// of it the last `DwmFlush`; 4 of 30 and 3 of 11 enters went over 100 ms
/// and took the instant way (`m4-results.md`, "Product vs spike"; the
/// spike had 20–23 ms p50). To be judged on a real PC.
pub const FREEZE_WAIT: Duration = Duration::from_millis(100);

/// How long a freeze-frame may stay up: then it is taken down, released
/// or not (PRD section 5: the overlay is always removed within about a
/// second). By the engine's watchdog, counted from when the engine asked
/// for it (see [`Animator::watchdog`]), whatever the animation thread is
/// doing; and by the animation thread's guard, counted from when it came
/// up, for while the engine is busy (see `Overlay::expire`).
pub const WATCHDOG: Duration = Duration::from_millis(1000);

/// How long [`start`] waits for the animation thread to make the overlay.
const START_WAIT: Duration = Duration::from_secs(2);

/// Posted to the overlay: commands are waiting in the channel. On the
/// overlay's own window, apart from the engine window's messages.
const WAKE: u32 = WM_APP + 4;

/// The id of the animation thread's guard timer on the overlay (see
/// `Overlay::expire`).
const GUARD_TIMER: usize = 1;

/// What the engine asks of the animation thread.
enum Command {
    /// Put `source`'s thumbnail up at `at` on an overlay covering
    /// `monitor`; answer with `seq` once it is on screen (or why not).
    Freeze {
        seq: u64,
        source: isize,
        at: Rect,
        monitor: Rect,
        asked: Instant,
    },
    /// Take freeze `seq`'s freeze-frame down (or an older one still up; a
    /// newer one stays): two compositor frames from now (`at_once`: now,
    /// for one the engine gave up on, as the instant path ran without it,
    /// or one the watchdog took down).
    Release { seq: u64, at_once: bool },
    /// Take it down at once and end the thread.
    Stop,
}

/// A freeze-frame's thumbnail while it is registered. Shared, so the
/// engine's watchdog can take it down from the engine thread (thumbnails
/// have no thread affinity); whichever side takes it out of the shared
/// slot unregisters it, so it is unregistered once.
#[derive(Clone, Copy)]
struct Thumbnail {
    /// The freeze it belongs to.
    seq: u64,
    /// The window it shows (an `HWND`'s value).
    source: isize,
    /// When the engine asked for that freeze.
    asked: Instant,
    handle: isize,
}

/// The engine's side of the overlay. Lives on the engine thread.
pub struct Animator {
    /// The overlay (an `HWND`'s value).
    overlay: isize,
    commands: Sender<Command>,
    /// The answers to freezes: their `seq` and outcome.
    answers: Receiver<(u64, Result<(), String>)>,
    /// The last freeze's number.
    seq: Cell<u64>,
    /// The freeze the engine still waits for (0: none). The animation
    /// thread does not show one the engine has given up on.
    wanted: Arc<AtomicU64>,
    /// The thumbnail registered now (see [`Thumbnail`]).
    thumbnail: Arc<Mutex<Option<Thumbnail>>>,
}

/// Starts the animation thread, which makes the hidden overlay; returns
/// once it exists (or why it could not be made). Logs `anim: ready`.
pub fn start() -> Result<Animator, String> {
    let (commands, received) = mpsc::channel();
    let (answer, answers) = mpsc::channel();
    let (made, overlay) = mpsc::channel();
    let wanted = Arc::new(AtomicU64::new(0));
    let thumbnail = Arc::new(Mutex::new(None));
    let shared = (Arc::clone(&wanted), Arc::clone(&thumbnail));
    thread::Builder::new()
        .name("animation".to_owned())
        .spawn(move || run(received, answer, made, shared.0, shared.1))
        .map_err(|e| format!("no animation thread: {e}"))?;
    let overlay = match overlay.recv_timeout(START_WAIT) {
        Ok(made) => made?,
        Err(_) => return Err(format!("no overlay within {} ms", START_WAIT.as_millis())),
    };
    log!("anim: ready overlay={overlay:#x} us={}", log::micros());
    Ok(Animator {
        overlay,
        commands,
        answers,
        seq: Cell::new(0),
        wanted,
        thumbnail,
    })
}

impl Animator {
    fn overlay(&self) -> HWND {
        HWND(self.overlay as *mut _)
    }

    /// Hands the animation thread a command and wakes it.
    fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "the animation thread is gone".to_owned())?;
        // SAFETY: posting to the overlay; a window that is gone just fails.
        unsafe { PostMessageW(self.overlay(), WAKE, WPARAM(0), LPARAM(0)) }
            .map_err(|e| format!("cannot wake the animation thread: {e}"))
    }

    /// The freeze-frame: the overlay covering `monitor`, with `hwnd`'s
    /// live thumbnail drawn exactly at `at` (its frame on screen), shown
    /// without activation. Returns once it is on screen, or after
    /// [`FREEZE_WAIT`] at most: then it is given up (taken down at once
    /// if it comes up after all) and the error says why. The thread logs
    /// `anim: shown`; a failure or a give-up is logged here, once.
    pub fn freeze(&self, hwnd: HWND, at: Rect, monitor: Rect) -> Result<(), String> {
        let key = hwnd.0 as isize;
        let seq = self.seq.get() + 1;
        self.seq.set(seq);
        self.wanted.store(seq, Ordering::SeqCst);
        let asked = Instant::now();
        let outcome = self
            .send(Command::Freeze {
                seq,
                source: key,
                at,
                monitor,
                asked,
            })
            .and_then(|()| self.answer(seq, asked + FREEZE_WAIT));
        if let Err(why) = &outcome {
            self.wanted.store(0, Ordering::SeqCst);
            let _ = self.send(Command::Release { seq, at_once: true });
            log!(
                "anim: failed hwnd={key:#x} us={}: {why}; instant",
                log::micros()
            );
        }
        outcome
    }

    /// Waits until `end` for the answer to freeze `seq`; answers to
    /// freezes given up earlier are dropped.
    fn answer(&self, seq: u64, end: Instant) -> Result<(), String> {
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.answers.recv_timeout(left) {
                Ok((answered, outcome)) if answered == seq => return outcome,
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "not on screen within {} ms",
                        FREEZE_WAIT.as_millis()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("the animation thread is gone".to_owned());
                }
            }
        }
    }

    /// Takes the freeze-frame down: two compositor frames from now (the
    /// switch made before this call is on screen by then), hidden and the
    /// thumbnail unregistered; the thread logs `anim: hidden`. Does not
    /// wait. Nothing up: nothing happens.
    pub fn release(&self) {
        // A thread that is gone took its overlay with it.
        let _ = self.send(Command::Release {
            seq: self.seq.get(),
            at_once: false,
        });
    }

    /// Whether the overlay is on screen.
    pub fn is_up(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowVisible(self.overlay()) }.as_bool()
    }

    /// The engine's watchdog, when its timer fires (`newest`: when the
    /// newest freeze was asked for). A freeze-frame whose thumbnail is
    /// still registered [`WATCHDOG`] after it was asked for is taken down
    /// from here, without waiting for the animation thread, which may hang
    /// in a DWM call: its thumbnail is unregistered, so the overlay, which
    /// has no content of its own, draws nothing at once; the thread is
    /// told to hide it (freeze `seq`'s, never a newer one). Logged once. A
    /// younger freeze-frame is left alone (see [`motion::watchdog`]).
    /// Returns when to look again: `None` once nothing is left to guard.
    pub fn watchdog(&self, newest: Instant) -> Option<Duration> {
        let verdict = |up: Option<&Thumbnail>| {
            motion::watchdog(up.map(|t| t.asked.elapsed()), newest.elapsed(), WATCHDOG)
        };
        let taken = {
            let mut slot = lock(&self.thumbnail);
            match verdict(slot.as_ref()) {
                Watchdog::TakeDown => slot.take(),
                Watchdog::Wait(left) => return Some(left),
                Watchdog::Done => return None,
            }
        };
        if let Some(thumbnail) = taken {
            // SAFETY: a thumbnail of this process, taken out of the shared
            // slot, so it is unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(thumbnail.handle) };
            let _ = self.send(Command::Release {
                seq: thumbnail.seq,
                at_once: true,
            });
            log!(
                "anim: watchdog hwnd={:#x} us={}: still up {} ms after the freeze; taken down",
                thumbnail.source,
                log::micros(),
                WATCHDOG.as_millis()
            );
        }
        match verdict(None) {
            Watchdog::Wait(left) => Some(left),
            Watchdog::TakeDown | Watchdog::Done => None,
        }
    }

    /// Ends the animation thread: the overlay is taken down and destroyed.
    /// Does not wait.
    pub fn stop(&self) {
        self.wanted.store(0, Ordering::SeqCst);
        let _ = self.send(Command::Stop);
        log!("anim: stopped us={}", log::micros());
    }
}

/// The window's frame on screen as DWM draws it (its extended frame
/// bounds: what a thumbnail of it shows, without the invisible resize
/// borders), in physical pixels; `None` if DWM does not say.
pub fn frame_bounds(hwnd: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: plain query into a RECT that outlives it.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
    }
    .ok()?;
    Some(from_rect(rect))
}

/// The monitor the window is on (the nearest one), in physical pixels.
pub fn monitor_of(hwnd: HWND) -> Option<Rect> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `info` outlives them.
    let found = unsafe {
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
    };
    found.then(|| from_rect(info.rcMonitor))
}

fn from_rect(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn to_rect(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ------------------------------------------------------ animation thread

/// The animation thread: makes the overlay, says so on `made`, then runs
/// the commands it is woken for until [`Command::Stop`] (or the engine's
/// side is gone). It pumps messages all along, so Windows' messages to
/// the overlay never wait.
fn run(
    commands: Receiver<Command>,
    answers: Sender<(u64, Result<(), String>)>,
    made: Sender<Result<isize, String>>,
    wanted: Arc<AtomicU64>,
    thumbnail: Arc<Mutex<Option<Thumbnail>>>,
) {
    // Physical pixels, whatever the process was given (its manifest asks
    // for the same).
    // SAFETY: plain call for this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let window = match create_overlay() {
        Ok(window) => window,
        Err(e) => {
            let _ = made.send(Err(e));
            return;
        }
    };
    let _ = made.send(Ok(window.0 as isize));
    let mut overlay = Overlay {
        window,
        thumbnail,
        wanted,
        shown: None,
    };
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call; 0 is WM_QUIT, -1 an error.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.hwnd == window && msg.message == WM_TIMER && msg.wParam.0 == GUARD_TIMER {
            overlay.expire();
            continue;
        }
        if msg.hwnd != window || msg.message != WAKE {
            // SAFETY: dispatches the message GetMessageW just filled in.
            unsafe { DispatchMessageW(&msg) };
            continue;
        }
        loop {
            match commands.try_recv() {
                Ok(Command::Freeze {
                    seq,
                    source,
                    at,
                    monitor,
                    asked,
                }) => {
                    let outcome = overlay.freeze(seq, HWND(source as *mut _), at, monitor, asked);
                    let _ = answers.send((seq, outcome));
                }
                Ok(Command::Release { seq, at_once }) => overlay.release(seq, at_once),
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    overlay.hide();
                    // SAFETY: the overlay, on the thread that made it.
                    let _ = unsafe { DestroyWindow(window) };
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
}

/// The overlay as the animation thread keeps it.
struct Overlay {
    window: HWND,
    thumbnail: Arc<Mutex<Option<Thumbnail>>>,
    wanted: Arc<AtomicU64>,
    /// The freeze-frame up: its freeze's number and the window it shows
    /// (an `HWND`'s value).
    shown: Option<(u64, isize)>,
}

impl Overlay {
    /// Puts `source`'s thumbnail up at `at` on the overlay, sized to
    /// `monitor`, and waits for the compositor to show it. Any failure
    /// leaves nothing up and says which step failed.
    fn freeze(
        &mut self,
        seq: u64,
        source: HWND,
        at: Rect,
        monitor: Rect,
        asked: Instant,
    ) -> Result<(), String> {
        // One freeze-frame at a time.
        self.hide();
        // SAFETY: calls on the overlay, on its own thread; `props`
        // outlives the call that reads it.
        unsafe {
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                monitor.left,
                monitor.top,
                monitor.right - monitor.left,
                monitor.bottom - monitor.top,
                SWP_NOACTIVATE,
            )
            .map_err(|e| format!("place the overlay: {e}"))?;
            let registered = DwmRegisterThumbnail(self.window, source)
                .map_err(|e| format!("register the thumbnail: {e}"))?;
            *lock(&self.thumbnail) = Some(Thumbnail {
                seq,
                source: source.0 as isize,
                asked,
                handle: registered,
            });
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: to_rect(at.relative_to(monitor)),
                opacity: 255,
                fVisible: TRUE,
                fSourceClientAreaOnly: false.into(),
                ..Default::default()
            };
            if let Err(e) = DwmUpdateThumbnailProperties(registered, &props) {
                self.hide();
                return Err(format!("place the thumbnail: {e}"));
            }
            if self.wanted.load(Ordering::SeqCst) != seq {
                // The engine gave up on it meanwhile: never shown.
                self.hide();
                return Err("given up".to_owned());
            }
            let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            self.shown = Some((seq, source.0 as isize));
            // The guard: see `expire`. A guard that cannot be set leaves
            // the engine's watchdog.
            SetTimer(self.window, GUARD_TIMER, WATCHDOG.as_millis() as u32, None);
            if let Err(e) = DwmFlush() {
                self.hide();
                return Err(format!("wait for the compositor: {e}"));
            }
        }
        log!(
            "anim: shown hwnd={:#x} us={} in_us={}",
            source.0 as isize,
            log::micros(),
            asked.elapsed().as_micros()
        );
        Ok(())
    }

    /// Freeze `seq`'s freeze-frame (or an older one) down: two compositor
    /// frames (none if `at_once`), then hidden and unregistered; logs
    /// `anim: hidden` if this took it down (not if the engine's watchdog
    /// did first: one take-down, one line). A newer one stays up: the
    /// release is not for it.
    fn release(&mut self, seq: u64, at_once: bool) {
        let Some((up, shown)) = self.shown else {
            self.hide();
            return;
        };
        if up > seq {
            return;
        }
        if !at_once {
            // SAFETY: plain calls; each waits for the next composed frame.
            let _ = unsafe { DwmFlush() };
            let _ = unsafe { DwmFlush() };
        }
        if self.hide() {
            log!("anim: hidden hwnd={shown:#x} us={}", log::micros());
        }
    }

    /// The guard: a freeze-frame still up [`WATCHDOG`] after it went up is
    /// taken down from here, released or not. The engine's watchdog cannot
    /// do that while the engine is still busy with the enter (stuck in a
    /// desktop call, say): this one can. Logs `anim: watchdog` if this took
    /// it down (not if the engine's watchdog did first).
    fn expire(&mut self) {
        let Some((_, shown)) = self.shown else {
            self.hide();
            return;
        };
        if self.hide() {
            log!(
                "anim: watchdog hwnd={shown:#x} us={}: still up {} ms after it went up; taken down",
                log::micros(),
                WATCHDOG.as_millis()
            );
        }
    }

    /// Hidden at once, the thumbnail unregistered. Returns whether this
    /// took the thumbnail down (`false`: none was registered, or the
    /// engine's watchdog took it first).
    fn hide(&mut self) -> bool {
        self.shown = None;
        // SAFETY: the overlay, on its own thread; a thumbnail taken out of
        // the shared slot is unregistered once.
        unsafe {
            let _ = KillTimer(self.window, GUARD_TIMER);
            let _ = ShowWindow(self.window, SW_HIDE);
            let taken = lock(&self.thumbnail).take();
            if let Some(thumbnail) = taken {
                let _ = DwmUnregisterThumbnail(thumbnail.handle);
            }
            taken.is_some()
        }
    }
}

/// Makes the overlay, hidden, on this thread: research's first recipe
/// (`GWL_EXSTYLE` reads `0x082800A8`). Click-through: layered and
/// transparent. Never activated, no taskbar button, not in Alt+Tab: a
/// non-activating tool window. On top of every other window while it is
/// shown. No content of its own, and opaque wherever a thumbnail is drawn.
fn create_overlay() -> Result<HWND, String> {
    // SAFETY: static class name and title; `overlay_proc` matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: instance.into(),
            lpszClassName: OVERLAY_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!(
                "register the overlay class: {}",
                windows::core::Error::from_win32()
            ));
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
                | WS_EX_LAYERED
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOPMOST,
            OVERLAY_CLASS,
            w!("wingspan overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create the overlay: {e}"))?;
        // A layered window shows nothing until it has its attributes.
        if let Err(e) = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA) {
            let _ = DestroyWindow(window);
            return Err(format!("overlay attributes: {e}"));
        }
        Ok(window)
    }
}

/// The overlay's procedure: it keeps its size when the monitor's scale
/// changes (it is placed anew for every freeze-frame); the rest is
/// Windows' default.
extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_GETDPISCALEDSIZE => LRESULT(1),
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
