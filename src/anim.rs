//! The overlay (PRD section 5): a DWM thumbnail the shell never cloaks; the engine never waits.

use std::sync::atomic::{AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, TRUE,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TIMING_INFO, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    DwmFlush, DwmGetCompositionTimingInfo, DwmGetWindowAttribute, DwmRegisterThumbnail,
    DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ANIMATIONINFO, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClassNameW,
    GetMessageW, HWND_TOPMOST, IsWindowVisible, KillTimer, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW,
    PostMessageW, RegisterClassW, SPI_GETANIMATION, SPI_GETCLIENTAREAANIMATION, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, WM_APP,
    WM_DPICHANGED, WM_GETDPISCALEDSIZE, WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::log;
use crate::motion::{self, Event, Grow, Rect, WindowsAnimates};

/// 60 Hz if DWM won't say: the longest usual interval (longer only puts the grow further ahead).
const FRAME_GUESS: Duration = Duration::from_micros(16_667);

/// The end-to-end driver looks for this class.
pub const OVERLAY_CLASS: PCWSTR = w!("wingspan-overlay");

/// PRD section 5: the overlay goes within about a second, by the engine's watchdog or the guard.
pub const WATCHDOG: Duration = Duration::from_millis(1000);

/// `wParam` says what (see [`news`]), `lParam` the animation's number; `WM_APP + 1..4`, `+ 6` used.
pub const WM_ANIM: u32 = WM_APP + 5;

/// Posted to the overlay: commands are waiting in the channel.
const WAKE: u32 = WM_APP + 4;

/// The animation thread's guard timer on the overlay (see `Overlay::expire`).
const GUARD_TIMER: usize = 1;

/// [`WM_ANIM`]'s `wParam` values.
const UP: usize = 1;
const AT_END: usize = 2;
const DONE: usize = 3;
const FAILED: usize = 4;

/// `None` if not one of [`WM_ANIM`]'s values.
pub fn news(wparam: usize) -> Option<Event> {
    match wparam {
        UP => Some(Event::Up),
        AT_END => Some(Event::AtEnd),
        DONE => Some(Event::Done),
        FAILED => Some(Event::Failed),
        _ => None,
    }
}

/// What the engine asks of the animation thread.
enum Command {
    /// Grow `source`'s thumbnail from `from` to `to` over `monitor`; maximized at `event_at`.
    Enter {
        seq: u64,
        source: isize,
        from: Rect,
        to: Rect,
        monitor: Rect,
        event_at: Instant,
        asked: Instant,
    },
    /// `source`'s thumbnail exactly at `at` over `monitor`: a freeze-frame.
    Leave {
        seq: u64,
        source: isize,
        at: Rect,
        monitor: Rect,
        asked: Instant,
    },
    /// Enter `seq`'s window is on its own desktop; creating, naming and moving took `took`.
    Moved { seq: u64, took: Duration },
    /// The switch of `seq` is made: down two compositor frames from now.
    Switched { seq: u64 },
    /// The engine ended `seq` (or anything older still up): down at once.
    Abort { seq: u64 },
    /// Down at once, and end the thread.
    Stop,
}

/// Shared so the engine can unregister it at once; whoever takes it from the slot unregisters it.
#[derive(Clone, Copy)]
struct Thumbnail {
    seq: u64,
    handle: isize,
}

/// The animation thread's state, for the engine.
const STARTING: u8 = 0;
const READY: u8 = 1;
const UNAVAILABLE: u8 = 2;

struct Shared {
    /// The overlay (an `HWND`'s value), once made.
    overlay: AtomicIsize,
    /// [`STARTING`], [`READY`] or [`UNAVAILABLE`].
    status: AtomicU8,
    /// The animation the engine still wants (0: none); the thread never shows one given up on.
    wanted: AtomicU64,
    thumbnail: Mutex<Option<Thumbnail>>,
}

/// The engine's side of the overlay; lives on the engine thread.
pub struct Animator {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    seq: std::cell::Cell<u64>,
    /// The animation thread, until [`Animator::stop`] has waited for it.
    thread: std::cell::Cell<Option<thread::JoinHandle<()>>>,
}

/// How long a stop waits for the animation thread to end; one stuck in DWM is left behind.
const STOP_WITHIN: Duration = Duration::from_millis(250);

/// Returns at once; until the thread says it is ready, enters and leaves are instant.
pub fn start(engine: HWND) -> Animator {
    let (commands, received) = mpsc::channel();
    let shared = Arc::new(Shared {
        overlay: AtomicIsize::new(0),
        status: AtomicU8::new(STARTING),
        wanted: AtomicU64::new(0),
        thumbnail: Mutex::new(None),
    });
    let theirs = Arc::clone(&shared);
    let engine = engine.0 as isize;
    let spawned = thread::Builder::new()
        .name("animation".to_owned())
        .spawn(move || run(engine, received, theirs));
    if let Err(e) = &spawned {
        log!("anim: unavailable: no animation thread: {e}; enters stay instant");
        shared.status.store(UNAVAILABLE, Ordering::SeqCst);
    }
    Animator {
        shared,
        commands,
        seq: std::cell::Cell::new(0),
        thread: std::cell::Cell::new(spawned.ok()),
    }
}

impl Animator {
    fn overlay(&self) -> HWND {
        HWND(self.shared.overlay.load(Ordering::SeqCst) as *mut _)
    }

    /// Whether the overlay exists: animations can be asked for.
    pub fn ready(&self) -> bool {
        self.shared.status.load(Ordering::SeqCst) == READY
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "the animation thread is gone".to_owned())?;
        // SAFETY: posting to the overlay; a window that is gone just fails.
        unsafe { PostMessageW(self.overlay(), WAKE, WPARAM(0), LPARAM(0)) }
            .map_err(|e| format!("cannot wake the animation thread: {e}"))
    }

    /// A new animation's number, wanted from now on, and when it was asked for.
    fn next(&self) -> Result<(u64, Instant), String> {
        if !self.ready() {
            return Err("the overlay is not made yet".to_owned());
        }
        let seq = self.seq.get() + 1;
        self.seq.set(seq);
        self.shared.wanted.store(seq, Ordering::SeqCst);
        Ok((seq, Instant::now()))
    }

    /// Does not wait; its start depends on `event_at` ([`motion::Grow`]); on error nothing happens.
    pub fn enter(
        &self,
        hwnd: HWND,
        from: Rect,
        to: Rect,
        monitor: Rect,
        event_at: Instant,
    ) -> Result<(u64, Instant), String> {
        let (seq, asked) = self.next()?;
        self.send(Command::Enter {
            seq,
            source: hwnd.0 as isize,
            from,
            to,
            monitor,
            event_at,
            asked,
        })
        .inspect_err(|_| self.shared.wanted.store(0, Ordering::SeqCst))?;
        Ok((seq, asked))
    }

    /// A freeze-frame of `hwnd` exactly on its frame `at`; as [`Self::enter`].
    pub fn leave(&self, hwnd: HWND, at: Rect, monitor: Rect) -> Result<(u64, Instant), String> {
        let (seq, asked) = self.next()?;
        self.send(Command::Leave {
            seq,
            source: hwnd.0 as isize,
            at,
            monitor,
            asked,
        })
        .inspect_err(|_| self.shared.wanted.store(0, Ordering::SeqCst))?;
        Ok((seq, asked))
    }

    /// The window is cloaked on its desktop: the grow need not stay ahead of Windows' maximize now.
    pub fn moved(&self, seq: u64, took: Duration) {
        let _ = self.send(Command::Moved { seq, took });
    }

    /// The overlay goes two compositor frames from now (`DONE`).
    pub fn switched(&self, seq: u64) {
        let _ = self.send(Command::Switched { seq });
    }

    /// From the engine's thread without waiting (the animation thread may hang in DWM); true if up.
    pub fn take_down(&self, seq: u64) -> bool {
        // Not wanted first, then the slot: a thread that saw it wanted already filled the slot.
        let _ = self
            .shared
            .wanted
            .compare_exchange(seq, 0, Ordering::SeqCst, Ordering::SeqCst);
        let taken = {
            let mut slot = lock(&self.shared.thumbnail);
            match *slot {
                Some(thumbnail) if thumbnail.seq <= seq => slot.take(),
                _ => None,
            }
        };
        if let Some(thumbnail) = taken {
            // SAFETY: a thumbnail of this process, taken out of the shared slot: unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(thumbnail.handle) };
        }
        let _ = self.send(Command::Abort { seq });
        taken.is_some()
    }

    pub fn is_up(&self) -> bool {
        // SAFETY: plain query.
        unsafe { IsWindowVisible(self.overlay()) }.as_bool()
    }

    /// Ends the animation thread, the overlay with it, waiting at most [`STOP_WITHIN`] for it.
    pub fn stop(&self) {
        self.shared.wanted.store(0, Ordering::SeqCst);
        let _ = self.send(Command::Stop);
        if let Some(animation) = self.thread.take() {
            let give_up = Instant::now() + STOP_WITHIN;
            while !animation.is_finished() && Instant::now() < give_up {
                thread::sleep(Duration::from_millis(5));
            }
            if animation.is_finished() {
                let _ = animation.join();
            } else {
                log!(
                    "anim: the animation thread is still busy after {} ms; not waited for",
                    STOP_WITHIN.as_millis()
                );
            }
        }
        log!("anim: stopped us={}", log::micros());
    }
}

/// Extended frame bounds (what a thumbnail shows, no invisible borders); `None` if DWM won't say.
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

/// A window DWM says nothing about counts as cloaked.
pub fn cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: plain query into a u32 that outlives it.
    let asked = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
    };
    asked.is_err() || cloaked != 0
}

/// `SPI_GETCLIENTAREAANIMATION` and `SPI_GETANIMATION`, read at each enter; unknown counts as on.
pub fn windows_animates() -> WindowsAnimates {
    let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let mut effects = TRUE;
    // SAFETY: plain query into a BOOL that outlives it.
    let effects_asked = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut effects as *mut BOOL).cast()),
            none,
        )
    };
    let size = size_of::<ANIMATIONINFO>() as u32;
    let mut min_max = ANIMATIONINFO {
        cbSize: size,
        iMinAnimate: 1,
    };
    // SAFETY: plain query into an ANIMATIONINFO that outlives it, its size given as Windows asks.
    let min_max_asked = unsafe {
        SystemParametersInfoW(
            SPI_GETANIMATION,
            size,
            Some((&mut min_max as *mut ANIMATIONINFO).cast()),
            none,
        )
    };
    WindowsAnimates {
        effects: effects_asked.is_err() || effects.as_bool(),
        min_max: min_max_asked.is_err() || min_max.iMinAnimate != 0,
    }
}

/// Empty if Windows does not say.
pub fn class_of(hwnd: HWND) -> String {
    let mut name = [0u16; 256];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    String::from_utf16_lossy(&name[..usize::try_from(len).unwrap_or(0)])
}

/// The nearest monitor's rect, in physical pixels.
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

fn show(r: Rect) -> String {
    format!("{},{},{},{}", r.left, r.top, r.right, r.bottom)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Pumps messages throughout so Windows' messages to the overlay never wait; a rect per frame.
fn run(engine: isize, commands: Receiver<Command>, shared: Arc<Shared>) {
    // SAFETY: plain call for this thread. Physical pixels, whatever the process was given.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let window = match create_overlay() {
        Ok(window) => window,
        Err(e) => {
            log!("anim: unavailable: {e}; enters stay instant");
            shared.status.store(UNAVAILABLE, Ordering::SeqCst);
            return;
        }
    };
    shared.overlay.store(window.0 as isize, Ordering::SeqCst);
    shared.status.store(READY, Ordering::SeqCst);
    log!(
        "anim: ready overlay={:#x} us={}",
        window.0 as isize,
        log::micros()
    );
    let mut overlay = Overlay {
        window,
        engine: HWND(engine as *mut _),
        shared,
        running: None,
        flusher: Flusher::start(),
    };
    let mut msg = MSG::default();
    loop {
        // The channel is drained every turn, not only on a wake-up.
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    overlay.cut("wingspan stops", false);
                    // SAFETY: the overlay, on the thread that made it.
                    let _ = unsafe { DestroyWindow(window) };
                    return;
                }
                Ok(command) => overlay.command(command),
                Err(TryRecvError::Empty) => break,
            }
        }
        if overlay.growing() {
            overlay.frame();
            // SAFETY: `msg` outlives each call. Drains what came meanwhile, without waiting.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                overlay.message(&msg);
            }
        } else {
            // SAFETY: `msg` outlives the call; 0 is WM_QUIT, -1 an error.
            if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
                return;
            }
            overlay.message(&msg);
        }
    }
}

/// What an animation is to show, before it is up.
enum Plan {
    /// A grow from `from` to `to`, of a maximize reported at `event_at`.
    Enter {
        from: Rect,
        to: Rect,
        event_at: Instant,
    },
    /// A freeze-frame at `at`.
    Leave { at: Rect },
}

enum Kind {
    /// A grow from `from` to `to`.
    Enter {
        grow: Grow,
        from: Rect,
        to: Rect,
        event_at: Instant,
        /// The compositor's frame interval.
        frame: Duration,
        /// When its first rectangle was worked out, since `event_at`.
        drawn: Duration,
        /// The grow's progress in its first frame.
        start: f64,
        /// When the grow reached `to` (`AT_END` was posted).
        reached: Option<Instant>,
        /// Every rectangle drawn (bounded: the guard ends an animation a second after it came up).
        frames: Vec<Rect>,
    },
    /// A freeze-frame at `at`.
    Leave { at: Rect },
}

/// DWM's running frame and refresh counts: a compositor keeping up composes one per refresh.
#[derive(Debug, Clone, Copy)]
struct Counts {
    composed: u64,
    refreshes: u64,
}

fn timing() -> Option<DWM_TIMING_INFO> {
    let mut info = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query into a struct that outlives it; the window must be null (Windows 8.1+).
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut info) }.ok()?;
    Some(info)
}

fn counts() -> Option<Counts> {
    timing().map(|info| Counts {
        composed: info.cFrame,
        refreshes: info.cRefresh,
    })
}

/// `composed=… refreshes=…` between `up` and `end` (`?` if DWM did not say).
fn composed_between(up: Option<Counts>, end: Option<Counts>) -> String {
    match (up, end) {
        (Some(up), Some(end)) => format!(
            "composed={} refreshes={}",
            end.composed.saturating_sub(up.composed),
            end.refreshes.saturating_sub(up.refreshes)
        ),
        _ => "composed=? refreshes=?".to_owned(),
    }
}

impl Kind {
    /// An enter's grow counts from the maximize's event, per compositor frame ([`motion::Grow`]).
    fn first(plan: Plan) -> Kind {
        match plan {
            Plan::Enter { from, to, event_at } => {
                let frame = frame_interval();
                let drawn = event_at.elapsed();
                let mut grow = Grow::new(drawn, frame);
                let start = grow.at(drawn);
                Kind::Enter {
                    grow,
                    from,
                    to,
                    event_at,
                    frame,
                    drawn,
                    start,
                    reached: None,
                    frames: vec![motion::lerp_rect(from, to, start)],
                }
            }
            Plan::Leave { at } => Kind::Leave { at },
        }
    }

    /// The rectangle of its first frame.
    fn first_rect(&self) -> Rect {
        match self {
            Kind::Enter { from, frames, .. } => frames.first().copied().unwrap_or(*from),
            Kind::Leave { at } => *at,
        }
    }
}

/// As DWM says (its refresh rate), or [`FRAME_GUESS`].
fn frame_interval() -> Duration {
    let Some(info) = timing() else {
        return FRAME_GUESS;
    };
    let rate = info.rateRefresh;
    let (per, seconds) = (rate.uiNumerator, rate.uiDenominator);
    if per == 0 || seconds == 0 {
        return FRAME_GUESS;
    }
    Duration::from_secs_f64(f64::from(seconds) / f64::from(per))
}

/// The animation on screen.
struct Running {
    seq: u64,
    /// The window it shows (an `HWND`'s value).
    source: isize,
    monitor: Rect,
    shown: Instant,
    kind: Kind,
    /// An enter's: how long the engine took to create, name and move to the desktop (`MOVED`).
    moved_in: Option<Duration>,
    /// An enter's DWM counts just before the overlay showed, and when the grow reached its end.
    counts_up: Option<Counts>,
    counts_end: Option<Counts>,
}

impl Running {
    fn what(&self) -> &'static str {
        match self.kind {
            Kind::Enter { .. } => "enter",
            Kind::Leave { .. } => "leave",
        }
    }

    /// What it drew, for its last log line: `frames=… … up_ms=…`.
    fn story(&self) -> String {
        let up_ms = self.shown.elapsed().as_millis();
        match &self.kind {
            Kind::Enter {
                from,
                to,
                event_at,
                reached,
                frames,
                ..
            } => {
                let times = match reached {
                    Some(at) => format!(
                        " grow_ms={} ms={}",
                        at.duration_since(self.shown).as_millis(),
                        at.duration_since(*event_at).as_millis()
                    ),
                    None => String::new(),
                };
                let move_ms = self
                    .moved_in
                    .map_or_else(|| "?".to_owned(), |d| d.as_millis().to_string());
                // A grow cut short: what was composed until now.
                let composed = composed_between(self.counts_up, self.counts_end.or_else(counts));
                format!(
                    "frames={}{times} up_ms={up_ms} move_ms={move_ms} {composed} monotonic={} reached={} from={} to={}",
                    frames.len(),
                    motion::monotonic(frames, *from, *to),
                    frames.last() == Some(to),
                    show(*from),
                    show(*to)
                )
            }
            Kind::Leave { at } => format!("up_ms={up_ms} at={}", show(*at)),
        }
    }
}

/// The overlay as the animation thread keeps it.
struct Overlay {
    window: HWND,
    /// wingspan's window: the thread's messages go there.
    engine: HWND,
    shared: Arc<Shared>,
    running: Option<Running>,
    /// Waits on the compositor in its own thread ([`Overlay::composed`]); `None` if not started.
    flusher: Option<Flusher>,
}

/// Waits for the compositor (`DwmFlush`) so the animation thread keeps placing the thumbnail.
struct Flusher {
    /// Asks for one wait; the number comes back with its answer.
    ask: Sender<u64>,
    answers: Receiver<(u64, Result<(), String>)>,
    /// The last wait asked for.
    asked: u64,
}

impl Flusher {
    fn start() -> Option<Flusher> {
        let (ask, asks) = mpsc::channel::<u64>();
        let (answer, answers) = mpsc::channel();
        thread::Builder::new()
            .name("compositor wait".to_owned())
            .spawn(move || {
                for n in asks {
                    // SAFETY: plain call; waits for the next frame, which shows what we placed.
                    let done = unsafe { DwmFlush() }.map_err(|e| e.to_string());
                    if answer.send((n, done)).is_err() {
                        return;
                    }
                }
            })
            .inspect_err(|e| log!("anim: no compositor-wait thread: {e}; waits block"))
            .ok()?;
        Some(Flusher {
            ask,
            answers,
            asked: 0,
        })
    }
}

impl Overlay {
    fn tell(&self, what: usize, seq: u64) {
        // SAFETY: posting to wingspan's window; one that is gone just fails.
        let _ = unsafe { PostMessageW(self.engine, WM_ANIM, WPARAM(what), LPARAM(seq as isize)) };
    }

    fn wanted(&self, seq: u64) -> bool {
        self.shared.wanted.load(Ordering::SeqCst) == seq
    }

    /// A grow is under way and has not reached its end.
    fn growing(&self) -> bool {
        matches!(
            self.running,
            Some(Running {
                kind: Kind::Enter { reached: None, .. },
                ..
            })
        )
    }

    fn message(&mut self, msg: &MSG) {
        if msg.hwnd == self.window && msg.message == WM_TIMER && msg.wParam.0 == GUARD_TIMER {
            self.expire();
        } else if msg.hwnd != self.window || msg.message != WAKE {
            // SAFETY: dispatches what Get/PeekMessageW just filled in (a wake-up needs no more).
            unsafe { DispatchMessageW(msg) };
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Enter {
                seq,
                source,
                from,
                to,
                monitor,
                event_at,
                asked,
            } => self.begin(
                seq,
                source,
                monitor,
                asked,
                Plan::Enter { from, to, event_at },
            ),
            Command::Leave {
                seq,
                source,
                at,
                monitor,
                asked,
            } => self.begin(seq, source, monitor, asked, Plan::Leave { at }),
            Command::Moved { seq, took } => {
                if let Some(running) = self.running.as_mut()
                    && running.seq == seq
                    && let Kind::Enter { grow, event_at, .. } = &mut running.kind
                {
                    grow.moved(event_at.elapsed());
                    running.moved_in = Some(took);
                }
            }
            Command::Switched { seq } => {
                if self.running.as_ref().is_some_and(|r| r.seq == seq) {
                    self.finish();
                }
            }
            Command::Abort { seq } => {
                if self.running.as_ref().is_some_and(|r| r.seq <= seq) {
                    self.cut("taken down by the engine", false);
                }
            }
            Command::Stop => {}
        }
    }

    /// A failure leaves nothing up and is `FAILED` (logged once); one given up on is dropped.
    fn begin(&mut self, seq: u64, source: isize, monitor: Rect, asked: Instant, plan: Plan) {
        // One at a time.
        self.cut("the next one came", false);
        if !self.wanted(seq) {
            return;
        }
        let made = self
            .put_up(seq, HWND(source as *mut _), monitor)
            .and_then(|()| {
                let kind = Kind::first(plan);
                self.place(kind.first_rect(), monitor, true)
                    .map_err(|e| format!("place the thumbnail: {e}"))?;
                Ok(kind)
            });
        let kind = match made {
            Ok(kind) => kind,
            Err(why) => {
                self.hide();
                if self.wanted(seq) {
                    log!(
                        "anim: failed hwnd={source:#x} us={} seq={seq}: {why}; instant",
                        log::micros()
                    );
                    self.tell(FAILED, seq);
                }
                return;
            }
        };
        if !self.wanted(seq) {
            // The engine gave up on it meanwhile: never shown.
            self.hide();
            return;
        }
        let counts_up = matches!(kind, Kind::Enter { .. }).then(counts).flatten();
        let shown = Instant::now();
        // SAFETY: the overlay, on its own thread.
        unsafe {
            let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            // The guard (see `expire`); if it cannot be set, the engine's watchdog remains.
            SetTimer(self.window, GUARD_TIMER, WATCHDOG.as_millis() as u32, None);
        }
        let ended = matches!(&kind, Kind::Enter { grow, .. } if grow.ended());
        let detail = match &kind {
            Kind::Enter {
                event_at,
                frame,
                drawn,
                start,
                ..
            } => format!(
                " what=enter since_ms={} drawn_ms={} frame_us={} start={start:.3}",
                shown.duration_since(*event_at).as_millis(),
                drawn.as_millis(),
                frame.as_micros()
            ),
            Kind::Leave { .. } => " what=leave".to_owned(),
        };
        self.running = Some(Running {
            seq,
            source,
            monitor,
            shown,
            kind,
            moved_in: None,
            counts_up,
            counts_end: None,
        });
        if let Err(e) = self.composed() {
            self.cut(&format!("wait for the compositor: {e}"), true);
            return;
        }
        log!(
            "anim: shown hwnd={source:#x} us={} seq={seq} in_us={}{detail}",
            log::micros(),
            asked.elapsed().as_micros()
        );
        self.tell(UP, seq);
        if ended || self.grow_ended() {
            self.reached();
        }
    }

    /// Whether the grow under way has reached the maximized frame.
    fn grow_ended(&self) -> bool {
        matches!(
            &self.running,
            Some(Running { kind: Kind::Enter { grow, .. }, .. }) if grow.ended()
        )
    }

    /// Keeps the thumbnail on the grow while waiting: a stalled compositor would show it behind.
    fn composed(&mut self) -> Result<(), String> {
        let keep = match &self.running {
            Some(Running {
                kind: Kind::Enter { grow, frame, .. },
                ..
            }) if !grow.is_moved() => Some(*frame),
            _ => None,
        };
        let (Some(every), Some(flusher)) = (keep, self.flusher.as_mut()) else {
            // SAFETY: plain call; it waits for the next composed frame.
            return unsafe { DwmFlush() }.map_err(|e| e.to_string());
        };
        flusher.asked += 1;
        let n = flusher.asked;
        if flusher.ask.send(n).is_err() {
            self.flusher = None;
            // SAFETY: as above.
            return unsafe { DwmFlush() }.map_err(|e| e.to_string());
        }
        loop {
            let Some(flusher) = self.flusher.as_ref() else {
                return Ok(());
            };
            match flusher.answers.recv_timeout(every) {
                // An answer to an earlier wait (cut short): not this one.
                Ok((m, _)) if m != n => {}
                Ok((_, done)) => return done,
                Err(RecvTimeoutError::Timeout) => self.keep_ahead()?,
                Err(RecvTimeoutError::Disconnected) => {
                    self.flusher = None;
                    // SAFETY: as above.
                    return unsafe { DwmFlush() }.map_err(|e| e.to_string());
                }
            }
        }
    }

    /// Moves the thumbnail to where the grow is now, if that changed; an error if it cannot.
    fn keep_ahead(&mut self) -> Result<(), String> {
        let Some(running) = self.running.as_mut() else {
            return Ok(());
        };
        let monitor = running.monitor;
        let Kind::Enter {
            grow,
            from,
            to,
            event_at,
            frames,
            ..
        } = &mut running.kind
        else {
            return Ok(());
        };
        let rect = motion::lerp_rect(*from, *to, grow.at(event_at.elapsed()));
        if frames.last() == Some(&rect) {
            return Ok(());
        }
        frames.push(rect);
        self.place(rect, monitor, false)
    }

    /// All but placing the thumbnail and showing the overlay; says which step failed.
    fn put_up(&self, seq: u64, source: HWND, monitor: Rect) -> Result<(), String> {
        // SAFETY: calls on the overlay, on its own thread.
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
            let handle = DwmRegisterThumbnail(self.window, source)
                .map_err(|e| format!("register the thumbnail: {e}"))?;
            *lock(&self.shared.thumbnail) = Some(Thumbnail { seq, handle });
        }
        Ok(())
    }

    /// `all`: every property, for the first frame; an error if taken down or DWM says no.
    fn place(&self, at: Rect, monitor: Rect, all: bool) -> Result<(), String> {
        let Some(thumbnail) = *lock(&self.shared.thumbnail) else {
            return Err("taken down by the engine".to_owned());
        };
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: if all {
                DWM_TNP_RECTDESTINATION
                    | DWM_TNP_VISIBLE
                    | DWM_TNP_OPACITY
                    | DWM_TNP_SOURCECLIENTAREAONLY
            } else {
                DWM_TNP_RECTDESTINATION
            },
            rcDestination: to_rect(at.relative_to(monitor)),
            opacity: 255,
            fVisible: TRUE,
            fSourceClientAreaOnly: false.into(),
            ..Default::default()
        };
        // SAFETY: a thumbnail of ours; `props` outlives the call; DWM refuses an unregistered one.
        unsafe { DwmUpdateThumbnailProperties(thumbnail.handle, &props) }.map_err(|e| e.to_string())
    }

    /// The next rect, for the composition that shows it ([`motion::Grow`]); `AT_END` at the end.
    fn frame(&mut self) {
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let monitor = running.monitor;
        let Kind::Enter {
            grow,
            from,
            to,
            event_at,
            frames,
            ..
        } = &mut running.kind
        else {
            return;
        };
        let rect = motion::lerp_rect(*from, *to, grow.at(event_at.elapsed()));
        let changed = frames.last() != Some(&rect);
        frames.push(rect);
        let ended = grow.ended();
        if changed && let Err(e) = self.place(rect, monitor, false) {
            self.cut(&format!("move the thumbnail: {e}"), true);
            return;
        }
        if self.composed().is_err() {
            // No compositor clock to keep to: about a frame at 60 Hz.
            thread::sleep(Duration::from_millis(16));
        }
        if ended || self.grow_ended() {
            self.reached();
        }
    }

    /// The grow is at its end: `AT_END`.
    fn reached(&mut self) {
        if let Some(running) = self.running.as_mut()
            && let Kind::Enter { reached, .. } = &mut running.kind
            && reached.is_none()
        {
            *reached = Some(Instant::now());
            running.counts_end = counts();
            let seq = running.seq;
            self.tell(AT_END, seq);
        }
    }

    /// Two compositor frames so the switch is on screen, then the overlay goes; `DONE`.
    fn finish(&mut self) {
        // SAFETY: plain calls; each waits for the next composed frame.
        let _ = unsafe { DwmFlush() };
        let _ = unsafe { DwmFlush() };
        let Some(running) = self.running.take() else {
            return;
        };
        let story = running.story();
        let mine = self.hide();
        let how = if mine { "done" } else { "cut" };
        log!(
            "anim: {} {how} hwnd={:#x} us={} seq={} {story}{}",
            running.what(),
            running.source,
            log::micros(),
            running.seq,
            if mine {
                ""
            } else {
                ": taken down by the engine"
            }
        );
        if mine {
            self.tell(DONE, running.seq);
        }
    }

    /// Its last line says `… cut`; `FAILED` if `tell` (the thread ended it itself).
    fn cut(&mut self, why: &str, tell: bool) {
        let Some(running) = self.running.take() else {
            self.hide();
            return;
        };
        let story = running.story();
        self.hide();
        log!(
            "anim: {} cut hwnd={:#x} us={} seq={} {story}: {why}",
            running.what(),
            running.source,
            log::micros(),
            running.seq
        );
        if tell {
            self.tell(FAILED, running.seq);
        }
    }

    /// The engine's watchdog cannot act while the engine is stuck (in a desktop call); this can.
    fn expire(&mut self) {
        let Some(running) = self.running.as_ref() else {
            self.hide();
            return;
        };
        let up = running.shown.elapsed();
        if up < WATCHDOG / 2 {
            // A fire for an earlier animation, posted before `KillTimer`, which leaves it.
            return;
        }
        self.cut(
            &format!(
                "watchdog: up {} ms; taken down by the animation thread",
                up.as_millis()
            ),
            true,
        );
    }

    /// Returns whether this took the thumbnail down (`false`: none, or the engine took it first).
    fn hide(&mut self) -> bool {
        // SAFETY: the overlay, on its thread; a thumbnail taken from the slot is unregistered once.
        unsafe {
            let _ = KillTimer(self.window, GUARD_TIMER);
            let _ = ShowWindow(self.window, SW_HIDE);
            let taken = lock(&self.shared.thumbnail).take();
            if let Some(thumbnail) = taken {
                let _ = DwmUnregisterThumbnail(thumbnail.handle);
            }
            taken.is_some()
        }
    }
}

/// Click-through, topmost, non-activating tool window (`GWL_EXSTYLE` reads `0x082800A8`).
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

/// Keeps its size when the monitor's scale changes (it is placed anew for every animation).
extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_GETDPISCALEDSIZE => LRESULT(1),
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
