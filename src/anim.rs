//! The overlay (PRD section 5): DWM thumbnails the shell never cloaks; the engine waits only for a slide to come up.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT,
    TRUE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TIMING_INFO, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION,
    DWM_TNP_RECTSOURCE, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DWMWA_CLOAKED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DwmFlush, DwmGetCompositionTimingInfo, DwmGetWindowAttribute,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, ClientToScreen, GetMonitorInfoW, GetStockObject, HBRUSH, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
    MonitorFromWindow, RDW_ERASE, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ANIMATIONINFO, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW,
    FindWindowW, GetClassNameW, GetMessageW, GetShellWindow, GetSystemMetrics, GetWindowRect,
    HWND_TOPMOST, IsIconic, IsWindowVisible, IsZoomed, KillTimer, LWA_ALPHA, MSG, PM_REMOVE,
    PeekMessageW, PostMessageW, RegisterClassW, SM_CMONITORS, SPI_GETANIMATION,
    SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetLayeredWindowAttributes, SetTimer, SetWindowPos,
    ShowWindow, SystemParametersInfoW, WM_APP, WM_CLOSE, WM_DPICHANGED, WM_GETDPISCALEDSIZE,
    WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::decide::{Bounds, covers};
use crate::fill::bounds;
use crate::layout::Step;
use crate::log;
pub use crate::motion::Curve;
use crate::motion::{self, Event, Grow, Pace, Rect, WindowsAnimates};

/// 60 Hz if DWM won't say: the longest usual interval (longer only puts the grow further ahead).
const FRAME_GUESS: Duration = Duration::from_micros(16_667);

/// The end-to-end driver looks for this class.
pub const OVERLAY_CLASS: PCWSTR = w!("wingspan-overlay");

/// The black under a slide's empty space: just under the overlay, as click-through as it.
pub const BACKDROP_CLASS: PCWSTR = w!("wingspan-backdrop");

/// PRD section 5: the longest from the ask to "up", then on top of its own length.
pub const WATCHDOG: Duration = Duration::from_millis(1000);

/// `wParam` says what (see [`news`]), `lParam` the animation's number; `WM_APP + 1..4`, `+ 6` used.
pub const WM_ANIM: u32 = WM_APP + 5;

/// Posted to the overlay: commands are waiting in the channel.
const WAKE: u32 = WM_APP + 4;

/// The animation thread's guard timer on the overlay (see `Overlay::expire`).
const GUARD_TIMER: usize = 1;

/// The engine's watchdog of a running slide, on wingspan's window (M8's timer range).
pub const SLIDE_TIMER: usize = 36;

/// How long a slide's switch waits for the overlay to come up; then the switch is instant.
const SLIDE_UP_WITHIN: Duration = Duration::from_millis(1000);

/// One space as a slide shows it.
#[derive(Debug, Clone, Default)]
pub struct Layer {
    /// Back to front, each at its frame on screen.
    pub windows: Vec<(HWND, Bounds)>,
    pub backdrop: Backdrop,
}

/// What shows behind a space's windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Backdrop {
    /// The shell's desktop (wallpaper and icons): a normal space.
    #[default]
    Desktop,
    /// Black: a full-screen space, or the Mac's empty one.
    Black,
}

/// A slide across one screen (`rcMonitor`): `from` goes, `to` comes in from the side `step` names.
#[derive(Debug, Clone)]
pub struct Slide {
    pub screen: Bounds,
    pub from: Layer,
    pub to: Layer,
    pub step: Step,
    pub curve: Curve,
}

/// A space for the animation thread: windows (as numbers) back to front, where each rests.
#[derive(Debug, Clone)]
struct Sheet {
    windows: Vec<(isize, Rect)>,
    black: bool,
}

impl Sheet {
    fn of(layer: Layer) -> Sheet {
        Sheet {
            windows: layer
                .windows
                .into_iter()
                .map(|(h, b)| (h.0 as isize, rect_of(b)))
                .collect(),
            black: layer.backdrop == Backdrop::Black,
        }
    }

    fn word(&self) -> &'static str {
        if self.black { "black" } else { "desktop" }
    }
}

/// A [`Slide`] the animation thread can take (no `HWND`s).
#[derive(Debug, Clone)]
struct SlidePlan {
    screen: Rect,
    from: Sheet,
    to: Sheet,
    right: bool,
    curve: Curve,
    /// Runs as soon as it is up, before its switch is made: nothing in it changes size beneath.
    at_once: bool,
}

impl SlidePlan {
    fn of(slide: Slide) -> SlidePlan {
        SlidePlan {
            screen: rect_of(slide.screen),
            from: Sheet::of(slide.from),
            to: Sheet::of(slide.to),
            right: slide.step == Step::Right,
            curve: slide.curve,
            at_once: false,
        }
    }
}

pub fn rect_of(b: Bounds) -> Rect {
    Rect {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    }
}

/// [`WM_ANIM`]'s `wParam` values.
const UP: usize = 1;
const AT_END: usize = 2;
const DONE: usize = 3;
const FAILED: usize = 4;
const LANDED: usize = 5;

/// `None` if not one of [`WM_ANIM`]'s values.
pub fn news(wparam: usize) -> Option<Event> {
    match wparam {
        UP => Some(Event::Up),
        AT_END => Some(Event::AtEnd),
        DONE => Some(Event::Done),
        FAILED => Some(Event::Failed),
        LANDED => Some(Event::Landed),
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
        /// Its title bar will go above the screen.
        hides: bool,
        asked: Instant,
        /// Under the grow, from the overlay's first frame.
        slide: Option<SlidePlan>,
    },
    /// Shrink `source`'s thumbnail from `from` to `to` over `monitor`.
    Leave {
        seq: u64,
        source: isize,
        from: Rect,
        to: Rect,
        monitor: Rect,
        asked: Instant,
        /// Home coming in under it, from the overlay's first frame.
        slide: SlidePlan,
    },
    /// Up showing `plan`'s `from` at rest; `reply` says when it is on screen, with its thumbnails' count.
    Slide {
        seq: u64,
        plan: SlidePlan,
        asked: Instant,
        reply: Sender<Result<usize, String>>,
    },
    /// The switch of slide `seq` is made beneath it: it runs if it does not yet, and goes at its end.
    Run { seq: u64 },
    /// Enter `seq`'s window is on its own desktop; creating, naming and moving took `took`.
    Moved { seq: u64, took: Duration },
    /// The switch of `seq` is made: down once its own motion is over.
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
    /// A slide's thumbnails, back to front.
    slide: Mutex<Vec<Thumbnail>>,
    /// The black under a slide (an `HWND`'s value), once made.
    backdrop: AtomicIsize,
}

/// One overlay as the engine drives it: its thread, its windows and the last animation asked of it.
struct Worker {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    /// The last animation asked of it (0: none yet), and the screen that one is on.
    seq: Cell<u64>,
    screen: Cell<Option<Rect>>,
    /// The last enter asked for with a slide, or leave.
    slid: Cell<u64>,
    /// The engine's watchdog of its slide: which, and when it must be down.
    due: Cell<Option<(u64, Instant)>>,
    /// The animation thread, until [`Animator::stop`] has waited for it.
    thread: Cell<Option<thread::JoinHandle<()>>>,
}

/// The engine's side of the overlays, one per screen (P40); lives on the engine thread.
pub struct Animator {
    workers: RefCell<Vec<Rc<Worker>>>,
    /// The last animation's number, whichever screen it is on.
    seq: Cell<u64>,
    /// wingspan's window (an `HWND`'s value): the slide watchdog's timer is on it.
    engine: isize,
}

/// How long a stop waits for the animation threads to end; one stuck in DWM is left behind.
const STOP_WITHIN: Duration = Duration::from_millis(250);

/// Returns at once; until a thread says it is ready, enters and leaves are instant.
pub fn start(engine: HWND) -> Animator {
    let animator = Animator {
        workers: RefCell::new(Vec::new()),
        seq: Cell::new(0),
        engine: engine.0 as isize,
    };
    animator.one_per_screen();
    animator
}

/// The overlay number `n` (from 1) and its thread; the first is the primary screen's.
fn start_worker(engine: isize, n: usize) -> Worker {
    let (commands, received) = mpsc::channel();
    let shared = Arc::new(Shared {
        overlay: AtomicIsize::new(0),
        status: AtomicU8::new(STARTING),
        wanted: AtomicU64::new(0),
        thumbnail: Mutex::new(None),
        slide: Mutex::new(Vec::new()),
        backdrop: AtomicIsize::new(0),
    });
    let theirs = Arc::clone(&shared);
    let spawned = thread::Builder::new()
        .name("animation".to_owned())
        .spawn(move || run(engine, n, received, theirs));
    if let Err(e) = &spawned {
        log!("anim: unavailable: no animation thread: {e}; enters stay instant");
        shared.status.store(UNAVAILABLE, Ordering::SeqCst);
    }
    Worker {
        shared,
        commands,
        seq: Cell::new(0),
        screen: Cell::new((n == 1).then(primary_screen).flatten()),
        slid: Cell::new(0),
        due: Cell::new(None),
        thread: Cell::new(spawned.ok()),
    }
}

impl Worker {
    fn overlay(&self) -> HWND {
        HWND(self.shared.overlay.load(Ordering::SeqCst) as *mut _)
    }

    fn ready(&self) -> bool {
        self.shared.status.load(Ordering::SeqCst) == READY
    }

    fn slot(&self) -> motion::Slot {
        motion::Slot {
            screen: self.screen.get(),
            // SAFETY: plain query.
            up: unsafe { IsWindowVisible(self.overlay()) }.as_bool(),
            asked: self.seq.get(),
        }
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.commands
            .send(command)
            .map_err(|_| "the animation thread is gone".to_owned())?;
        // SAFETY: posting to the overlay; a window that is gone just fails.
        unsafe { PostMessageW(self.overlay(), WAKE, WPARAM(0), LPARAM(0)) }
            .map_err(|e| format!("cannot wake the animation thread: {e}"))
    }

    /// An animation asked for; on error it is not wanted after all.
    fn ask(&self, command: Command) -> Result<(), String> {
        self.send(command)
            .inspect_err(|_| self.shared.wanted.store(0, Ordering::SeqCst))
    }

    /// From the engine's thread without waiting (the animation thread may hang in DWM); true if up.
    fn take_down(&self, seq: u64) -> bool {
        // Not wanted first, then the slot: a thread that saw it wanted already filled the slot.
        let _ = self
            .shared
            .wanted
            .compare_exchange(seq, 0, Ordering::SeqCst, Ordering::SeqCst);
        let slid: Vec<Thumbnail> = {
            let mut slot = lock(&self.shared.slide);
            let (gone, kept) = slot.iter().partition(|t| t.seq <= seq);
            *slot = kept;
            gone
        };
        if !slid.is_empty() {
            let backdrop = HWND(self.shared.backdrop.load(Ordering::SeqCst) as *mut _);
            // SAFETY: the animation thread's window. That thread hides it (`Abort`); a hide queued from here could hit the next one's.
            let _ = unsafe { SetLayeredWindowAttributes(backdrop, COLORREF(0), 0, LWA_ALPHA) };
        }
        let taken = {
            let mut slot = lock(&self.shared.thumbnail);
            match *slot {
                Some(thumbnail) if thumbnail.seq <= seq => slot.take(),
                _ => None,
            }
        };
        for thumbnail in taken.iter().chain(&slid) {
            // SAFETY: a thumbnail of this process, taken out of the shared slot: unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(thumbnail.handle) };
        }
        let _ = self.send(Command::Abort { seq });
        taken.is_some() || !slid.is_empty()
    }
}

impl Animator {
    /// An overlay for each screen there is now; a new one is ready a moment later.
    fn one_per_screen(&self) {
        // SAFETY: plain query.
        let screens = unsafe { GetSystemMetrics(SM_CMONITORS) }.max(1) as usize;
        let mut workers = self.workers.borrow_mut();
        while workers.len() < screens {
            let n = workers.len() + 1;
            workers.push(Rc::new(start_worker(self.engine, n)));
        }
    }

    /// Whether an overlay exists: animations can be asked for.
    pub fn ready(&self) -> bool {
        self.workers.borrow().iter().any(|w| w.ready())
    }

    /// The overlay whose last animation is `seq`: none once another came there.
    fn worker_of(&self, seq: u64) -> Option<Rc<Worker>> {
        let workers = self.workers.borrow();
        workers.iter().find(|w| w.seq.get() == seq).cloned()
    }

    /// A new animation's overlay and number, wanted from now on, and when it was asked for.
    fn next(&self, screen: Rect) -> Result<(Rc<Worker>, u64, Instant), String> {
        self.one_per_screen();
        let ready: Vec<Rc<Worker>> = {
            let workers = self.workers.borrow();
            workers.iter().filter(|w| w.ready()).cloned().collect()
        };
        let slots: Vec<motion::Slot> = ready.iter().map(|w| w.slot()).collect();
        let worker = motion::overlay_for(&slots, screen)
            .map(|i| Rc::clone(&ready[i]))
            .ok_or("the overlay is not made yet")?;
        let seq = self.seq.get() + 1;
        self.seq.set(seq);
        worker.seq.set(seq);
        worker.screen.set(Some(screen));
        worker.shared.wanted.store(seq, Ordering::SeqCst);
        Ok((worker, seq, Instant::now()))
    }

    /// Does not wait; its start depends on `event_at` ([`motion::Grow`]); on error nothing happens.
    pub fn enter(
        &self,
        hwnd: HWND,
        (from, to, monitor): (Rect, Rect, Rect),
        (event_at, hides): (Instant, bool),
        slide: Option<Slide>,
    ) -> Result<(u64, Instant), String> {
        let (worker, seq, asked) = self.next(monitor)?;
        let slid = slide.is_some();
        worker.ask(Command::Enter {
            seq,
            source: hwnd.0 as isize,
            from,
            to,
            monitor,
            event_at,
            hides,
            asked,
            slide: slide.map(SlidePlan::of),
        })?;
        if slid {
            worker.slid.set(seq);
        }
        Ok((seq, asked))
    }

    /// `hwnd` shrinks to its old place as home comes in; as [`Self::enter`].
    pub fn leave(
        &self,
        hwnd: HWND,
        (from, to, monitor): (Rect, Rect, Rect),
        slide: Slide,
    ) -> Result<(u64, Instant), String> {
        let (worker, seq, asked) = self.next(monitor)?;
        worker.ask(Command::Leave {
            seq,
            source: hwnd.0 as isize,
            from,
            to,
            monitor,
            asked,
            slide: SlidePlan::of(slide),
        })?;
        worker.slid.set(seq);
        Ok((seq, asked))
    }

    /// Waits until it is on screen, at most [`SLIDE_UP_WITHIN`]; an error leaves nothing up.
    fn slide(&self, plan: SlidePlan) -> Result<(u64, usize), String> {
        let (worker, seq, asked) = self.next(plan.screen)?;
        let (reply, replied) = mpsc::channel();
        worker.ask(Command::Slide {
            seq,
            plan,
            asked,
            reply,
        })?;
        match replied.recv_timeout(SLIDE_UP_WITHIN) {
            Ok(Ok(layers)) => {
                self.watch_slide(&worker, seq, WATCHDOG);
                Ok((seq, layers))
            }
            Ok(Err(e)) => Err(e),
            Err(_) => {
                worker.take_down(seq);
                Err(format!("not up within {} ms", SLIDE_UP_WITHIN.as_millis()))
            }
        }
    }

    /// The engine's watchdog of slide `seq`: down `after` from now if still up.
    fn watch_slide(&self, worker: &Worker, seq: u64, after: Duration) {
        worker.due.set(Some((seq, Instant::now() + after)));
        self.arm_slide_timer();
    }

    /// One timer for every screen's slide: it fires for the first one due.
    fn arm_slide_timer(&self) {
        let workers = self.workers.borrow();
        let Some(next) = workers
            .iter()
            .filter_map(|w| w.due.get())
            .map(|d| d.1)
            .min()
        else {
            return;
        };
        let after = next.saturating_duration_since(Instant::now());
        // SAFETY: a timer on wingspan's window, this thread's; its procedure runs in its message loop.
        unsafe {
            SetTimer(
                HWND(self.engine as *mut _),
                SLIDE_TIMER,
                u32::try_from(after.as_millis()).unwrap_or(u32::MAX).max(1),
                Some(slide_watchdog),
            )
        };
    }

    /// Every slide due is taken down; the timer goes on for the others.
    fn on_slide_timer(&self) {
        let workers: Vec<Rc<Worker>> = self.workers.borrow().clone();
        for worker in workers {
            let Some((seq, _)) = worker.due.get().filter(|d| d.1 <= Instant::now()) else {
                continue;
            };
            worker.due.set(None);
            if worker.take_down(seq) {
                log!(
                    "anim: slide cut seq={seq} us={}: watchdog; taken down by the engine",
                    log::micros()
                );
            }
        }
        self.arm_slide_timer();
    }

    /// The window is cloaked on its desktop: the grow need not stay ahead of Windows' maximize now.
    pub fn moved(&self, seq: u64, took: Duration) {
        if let Some(worker) = self.worker_of(seq) {
            let _ = worker.send(Command::Moved { seq, took });
        }
    }

    /// The switch is made (`DONE` follows): the overlay goes by itself, watched here if a slide runs under it.
    pub fn switched(&self, seq: u64) {
        let Some(worker) = self.worker_of(seq) else {
            return;
        };
        let _ = worker.send(Command::Switched { seq });
        if worker.slid.get() == seq {
            self.watch_slide(&worker, seq, WATCHDOG + Curve::In.length());
        }
    }

    /// Animation `seq` down at once; true if it was up.
    pub fn take_down(&self, seq: u64) -> bool {
        self.worker_of(seq).is_some_and(|w| w.take_down(seq))
    }

    /// Ends the animation threads, their overlays with them, waiting at most [`STOP_WITHIN`] for all.
    pub fn stop(&self) {
        let workers = self.workers.take();
        for worker in &workers {
            worker.shared.wanted.store(0, Ordering::SeqCst);
            let _ = worker.send(Command::Stop);
        }
        let give_up = Instant::now() + STOP_WITHIN;
        for animation in workers.iter().filter_map(|w| w.thread.take()) {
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

thread_local! {
    /// The engine's animator, from `watch` ([`serve`]).
    static SERVED: RefCell<Option<Rc<Animator>>> = const { RefCell::new(None) };
    /// The `animation` setting is not `off`.
    static SLIDES_ON: Cell<bool> = const { Cell::new(false) };
}

/// On the engine thread: the animator slides use (`None` once it stops), and whether the setting slides.
pub fn serve(animator: Option<Rc<Animator>>, slides: bool) {
    SERVED.set(animator);
    SLIDES_ON.set(slides);
}

fn served() -> Option<Rc<Animator>> {
    SERVED.with_borrow(|a| a.clone())
}

/// A slide would run now: the setting not `off`, the overlay made, and Windows' effects on.
pub fn slides() -> bool {
    SLIDES_ON.get() && served().is_some_and(|a| a.ready()) && windows_animates().effects
}

/// Up showing `from`, waited for; [`run_slide`] once the switch is made. `at_once`: it moves before that. An error (logged) leaves that switch instant.
pub fn slide(slide: Slide, at_once: bool) -> Result<u64, String> {
    let plan = SlidePlan {
        at_once,
        ..SlidePlan::of(slide)
    };
    served()
        .ok_or_else(|| "no animation thread".to_owned())
        .and_then(|animator| animator.slide(plan))
        .map(|(seq, _)| seq)
        .inspect_err(|e| log!("anim: slide: {e}; instant"))
}

/// Slide `seq`'s switch is made: it runs on, or from now, its `to` where it is now, and goes at its end.
pub fn run_slide(seq: u64) {
    if let Some(animator) = served()
        && let Some(worker) = animator.worker_of(seq)
    {
        let _ = worker.send(Command::Run { seq });
        animator.watch_slide(&worker, seq, WATCHDOG + Curve::In.length());
    }
}

/// Slide `seq` goes unrun: its switch was not made.
pub fn cancel_slide(seq: u64) {
    if let Some(animator) = served() {
        animator.take_down(seq);
    }
}

/// A switch's slide still running on `screen` goes at once: the space it brings in is not the one shown any more.
pub fn end_slide_on(screen: Rect) {
    let Some(animator) = served() else {
        return;
    };
    let running = animator.workers.borrow().iter().find_map(|w| {
        let (seq, _) = w.due.get()?;
        // An enter's or a leave's own slide is `slid`: the switch under it is its own.
        let switch = seq == w.seq.get() && seq != w.slid.get();
        let slot = w.slot();
        (switch && slot.up && slot.screen == Some(screen)).then_some(seq)
    });
    if let Some(seq) = running {
        animator.take_down(seq);
    }
}

/// The engine's watchdog of the slides: down if their animation thread has not taken them down itself.
extern "system" fn slide_watchdog(window: HWND, _: u32, timer: usize, _: u32) {
    // SAFETY: the timer this procedure belongs to, on wingspan's window.
    let _ = unsafe { KillTimer(window, timer) };
    if let Some(animator) = served() {
        animator.on_slide_timer();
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
    // SAFETY: plain query.
    monitor_rect(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
}

/// The primary monitor's rect: its top left corner is the origin.
fn primary_screen() -> Option<Rect> {
    // SAFETY: plain query.
    monitor_rect(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

fn monitor_rect(monitor: HMONITOR) -> Option<Rect> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain query; `info` outlives it.
    let found = unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() };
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
fn run(engine: isize, n: usize, commands: Receiver<Command>, shared: Arc<Shared>) {
    // SAFETY: plain call for this thread. Physical pixels, whatever the process was given.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let made = create_overlay(n).and_then(|window| match create_backdrop(n) {
        Ok(backdrop) => Ok((window, backdrop)),
        Err(e) => {
            // SAFETY: the overlay just made, on this thread.
            let _ = unsafe { DestroyWindow(window) };
            Err(e)
        }
    });
    let (window, backdrop) = match made {
        Ok(made) => made,
        Err(e) => {
            log!("anim: unavailable: {e}; enters stay instant");
            shared.status.store(UNAVAILABLE, Ordering::SeqCst);
            return;
        }
    };
    shared.overlay.store(window.0 as isize, Ordering::SeqCst);
    shared.backdrop.store(backdrop.0 as isize, Ordering::SeqCst);
    shared.status.store(READY, Ordering::SeqCst);
    log!(
        "anim: ready overlay={:#x} us={}",
        window.0 as isize,
        log::micros()
    );
    let mut overlay = Overlay {
        window,
        backdrop,
        engine: HWND(engine as *mut _),
        shared,
        running: None,
        slide: None,
        deadline: Instant::now(),
        flusher: Flusher::start(),
        pace: Pace::from(Instant::now(), FRAME_GUESS),
    };
    let mut msg = MSG::default();
    loop {
        // The channel is drained every turn, not only on a wake-up.
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    overlay.cut("wingspan stops", false);
                    // SAFETY: the overlay and the backdrop, on the thread that made them.
                    let _ = unsafe { DestroyWindow(window) };
                    let _ = unsafe { DestroyWindow(backdrop) };
                    return;
                }
                Ok(command) => overlay.command(command),
                Err(TryRecvError::Empty) => break,
            }
        }
        if overlay.moving() || overlay.sliding() || overlay.covering() {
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
    /// A shrink from `from` to `to`.
    Leave { from: Rect, to: Rect },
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
        /// Every rectangle drawn (bounded: the guard ends the enter).
        frames: Vec<Rect>,
    },
    /// A shrink from `from` to `to`.
    Leave {
        from: Rect,
        to: Rect,
        /// When its first frame was on screen.
        since: Instant,
        /// Every rectangle drawn (bounded: the guard ends the leave).
        frames: Vec<Rect>,
    },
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
    /// An enter's grow counts from the maximize's event, per compositor frame ([`motion::Grow`]); `covered`: nothing of the screen is seen beneath.
    fn first(plan: Plan, covered: bool) -> Kind {
        match plan {
            Plan::Enter { from, to, event_at } => {
                let frame = frame_interval();
                let drawn = event_at.elapsed();
                let mut grow = if covered {
                    Grow::covered(frame)
                } else {
                    Grow::new(drawn, frame)
                };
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
            Plan::Leave { from, to } => Kind::Leave {
                from,
                to,
                since: Instant::now(),
                frames: vec![from],
            },
        }
    }

    /// The share of its title bar out of the picture now; 0 if it does not hide (`hides`).
    fn caption_gone(&self, hides: bool) -> f64 {
        match self {
            _ if !hides => 0.0,
            Kind::Enter { grow, .. } => grow.progress(),
            Kind::Leave { since, .. } => 1.0 - motion::shrink(since.elapsed()),
        }
    }

    /// The rectangle of its first frame.
    fn first_rect(&self) -> Rect {
        let (Kind::Enter { from, frames, .. } | Kind::Leave { from, frames, .. }) = self;
        frames.first().copied().unwrap_or(*from)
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
    /// What the thumbnail draws of it now ([`shown_part`]).
    part: Option<Rect>,
    /// Its title bar goes above the screen (an enter) or comes from there (a leave).
    hides: bool,
    shown: Instant,
    kind: Kind,
    /// An enter's: how long the engine took to create, name and move to the desktop (`MOVED`).
    moved_in: Option<Duration>,
    /// An enter's DWM counts just before the overlay showed, and when the grow reached its end.
    counts_up: Option<Counts>,
    counts_end: Option<Counts>,
    /// Its switch is made: the overlay goes once the window has settled ([`Overlay::settled`]).
    switched: Option<Instant>,
    /// When its window was first seen no longer maximized after that: the app is where it was put.
    landed: Option<Instant>,
}

impl Running {
    fn what(&self) -> &'static str {
        match self.kind {
            Kind::Enter { .. } => "enter",
            Kind::Leave { .. } => "leave",
        }
    }

    /// How far what it shows is from the window beneath: more than a pixel is a jump as it goes; `?` if that is gone.
    fn off(&self) -> String {
        let (Kind::Enter { frames, .. } | Kind::Leave { frames, .. }) = &self.kind;
        let gone = self.kind.caption_gone(self.hides);
        let seen = seen(self.source, self.monitor, gone);
        seen.zip(frames.last()).map_or_else(
            || "?".to_owned(),
            |(at, &drawn)| motion::off(at, drawn, self.monitor).to_string(),
        )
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
            Kind::Leave {
                from, to, frames, ..
            } => format!(
                "frames={} up_ms={up_ms} reached={} from={} to={}",
                frames.len(),
                frames.last() == Some(to),
                show(*from),
                show(*to)
            ),
        }
    }
}

/// Which way a slide's thumbnail goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    From,
    To,
    /// The taskbar between two normal spaces: it stays.
    Fixed,
}

/// One thumbnail of a slide.
struct Part {
    handle: isize,
    window: isize,
    lane: Lane,
    /// Where it rests on the overlay: `From` on screen, `To` before it comes in.
    rest: Rect,
    /// The shell's desktop: this screen's part of it.
    source: Option<Rect>,
}

/// A slide on screen (its thumbnails also in the shared slot).
struct Sliding {
    seq: u64,
    plan: SlidePlan,
    parts: Vec<Part>,
    shown: Instant,
    /// Running since; `None`: at rest till its switch is made.
    started: Option<Instant>,
    /// Its switch is made beneath it; till then it stays, at its end too.
    made: bool,
    ended: bool,
    frames: u32,
}

/// How late a guard fire may be for an earlier arming of the timer.
pub const GUARD_SLACK: Duration = Duration::from_millis(100);

/// The overlay as the animation thread keeps it.
struct Overlay {
    window: HWND,
    /// Black, just under the overlay while a slide shows a black space.
    backdrop: HWND,
    /// wingspan's window: the thread's messages go there.
    engine: HWND,
    shared: Arc<Shared>,
    running: Option<Running>,
    slide: Option<Sliding>,
    /// When the guard fires (see `expire`).
    deadline: Instant,
    /// Waits on the compositor in its own thread ([`Overlay::composed`]); `None` if not started.
    flusher: Option<Flusher>,
    /// Of the animation on screen, or the last one.
    pace: Pace,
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

    /// A slide is running and has not reached its end.
    fn sliding(&self) -> bool {
        self.slide
            .as_ref()
            .is_some_and(|s| s.started.is_some() && !s.ended)
    }

    /// A grow or a shrink is under way and not drawn at its end yet.
    fn moving(&self) -> bool {
        match self.running.as_ref().map(|r| &r.kind) {
            Some(Kind::Enter { reached, .. }) => reached.is_none(),
            Some(Kind::Leave {
                to, since, frames, ..
            }) => since.elapsed() < Curve::In.length() || frames.last() != Some(to),
            None => false,
        }
    }

    /// The switch is made: the overlay is up only till the window has settled.
    fn covering(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.switched.is_some())
    }

    /// The overlay may go: Windows' fade of the window it moved is over ([`motion::cover_settled`]).
    fn settled(&mut self) -> bool {
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        let Some(switched) = running.switched else {
            return false;
        };
        // SAFETY: plain query; a window that is gone is not maximized.
        let landed = running.landed.is_none()
            && !unsafe { IsZoomed(HWND(running.source as *mut _)) }.as_bool();
        if landed {
            running.landed = Some(Instant::now());
        }
        let settled = motion::cover_settled(
            switched.elapsed(),
            running.landed.map(|at| at.elapsed()),
            self.deadline.saturating_duration_since(Instant::now()),
        );
        let seq = running.seq;
        if landed && matches!(running.kind, Kind::Enter { .. }) {
            self.tell(LANDED, seq);
        }
        settled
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
                hides,
                asked,
                slide,
            } => self.begin(
                seq,
                (source, monitor, asked),
                Plan::Enter { from, to, event_at },
                hides,
                slide,
            ),
            Command::Leave {
                seq,
                source,
                from,
                to,
                monitor,
                asked,
                slide,
            } => self.begin(
                seq,
                (source, monitor, asked),
                Plan::Leave { from, to },
                // Its title bar is above the screen: it comes back on the way.
                frame_bounds(HWND(source as *mut _)).is_some_and(|f| f.top < monitor.top),
                Some(slide),
            ),
            Command::Slide {
                seq,
                plan,
                asked,
                reply,
            } => self.begin_slide(seq, plan, asked, &reply),
            Command::Run { seq } => {
                if self.slide.as_ref().is_some_and(|s| s.seq == seq && !s.made) {
                    self.slide_made();
                }
            }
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
                let Some(running) = self.running.as_mut().filter(|r| r.seq == seq) else {
                    return;
                };
                running.switched = Some(Instant::now());
                if let Kind::Leave { to, .. } = &mut running.kind {
                    // Where it really went; the engine is free from here, the rest is only drawn.
                    *to = resting_frame(running.source).unwrap_or(*to);
                    self.tell(DONE, seq);
                }
            }
            Command::Abort { seq } => {
                if self.running.as_ref().is_some_and(|r| r.seq <= seq)
                    || self.slide.as_ref().is_some_and(|s| s.seq <= seq)
                {
                    self.cut("taken down by the engine", false);
                }
            }
            Command::Stop => {}
        }
    }

    /// A failure leaves nothing up and is `FAILED` (logged once); a slide's thumbnails go under the window's.
    fn begin(
        &mut self,
        seq: u64,
        (source, monitor, asked): (isize, Rect, Instant),
        plan: Plan,
        hides: bool,
        slide: Option<SlidePlan>,
    ) {
        // One at a time.
        self.cut("the next one came", false);
        if !self.wanted(seq) {
            return;
        }
        let made = slide
            .map(|slide| {
                self.prepare_slide(seq, slide)
                    .map_err(|e| format!("slide: {e}"))
            })
            .transpose()
            .and_then(|sliding| {
                self.put_up(seq, HWND(source as *mut _), monitor)?;
                let kind = Kind::first(plan, sliding.is_some());
                let part = shown_part(source, monitor, kind.caption_gone(hides), false);
                self.place(kind.first_rect(), monitor, part, true)
                    .map_err(|e| format!("place the thumbnail: {e}"))?;
                Ok((kind, sliding, part))
            });
        let (mut kind, sliding, part) = match made {
            Ok(made) => made,
            Err(why) => {
                self.hide();
                if self.wanted(seq) {
                    if why.starts_with("slide: ") {
                        log!("anim: {why}; instant");
                    } else {
                        log!(
                            "anim: failed hwnd={source:#x} us={} seq={seq}: {why}; instant",
                            log::micros()
                        );
                    }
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
        let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
        let covered = sliding
            .as_ref()
            .map(|sliding| self.show_backdrop(seq, &sliding.plan));
        if covered == Some(false) {
            match &mut kind {
                // Windows' maximize shows beneath after all.
                Kind::Enter {
                    grow,
                    event_at,
                    frame,
                    ..
                } => *grow = Grow::new(event_at.elapsed(), *frame),
                Kind::Leave { .. } => {
                    self.hide();
                    log!(
                        "anim: failed hwnd={source:#x} us={} seq={seq}: no black under it; instant",
                        log::micros()
                    );
                    self.tell(FAILED, seq);
                    return;
                }
            }
        }
        let slid = sliding.map(|sliding| Sliding {
            shown,
            made: true,
            ..sliding
        });
        let slide_line = slid.as_ref().map(|s| slide_line(s, asked));
        self.slide = slid;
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
            part,
            hides,
            shown,
            kind,
            moved_in: None,
            counts_up,
            counts_end: None,
            switched: None,
            landed: None,
        });
        if let Err(e) = self.composed() {
            self.cut(&format!("wait for the compositor: {e}"), true);
            return;
        }
        // On screen: home, and a leaving window with it, moves from here.
        let on_screen = Instant::now();
        self.pace = Pace::from(on_screen, frame_interval());
        if let Some(slide) = self.slide.as_mut() {
            slide.started = Some(on_screen);
        }
        let mut length = motion::ENTER_LENGTH;
        if let Some(Running {
            kind: Kind::Leave { since, .. },
            ..
        }) = self.running.as_mut()
        {
            *since = on_screen;
            length = Curve::In.length();
        }
        // Here, not in the engine: busy, it hears "up" before its own watchdog.
        if asked.elapsed() >= WATCHDOG {
            self.cut("not up within a second", true);
            return;
        }
        log!(
            "anim: shown hwnd={source:#x} us={} seq={seq} in_us={}{detail}",
            log::micros(),
            asked.elapsed().as_micros()
        );
        if let Some(line) = slide_line {
            log!("{line}");
        }
        // From "up", as the engine's.
        self.arm_guard(WATCHDOG + length);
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
        let part = running.part;
        self.place(rect, monitor, part, false)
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

    /// `part`: of the window's picture ([`shown_part`]); `all`: every property, for the first frame; an error if taken down or DWM says no.
    fn place(&self, at: Rect, monitor: Rect, part: Option<Rect>, all: bool) -> Result<(), String> {
        let Some(thumbnail) = *lock(&self.shared.thumbnail) else {
            return Err("taken down by the engine".to_owned());
        };
        let mut flags = DWM_TNP_RECTDESTINATION;
        if all {
            flags |= DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY;
        }
        if part.is_some() {
            flags |= DWM_TNP_RECTSOURCE;
        }
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: flags,
            rcDestination: to_rect(at.relative_to(monitor)),
            rcSource: part.map(to_rect).unwrap_or_default(),
            opacity: 255,
            fVisible: TRUE,
            fSourceClientAreaOnly: false.into(),
        };
        // SAFETY: a thumbnail of ours; `props` outlives the call; DWM refuses an unregistered one.
        unsafe { DwmUpdateThumbnailProperties(thumbnail.handle, &props) }.map_err(|e| e.to_string())
    }

    /// The next rects for the composition that shows them; `AT_END` at the grow's end, [`Self::slid`] at the slide's.
    fn frame(&mut self) {
        let moved = self.moving() || self.sliding();
        let drawn = if self.moving() {
            self.step_window()
        } else {
            self.follow_part()
        };
        if !drawn {
            return;
        }
        if self.sliding() && !self.step_slide() {
            return;
        }
        if self.composed().is_err() {
            // No compositor clock to keep to: about a frame at 60 Hz.
            thread::sleep(Duration::from_millis(16));
        }
        self.pace.frame(Instant::now(), moved);
        if self.grow_ended() {
            self.reached();
        }
        if self.slide.as_ref().is_some_and(|s| {
            !s.ended
                && s.started
                    .is_some_and(|at| at.elapsed() >= s.plan.curve.length())
        }) {
            self.slid();
        }
        // Asked at each frame, also while the slide runs: the fade counts from the landing.
        if self.settled() && !self.sliding() && !self.moving() {
            self.finish();
        }
    }

    /// The window is placed anew beneath, till the overlay goes: the same of it stays seen; false if that failed (cut).
    fn follow_part(&mut self) -> bool {
        let Some(running) = self.running.as_mut() else {
            return true;
        };
        let monitor = running.monitor;
        let gone = running.kind.caption_gone(running.hides);
        let part = shown_part(running.source, monitor, gone, running.part.is_some());
        if part.is_none() || part == running.part {
            return true;
        }
        running.part = part;
        let (Kind::Enter { from, frames, .. } | Kind::Leave { from, frames, .. }) = &running.kind;
        let at = frames.last().copied().unwrap_or(*from);
        if let Err(e) = self.place(at, monitor, part, false) {
            self.cut(&format!("move the thumbnail: {e}"), true);
            return false;
        }
        true
    }

    /// The window's thumbnail where the grow or the shrink is now; false if that failed (cut).
    fn step_window(&mut self) -> bool {
        let Some(running) = self.running.as_mut() else {
            return true;
        };
        let monitor = running.monitor;
        let (rect, frames) = match &mut running.kind {
            Kind::Enter {
                grow,
                from,
                to,
                event_at,
                frames,
                ..
            } => {
                let p = grow.at(event_at.elapsed());
                (motion::lerp_rect(*from, *to, p), frames)
            }
            Kind::Leave {
                from,
                to,
                since,
                frames,
            } => {
                let p = motion::shrink(since.elapsed());
                (motion::lerp_rect(*from, *to, p), frames)
            }
        };
        let mut changed = frames.last() != Some(&rect);
        frames.push(rect);
        let gone = running.kind.caption_gone(running.hides);
        // Gone meanwhile: the last of it stays.
        let part =
            shown_part(running.source, monitor, gone, running.part.is_some()).or(running.part);
        changed |= part != running.part;
        running.part = part;
        if changed && let Err(e) = self.place(rect, monitor, part, false) {
            self.cut(&format!("move the thumbnail: {e}"), true);
            return false;
        }
        true
    }

    /// The slide's thumbnails where its curve is now; false if that failed (cut).
    fn step_slide(&mut self) -> bool {
        let p = match self.slide.as_mut() {
            Some(Sliding {
                started: Some(at),
                plan,
                frames,
                ..
            }) => {
                *frames += 1;
                plan.curve.at(at.elapsed())
            }
            _ => return true,
        };
        let placed = match &self.slide {
            Some(slide) => self.place_parts(&slide.plan, &slide.parts, p, false),
            None => Ok(()),
        };
        if let Err(e) = placed {
            self.cut(&format!("move the slide: {e}"), true);
            return false;
        }
        true
    }

    /// At its end: a slide of its own goes once its switch is on screen; an enter's or a leave's stays till the overlay goes.
    fn slid(&mut self) {
        let Some(slide) = self.slide.as_mut() else {
            return;
        };
        slide.ended = true;
        let made = slide.made;
        match &self.running {
            None if made => {
                // SAFETY: plain calls; each waits for the next composed frame.
                let _ = unsafe { DwmFlush() };
                let _ = unsafe { DwmFlush() };
                self.end_slide("done", "");
                self.hide();
            }
            _ => {
                let placed = match &self.slide {
                    Some(slide) => self.place_parts(&slide.plan, &slide.parts, 1.0, false),
                    None => Ok(()),
                };
                if let Err(e) = placed {
                    self.cut(&format!("move the slide: {e}"), true);
                }
            }
        }
    }

    /// Registers its thumbnails back to front and puts them at rest; the overlay is not shown yet.
    fn prepare_slide(&self, seq: u64, plan: SlidePlan) -> Result<Sliding, String> {
        let parts = self.put_slide(seq, &plan)?;
        self.place_parts(&plan, &parts, 0.0, true)
            .map_err(|e| format!("place the slide: {e}"))?;
        Ok(Sliding {
            seq,
            plan,
            parts,
            shown: Instant::now(),
            started: None,
            made: false,
            ended: false,
            frames: 0,
        })
    }

    /// Per space: the shell's desktop (a normal one), its windows, the taskbar; else one taskbar on top.
    fn put_slide(&self, seq: u64, plan: &SlidePlan) -> Result<Vec<Part>, String> {
        let monitor = plan.screen;
        let (width, height) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        // SAFETY: the overlay, on its own thread.
        unsafe {
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                monitor.left,
                monitor.top,
                width,
                height,
                SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("place the overlay: {e}"))?;
        let whole = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let taskbar = taskbar_of(monitor);
        let both = !plan.from.black && !plan.to.black;
        let mut parts = Vec::new();
        for (lane, sheet) in [(Lane::From, &plan.from), (Lane::To, &plan.to)] {
            if !sheet.black {
                let (desktop, source) = desktop_of(monitor).ok_or("no shell desktop")?;
                self.add(seq, &mut parts, (desktop, lane, whole), Some(source))?;
            }
            for &(window, at) in &sheet.windows {
                self.add(
                    seq,
                    &mut parts,
                    (window, lane, at.relative_to(monitor)),
                    None,
                )?;
            }
            if !sheet.black
                && !both
                && let Some((window, at)) = taskbar
            {
                self.add(
                    seq,
                    &mut parts,
                    (window, lane, at.relative_to(monitor)),
                    None,
                )?;
            }
        }
        if both && let Some((window, at)) = taskbar {
            self.add(
                seq,
                &mut parts,
                (window, Lane::Fixed, at.relative_to(monitor)),
                None,
            )?;
        }
        Ok(parts)
    }

    /// One thumbnail more, on top of the others; in the shared slot so the engine can take it down.
    fn add(
        &self,
        seq: u64,
        parts: &mut Vec<Part>,
        (window, lane, rest): (isize, Lane, Rect),
        source: Option<Rect>,
    ) -> Result<(), String> {
        // SAFETY: plain call; DWM refuses a window that is gone.
        let handle = unsafe { DwmRegisterThumbnail(self.window, HWND(window as *mut _)) }
            .map_err(|e| format!("register the thumbnail of {window:#x}: {e}"))?;
        lock(&self.shared.slide).push(Thumbnail { seq, handle });
        parts.push(Part {
            handle,
            window,
            lane,
            rest,
            source,
        });
        Ok(())
    }

    /// Every part at progress `p`; `all`: every property (its first frame); an error if taken down.
    fn place_parts(
        &self,
        plan: &SlidePlan,
        parts: &[Part],
        p: f64,
        all: bool,
    ) -> Result<(), String> {
        if lock(&self.shared.slide).is_empty() {
            return Err("taken down by the engine".to_owned());
        }
        let (from, to) = motion::slide_offsets(plan.screen.right - plan.screen.left, p, plan.right);
        for part in parts {
            let dx = match part.lane {
                Lane::From => from,
                Lane::To => to,
                Lane::Fixed => 0,
            };
            let mut flags = DWM_TNP_RECTDESTINATION;
            if all {
                flags |= DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY;
                if part.source.is_some() {
                    flags |= DWM_TNP_RECTSOURCE;
                }
            }
            let r = part.rest;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: flags,
                rcDestination: RECT {
                    left: r.left + dx,
                    top: r.top,
                    right: r.right + dx,
                    bottom: r.bottom,
                },
                rcSource: part.source.map(to_rect).unwrap_or_default(),
                opacity: 255,
                fVisible: TRUE,
                fSourceClientAreaOnly: false.into(),
            };
            // SAFETY: a thumbnail of ours; `props` outlives the call; DWM refuses an unregistered one.
            unsafe { DwmUpdateThumbnailProperties(part.handle, &props) }
                .map_err(|e| format!("place the thumbnail of {:#x}: {e}", part.window))?;
        }
        Ok(())
    }

    /// If either space is black: black just under the overlay; false if there is none.
    fn show_backdrop(&self, seq: u64, plan: &SlidePlan) -> bool {
        if !plan.from.black && !plan.to.black {
            return false;
        }
        let m = plan.screen;
        let (width, height) = (m.right - m.left, m.bottom - m.top);
        // SAFETY: the backdrop, on its own thread, placed just under the overlay; unseen until it is painted.
        let shown = unsafe {
            SetLayeredWindowAttributes(self.backdrop, COLORREF(0), 0, LWA_ALPHA)
                .and_then(|()| {
                    SetWindowPos(
                        self.backdrop,
                        self.window,
                        m.left,
                        m.top,
                        width,
                        height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )
                })
                .and_then(|()| {
                    self.blacken();
                    if self.wanted(seq) {
                        SetLayeredWindowAttributes(self.backdrop, COLORREF(0), 255, LWA_ALPHA)?;
                    }
                    // Asked again: the engine may have given up and cleared it just before that.
                    if !self.wanted(seq) {
                        SetLayeredWindowAttributes(self.backdrop, COLORREF(0), 0, LWA_ALPHA)?;
                    }
                    Ok(true)
                })
        };
        shown.unwrap_or_else(|e| {
            log!("anim: slide: no backdrop: {e}");
            false
        })
    }

    fn blacken(&self) {
        // SAFETY: the backdrop, painted now by its class's black brush, on its own thread.
        let _ = unsafe {
            RedrawWindow(
                self.backdrop,
                None,
                None,
                RDW_ERASE | RDW_INVALIDATE | RDW_UPDATENOW,
            )
        };
    }

    /// A slide of its own: up showing `from`, then `reply`; it runs from there (`at_once`) or on [`Command::Run`].
    fn begin_slide(
        &mut self,
        seq: u64,
        plan: SlidePlan,
        asked: Instant,
        reply: &Sender<Result<usize, String>>,
    ) {
        // One at a time on a screen: the one there ends at once; its end state is right.
        let flight = self.running.is_some();
        self.cut("the next one came", flight);
        if !self.wanted(seq) {
            let _ = reply.send(Err("given up on".to_owned()));
            return;
        }
        let up = self.prepare_slide(seq, plan).and_then(|sliding| {
            if !self.wanted(seq) {
                return Err("given up on".to_owned());
            }
            // SAFETY: the overlay, on its own thread.
            let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
            self.show_backdrop(seq, &sliding.plan);
            let layers = sliding.parts.len();
            self.slide = Some(sliding);
            self.composed()
                .map_err(|e| format!("wait for the compositor: {e}"))?;
            Ok(layers)
        });
        match up {
            Ok(layers) if self.wanted(seq) => {
                if let Some(slide) = &self.slide {
                    log!("{}", slide_line(slide, asked));
                }
                // From "up": the switch gets the whole watchdog, however long the put-up took.
                let mut within = WATCHDOG;
                if let Some(slide) = self.slide.as_mut().filter(|s| s.plan.at_once) {
                    slide.started = Some(Instant::now());
                    self.pace = Pace::from(Instant::now(), frame_interval());
                    within += slide.plan.curve.length();
                }
                self.arm_guard(within);
                if reply.send(Ok(layers)).is_err() {
                    self.cut("not waited for", false);
                }
            }
            Ok(_) => self.cut("given up on", false),
            Err(e) => {
                self.slide = None;
                self.hide();
                let _ = reply.send(Err(e));
            }
        }
    }

    /// Its switch is made, its `to` windows where they are now: it runs from here (the guard gives it its length more), runs on, or was waiting at its end.
    fn slide_made(&mut self) {
        let Some(slide) = self.slide.as_mut() else {
            return;
        };
        let monitor = slide.plan.screen;
        for part in slide
            .parts
            .iter_mut()
            .filter(|p| p.lane == Lane::To && p.source.is_none())
        {
            if let Some(at) = frame_bounds(HWND(part.window as *mut _)) {
                part.rest = at.relative_to(monitor);
            }
        }
        slide.made = true;
        if slide.started.is_none() {
            slide.started = Some(Instant::now());
            self.pace = Pace::from(Instant::now(), frame_interval());
            let length = slide.plan.curve.length();
            self.arm_guard(WATCHDOG + length);
        } else if slide.ended {
            self.slid();
        }
    }

    /// Its last line, `anim: slide done|cut seq=…`; the thumbnails are left to [`Self::hide`].
    fn end_slide(&mut self, how: &str, why: &str) {
        let Some(slide) = self.slide.take() else {
            return;
        };
        let run_ms = slide
            .started
            .map_or_else(|| "-".to_owned(), |at| at.elapsed().as_millis().to_string());
        // How far what comes in rests from its window: more than a pixel is a jump as it goes.
        let screen = slide.plan.screen;
        let off = slide
            .parts
            .iter()
            .filter(|p| p.lane == Lane::To && p.source.is_none())
            .filter_map(|p| {
                let at = frame_bounds(HWND(p.window as *mut _))?.relative_to(screen);
                Some(motion::off(at, p.rest, screen.relative_to(screen)))
            })
            .max()
            .unwrap_or(0);
        log!(
            "anim: slide {how} seq={} us={} frames={} up_ms={} run_ms={run_ms} {} off={off}{}",
            slide.seq,
            log::micros(),
            slide.frames,
            slide.shown.elapsed().as_millis(),
            self.pace,
            if why.is_empty() {
                String::new()
            } else {
                format!(": {why}")
            }
        );
    }

    /// The guard fires `after` from now (see `expire`); if it cannot be set, the engine's watchdog remains.
    fn arm_guard(&mut self, after: Duration) {
        self.deadline = Instant::now() + after;
        // SAFETY: a timer on the overlay, on its own thread; one with this id is replaced.
        unsafe {
            SetTimer(
                self.window,
                GUARD_TIMER,
                u32::try_from(after.as_millis()).unwrap_or(u32::MAX),
                None,
            )
        };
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

    /// Two compositor frames so the switch is on screen, then the overlay goes; an enter's `DONE` (a leave's came with its switch).
    fn finish(&mut self) {
        // SAFETY: plain calls; each waits for the next composed frame.
        let _ = unsafe { DwmFlush() };
        let _ = unsafe { DwmFlush() };
        let Some(running) = self.running.take() else {
            return;
        };
        let story = format!("{} {} off={}", running.story(), self.pace, running.off());
        self.end_slide("done", "");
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
        if mine && matches!(running.kind, Kind::Enter { .. }) {
            self.tell(DONE, running.seq);
        }
    }

    /// Its last line says `… cut`; `FAILED` if `tell` (the thread ended it itself).
    fn cut(&mut self, why: &str, tell: bool) {
        self.end_slide("cut", why);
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
        let up = match (&self.running, &self.slide) {
            (Some(running), _) => running.shown.elapsed(),
            (None, Some(slide)) => slide.shown.elapsed(),
            (None, None) => {
                self.hide();
                return;
            }
        };
        if Instant::now() + GUARD_SLACK < self.deadline {
            // A fire for an earlier arming, posted before the timer was set again, which leaves it.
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
        // SAFETY: the overlay and backdrop, on their thread; a thumbnail taken from a slot is unregistered once.
        unsafe {
            let _ = KillTimer(self.window, GUARD_TIMER);
            // The black first: what it leaves showing is the switch made beneath.
            let _ = ShowWindow(self.backdrop, SW_HIDE);
            let _ = ShowWindow(self.window, SW_HIDE);
            let taken = lock(&self.shared.thumbnail).take();
            let slid = std::mem::take(&mut *lock(&self.shared.slide));
            for thumbnail in taken.iter().chain(&slid) {
                let _ = DwmUnregisterThumbnail(thumbnail.handle);
            }
            taken.is_some()
        }
    }
}

/// The window's name, numbered from the second screen's on.
fn title(what: &str, n: usize) -> Vec<u16> {
    let name = match n {
        1 => what.to_owned(),
        n => format!("{what} {n}"),
    };
    name.encode_utf16().chain([0]).collect()
}

/// Click-through, topmost, non-activating tool window (`GWL_EXSTYLE` reads `0x082800A8`).
fn create_overlay(n: usize) -> Result<HWND, String> {
    let title = title("wingspan overlay", n);
    // SAFETY: static class name, a title that outlives the call; `overlay_proc` matches WNDPROC.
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
            PCWSTR(title.as_ptr()),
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

/// Black, click-through, topmost, never activated; shown just under the overlay while a slide shows black.
fn create_backdrop(n: usize) -> Result<HWND, String> {
    let title = title("wingspan backdrop", n);
    // SAFETY: static class name, a title that outlives the call; `overlay_proc` matches WNDPROC; a stock brush is never freed.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: instance.into(),
            lpszClassName: BACKDROP_CLASS,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!(
                "register the backdrop class: {}",
                windows::core::Error::from_win32()
            ));
        }
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST,
            BACKDROP_CLASS,
            PCWSTR(title.as_ptr()),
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
        .map_err(|e| format!("create the backdrop: {e}"))?;
        if let Err(e) = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA) {
            let _ = DestroyWindow(window);
            return Err(format!("backdrop attributes: {e}"));
        }
        Ok(window)
    }
}

/// Its rect on screen, invisible borders included: a part of a thumbnail (`rcSource`) counts from there.
fn window_rect(window: isize) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: plain query into a RECT that outlives it.
    unsafe { GetWindowRect(HWND(window as *mut _), &mut rect) }.ok()?;
    Some(from_rect(rect))
}

/// The part of `window`'s thumbnail to draw ([`motion::shown_part`]), `gone` of its title bar left out; `None`: all of it, or it is gone.
fn shown_part(window: isize, monitor: Rect, gone: f64, cut: bool) -> Option<Rect> {
    let (frame, full, caption) = look(window, monitor, gone)?;
    motion::shown_part(window_rect(window)?, frame, monitor, full, caption, cut)
}

/// What is seen of `window` now, `gone` of its title bar left out; `None` if it is gone.
fn seen(window: isize, monitor: Rect, gone: f64) -> Option<Rect> {
    let (frame, full, caption) = look(window, monitor, gone)?;
    Some(motion::seen(frame, monitor, full, caption))
}

/// Its frame, whether it is maximized or covers `monitor`, and the rows `gone` of its title bar comes to.
fn look(window: isize, monitor: Rect, gone: f64) -> Option<(Rect, bool, i32)> {
    let hwnd = HWND(window as *mut _);
    let frame = frame_bounds(hwnd)?;
    // SAFETY: plain query.
    let full = unsafe { IsZoomed(hwnd) }.as_bool() || covers(bounds(frame), bounds(monitor));
    let caption = (f64::from(caption_height(window, frame)) * gone).round() as i32;
    Some((frame, full, caption))
}

/// From the top of what is seen of it to its client area.
fn caption_height(window: isize, frame: Rect) -> i32 {
    let mut client = POINT::default();
    // SAFETY: plain query into a POINT that outlives it.
    let known = unsafe { ClientToScreen(HWND(window as *mut _), &mut client) }.as_bool();
    if known {
        (client.y - frame.top).max(0)
    } else {
        0
    }
}

/// Where a window that just left full screen is; none while it is still maximized, or gone.
fn resting_frame(window: isize) -> Option<Rect> {
    let window = HWND(window as *mut _);
    // SAFETY: plain queries.
    let normal = unsafe {
        IsWindowVisible(window).as_bool()
            && !IsZoomed(window).as_bool()
            && !IsIconic(window).as_bool()
    };
    normal.then(|| frame_bounds(window)).flatten()
}

/// The shell's desktop window, and `monitor`'s part of it in its own coordinates.
fn desktop_of(monitor: Rect) -> Option<(isize, Rect)> {
    // SAFETY: plain query.
    let shell = unsafe { GetShellWindow() };
    if shell.is_invalid() {
        return None;
    }
    let at = window_rect(shell.0 as isize)?;
    Some((shell.0 as isize, monitor.relative_to(at)))
}

/// The taskbar on `monitor` (`Shell_TrayWnd`, else a `Shell_SecondaryTrayWnd`), and where it is.
fn taskbar_of(monitor: Rect) -> Option<(isize, Rect)> {
    let on = |h: HWND| {
        // SAFETY: plain query.
        if !unsafe { IsWindowVisible(h) }.as_bool() {
            return None;
        }
        let at = window_rect(h.0 as isize)?;
        let (x, y) = ((at.left + at.right) / 2, (at.top + at.bottom) / 2);
        (monitor.left <= x && x < monitor.right && monitor.top <= y && y < monitor.bottom)
            .then_some((h.0 as isize, at))
    };
    // SAFETY: plain queries with static class names.
    unsafe {
        if let Some(found) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .ok()
            .and_then(on)
        {
            return Some(found);
        }
        let mut after = HWND::default();
        while let Ok(next) = FindWindowExW(
            HWND::default(),
            after,
            w!("Shell_SecondaryTrayWnd"),
            PCWSTR::null(),
        ) {
            if let Some(found) = on(next) {
                return Some(found);
            }
            after = next;
        }
    }
    None
}

/// `anim: slide layers=<n> seq=<s> …`: no window's id, so it is no window's animation line.
fn slide_line(slide: &Sliding, asked: Instant) -> String {
    let plan = &slide.plan;
    format!(
        "anim: slide layers={} seq={} us={} in_us={} screen={} from={}:{} to={}:{} way={} curve={}",
        slide.parts.len(),
        slide.seq,
        log::micros(),
        asked.elapsed().as_micros(),
        show(plan.screen),
        plan.from.word(),
        plan.from.windows.len(),
        plan.to.word(),
        plan.to.windows.len(),
        if plan.right { "right" } else { "left" },
        match plan.curve {
            Curve::Out => "out",
            Curve::In => "in",
        }
    )
}

/// Keeps its size when the monitor's scale changes (it is placed anew for every animation).
extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_GETDPISCALEDSIZE => LRESULT(1),
        // A plain `taskkill` closes every window: these live as long as their thread.
        WM_DPICHANGED | WM_CLOSE => LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
