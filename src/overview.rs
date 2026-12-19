//! Mission Control's overview (spec M10): its own UI thread, a backdrop and a cards window per screen.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, GetSysColor};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetCursorPos, GetForegroundWindow, GetMessageW, IsIconic,
    IsWindow, IsWindowVisible, KillTimer, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW,
    PostThreadMessageW, SetForegroundWindow, SetTimer, WM_APP, WM_TIMER,
};
use windows::core::w;

use crate::arrange::Snapshot;
pub use crate::chrome::CHROME_CLASS;
use crate::decide::may_request_focus;
use crate::expose::{self, Ask, BarLine, Input, Key, Mode, Overview};
use crate::keys;
use crate::layout::SpaceId;
use crate::log;
use crate::motion::Rect;
use crate::overview_spaces;
use crate::overview_windows::{self as screens, Event, ScreenWindows};
pub use crate::overview_windows::{BACKDROP_CLASS, CARDS_CLASS};
use crate::triggers::{self, Chord};

/// Posted to wingspan's window: news from the overview thread is waiting ([`on_news`]).
pub const WM_OVERVIEW: u32 = WM_APP + 41;

/// Posted to the overview thread: commands are waiting in its channel.
const WAKE: u32 = WM_APP + 43;

/// How often the overview looks at its cards' windows and the foreground.
const FOLLOW_MS: u32 = 250;

/// How long a quit waits for the overview's windows to go; they die with the process anyway.
const CLOSE_WITHIN: Duration = Duration::from_millis(250);

/// How long a stop waits for the thread to end.
const STOP_WITHIN: Duration = Duration::from_millis(250);

/// The pause between two foreground requests, as `watch` makes them.
const FOCUS_GAP: Duration = Duration::from_millis(20);

/// Snapshots kept for asks still on their way back.
const KEEP: usize = 8;

/// Open or opening; whoever sets it false logs the close.
static OPEN: AtomicBool = AtomicBool::new(false);
/// The overview's windows exist.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// The overview thread is up and can open.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// The main thread's asks of the overview thread.
enum Command {
    Open {
        mode: Mode,
        by: String,
        snapshot: Snapshot,
    },
    Snapshot(Snapshot),
    Key(Key),
    /// Closed already by the main thread, which logged it: the windows go, no word.
    Close,
    Stop,
}

/// The overview thread's news for the main thread.
enum News {
    /// For `overview_spaces::apply`, by the snapshot of `generation`.
    Asks { generation: u64, asks: Vec<Ask> },
    /// A card's window went, hid or minimized: a fresh snapshot is wanted.
    Refresh,
    /// It cannot open any more.
    Unavailable,
}

struct Main {
    commands: Option<Sender<Command>>,
    news: Option<Receiver<News>>,
    thread: Option<(u32, JoinHandle<()>)>,
    generation: u64,
    sent: VecDeque<Snapshot>,
    usable: bool,
    /// The open overview's app filter (App Exposé).
    app: Option<String>,
}

thread_local! {
    static MAIN: RefCell<Main> = const {
        RefCell::new(Main {
            commands: None,
            news: None,
            thread: None,
            generation: 0,
            sent: VecDeque::new(),
            usable: false,
            app: None,
        })
    };
}

/// Starts the overview thread; without it every chord stays stock Windows.
pub fn start(engine: HWND) {
    log!("overview: spaces stub");
    let (commands, received) = mpsc::channel();
    let (tell, news) = mpsc::channel();
    let (ready, told) = mpsc::channel();
    let engine = engine.0 as isize;
    let spawned = thread::Builder::new()
        .name("overview".to_owned())
        .spawn(move || run(engine, received, tell, ready));
    let error = match spawned {
        Ok(handle) => match told.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(id)) => {
                MAIN.with_borrow_mut(|m| {
                    m.commands = Some(commands);
                    m.news = Some(news);
                    m.thread = Some((id, handle));
                });
                RUNNING.store(true, Ordering::SeqCst);
                rearm();
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => "the overview thread did not start".to_owned(),
        },
        Err(e) => format!("no thread: {e}"),
    };
    log!("overview: unavailable: {error}");
}

/// Closes, then ends the thread, waiting at most [`STOP_WITHIN`].
pub fn stop() {
    close_now("quit");
    RUNNING.store(false, Ordering::SeqCst);
    rearm();
    send(Command::Stop);
    let thread = MAIN.with_borrow_mut(|m| m.thread.take());
    if let Some((_, handle)) = thread {
        let give_up = Instant::now() + STOP_WITHIN;
        while !handle.is_finished() && Instant::now() < give_up {
            thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            let _ = handle.join();
        } else {
            log!("overview: the thread is still busy; not waited for");
        }
    }
}

/// `usable`: wingspan runs enabled and ready; `animate` is read once the overview animates.
pub fn set_settings(usable: bool, _animate: bool) {
    MAIN.with_borrow_mut(|m| m.usable = usable);
    rearm();
}

/// Mission Control's chords are taken: usable, and the overview thread runs.
pub fn armed() -> bool {
    MAIN.with_borrow(|m| m.usable) && RUNNING.load(Ordering::SeqCst)
}

/// Only the overview arms its chords.
fn rearm() {
    keys::arm(triggers::OVERVIEW_CHORDS, armed());
}

/// `by`: `keys` (wingspan's keyboard hook) or `task-view` (Task View replaced).
pub fn toggle(chord: Chord, by: &str) {
    log!("overview: asked chord={} by={by}", triggers::word(chord));
    if OPEN.load(Ordering::SeqCst) {
        close_now("toggle");
        return;
    }
    let mode = match chord {
        Chord::Mission => Mode::Mission,
        Chord::AppWindows => Mode::AppWindows,
        Chord::Escape => return,
        // M8's chords go to `watch::on_chord`, never here.
        Chord::SpaceLeft | Chord::SpaceRight | Chord::LeaveFullScreen | Chord::KeepFullScreen => {
            return;
        }
    };
    if !RUNNING.load(Ordering::SeqCst) {
        return;
    }
    OPEN.store(true, Ordering::SeqCst);
    MAIN.with_borrow_mut(|m| m.app = None);
    let snapshot = fresh();
    send(Command::Open {
        mode,
        by: by.to_owned(),
        snapshot,
    });
}

/// The hook's `Esc`, taken the whole time the overview is open.
pub fn on_escape() {
    if OPEN.load(Ordering::SeqCst) {
        send(Command::Key(Key::Esc));
    }
}

/// `why`: `toggle`, `quit`, `display` or `lock`; a quit waits a moment for the windows to go.
pub fn close_now(why: &str) {
    if !OPEN.swap(false, Ordering::SeqCst) {
        return;
    }
    log!("overview: close by={why}");
    keys::take_escape(false);
    send(Command::Close);
    if why == "quit" {
        let give_up = Instant::now() + CLOSE_WITHIN;
        while SHOWN.load(Ordering::SeqCst) && Instant::now() < give_up {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst)
}

/// The spaces changed: the open overview gets a fresh snapshot.
pub fn spaces_changed() {
    if OPEN.load(Ordering::SeqCst) {
        let snapshot = fresh();
        send(Command::Snapshot(snapshot));
    }
}

/// `WM_OVERVIEW`: asks applied (then a fresh snapshot, whatever came of them), refreshes, a thread given up.
pub fn on_news() {
    loop {
        let next = MAIN.with_borrow(|m| m.news.as_ref().map(Receiver::try_recv));
        match next {
            Some(Ok(News::Asks { generation, asks })) => {
                let of = MAIN.with_borrow(|m| {
                    let mut sent = m.sent.iter();
                    sent.find(|s| s.generation == generation).cloned()
                });
                match of {
                    Some(of) => {
                        for ask in &asks {
                            if let Err(e) = overview_spaces::apply(ask, &of) {
                                log!("overview: {}", expose::failed_text(ask, &of, &e));
                            }
                        }
                    }
                    None => log!(
                        "overview: {} asks dropped: snapshot {generation} is gone",
                        asks.len()
                    ),
                }
                spaces_changed();
            }
            Some(Ok(News::Refresh)) => spaces_changed(),
            Some(Ok(News::Unavailable)) => {
                RUNNING.store(false, Ordering::SeqCst);
                rearm();
            }
            Some(Err(TryRecvError::Disconnected)) => {
                MAIN.with_borrow_mut(|m| m.news = None);
                return;
            }
            Some(Err(TryRecvError::Empty)) | None => return,
        }
    }
}

/// A new snapshot, kept for the asks that come back by its generation.
fn fresh() -> Snapshot {
    let (generation, app) = MAIN.with_borrow_mut(|m| {
        m.generation += 1;
        (m.generation, m.app.clone())
    });
    let snapshot = overview_spaces::snapshot(app.as_deref(), generation);
    MAIN.with_borrow_mut(|m| {
        m.sent.push_back(snapshot.clone());
        while m.sent.len() > KEEP {
            m.sent.pop_front();
        }
    });
    snapshot
}

fn send(command: Command) {
    MAIN.with_borrow(|m| {
        let (Some(commands), Some((id, _))) = (&m.commands, &m.thread) else {
            return;
        };
        if commands.send(command).is_ok() {
            // SAFETY: posting to the overview thread, which has a message queue.
            let _ = unsafe { PostThreadMessageW(*id, WAKE, WPARAM(0), LPARAM(0)) };
        }
    });
}

/// Says its thread id once its queue and classes are made (or why not), then runs until `Stop`.
fn run(
    engine: isize,
    commands: Receiver<Command>,
    news: Sender<News>,
    ready: Sender<Result<u32, String>>,
) {
    let mut msg = MSG::default();
    // SAFETY: plain calls for this thread: physical pixels; the peek makes its message queue.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    if let Err(e) = screens::register() {
        let _ = ready.send(Err(e));
        return;
    }
    // SAFETY: plain query.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut ui = Ui {
        engine: HWND(engine as *mut _),
        news,
        open: None,
    };
    loop {
        // The channel is drained every turn, not only on a wake-up.
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    ui.close(None);
                    return;
                }
                Ok(command) => ui.command(command),
                Err(TryRecvError::Empty) => break,
            }
        }
        ui.events();
        // SAFETY: `msg` outlives the call; 0 is WM_QUIT, -1 an error.
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            ui.close(None);
            return;
        }
        if msg.hwnd.is_invalid() {
            if msg.message == WM_TIMER {
                ui.tick();
            }
        } else {
            // SAFETY: dispatches what GetMessageW just filled in.
            unsafe { DispatchMessageW(&msg) };
        }
    }
}

/// The overview thread's state.
struct Ui {
    engine: HWND,
    news: Sender<News>,
    open: Option<Open>,
}

/// The overview on screen.
struct Open {
    overview: Overview,
    screens: Vec<ScreenWindows>,
    /// Each screen's device and work area, as the windows were made for them.
    made_for: Vec<(String, Rect)>,
    opened: Instant,
    timer: usize,
    /// One of its windows has the foreground, or had it.
    foreground: bool,
    /// The foreground at open, for an overview that has not had it.
    before: HWND,
    /// A refresh was asked for and its snapshot has not come.
    refreshing: bool,
    /// Per screen, the cards last placed and logged; none before the first, so even no cards log once.
    placed: Vec<Option<Vec<(isize, Rect)>>>,
    /// Per screen, the bar as last logged.
    bars: Vec<Option<BarLine>>,
    /// Per screen, the spaces whose close button showed at the last look.
    buttons: Vec<Vec<SpaceId>>,
    /// The card under the pointer, and the enlarged one, as last logged.
    hovered: Option<isize>,
    enlarged: Option<(isize, Rect)>,
}

impl Ui {
    fn tell(&self, news: News) {
        if self.news.send(news).is_ok() {
            // SAFETY: posting to wingspan's window; one that is gone just fails.
            let _ = unsafe { PostMessageW(self.engine, WM_OVERVIEW, WPARAM(0), LPARAM(0)) };
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Open { mode, by, snapshot } => self.open(mode, &by, snapshot),
            Command::Snapshot(snapshot) => {
                let Some(open) = &mut self.open else {
                    return;
                };
                open.refreshing = false;
                if made_for(&snapshot) != open.made_for {
                    self.close(Some("display"));
                    return;
                }
                self.input(Input::Snapshot(snapshot));
            }
            Command::Key(key) => self.input(Input::Key(key)),
            Command::Close => self.close(None),
            Command::Stop => {}
        }
    }

    fn open(&mut self, mode: Mode, by: &str, snapshot: Snapshot) {
        self.close(None);
        if snapshot.screens.is_empty() {
            OPEN.store(false, Ordering::SeqCst);
            log!("overview: nothing to open: no screen");
            return;
        }
        // SAFETY: plain query; Explorer is never asked, so a busy one cannot stall the open.
        let colour = unsafe { GetSysColor(COLOR_DESKTOP) };
        // SAFETY: plain query with a static class name.
        let shell = unsafe { FindWindowW(w!("Progman"), None) }.ok();
        if !OPEN.load(Ordering::SeqCst) {
            // Closed again, or quit, before it opened: no windows.
            return;
        }
        let mut made = Vec::new();
        for screen in &snapshot.screens {
            match ScreenWindows::create(screen.work, screen.scale, colour, shell) {
                Ok(windows) => made.push(windows),
                Err(e) => {
                    drop(made);
                    self.unavailable(&format!("{}: {e}", screen.device));
                    return;
                }
            }
        }
        let word = match mode {
            Mode::Mission => "mission",
            Mode::AppWindows => "app-windows",
        };
        SHOWN.store(true, Ordering::SeqCst);
        log!("overview: open mode={word} by={by} screens={}", made.len());
        // The hook takes Esc the whole time it is open: one path, whoever has the foreground.
        keys::take_escape(true);
        for windows in &made {
            windows.show();
        }
        // SAFETY: plain query.
        let before = unsafe { GetForegroundWindow() };
        // SAFETY: a thread timer: its WM_TIMER comes to this thread's loop with no window.
        let timer = unsafe { SetTimer(None, 0, FOLLOW_MS, None) };
        let placed = vec![None; made.len()];
        let bars = vec![None; made.len()];
        let buttons = vec![Vec::new(); made.len()];
        self.open = Some(Open {
            made_for: made_for(&snapshot),
            overview: Overview::open(mode, snapshot),
            screens: made,
            opened: Instant::now(),
            timer,
            foreground: false,
            before,
            refreshing: false,
            placed,
            bars,
            buttons,
            hovered: None,
            enlarged: None,
        });
        self.place();
        if !OPEN.load(Ordering::SeqCst) {
            // Closed, or quit, while opening: no foreground taken.
            self.close(None);
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let target = pointer_screen(&open.made_for)
            .and_then(|i| open.screens.get(i))
            .map(ScreenWindows::cards);
        if target.is_some_and(focus) {
            open.foreground = true;
        } else {
            log!("overview: no foreground");
        }
    }

    /// Not opened, and never again: the chords go back to Windows.
    fn unavailable(&mut self, why: &str) {
        log!("overview: unavailable: {why}");
        OPEN.store(false, Ordering::SeqCst);
        RUNNING.store(false, Ordering::SeqCst);
        keys::take_escape(false);
        self.tell(News::Unavailable);
    }

    /// Thumbnails and chrome follow the layouts; a screen's cards and bar are logged each time they change, a close button as it shows, a hovered or enlarged card as it does.
    fn place(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        let overview = &open.overview;
        let screens = open.screens.iter_mut().zip(&mut open.placed);
        let screens = screens.zip(&mut open.bars).zip(&mut open.buttons);
        let screens = screens.zip(&open.made_for);
        for (i, ((((windows, placed), logged), shown), (device, _))) in screens.enumerate() {
            let Some(layout) = overview.layouts().get(i) else {
                continue;
            };
            if placed.as_ref() != Some(&layout.cards) {
                log!(
                    "overview: {}",
                    expose::cards_text(device, layout.cards.len())
                );
                for &(hwnd, at) in &layout.cards {
                    log!("overview: {}", expose::card_text(device, hwnd, at));
                }
                *placed = Some(layout.cards.clone());
            }
            // Registered in this order, which is DWM's from bottom to top.
            let stack = overview.stack(i);
            windows.place(&layout.cards, &stack.hidden);
            windows.place_minis(&stack.minis);
            windows.place_top(&stack.top, &stack.lifted);
            let bar = overview.bar_line(i);
            if bar != *logged {
                if let Some(bar) = &bar {
                    log!("overview: {}", expose::bar_text(device, bar));
                }
                *logged = bar;
            }
            let buttons = overview.buttons(i);
            for button in buttons.iter().filter(|b| !shown.contains(&b.id)) {
                log!("overview: {}", expose::button_text(device, button));
            }
            *shown = buttons.iter().map(|b| b.id).collect();
            windows.draw(&overview.scene(i));
        }
        let hovered = overview.hovered_card().map(|(_, hwnd)| hwnd);
        if hovered != open.hovered
            && let Some(hwnd) = hovered
        {
            let title = overview.window(hwnd).map_or("", |w| w.title.as_str());
            log!("overview: {}", expose::hover_text(hwnd, title));
        }
        open.hovered = hovered;
        let enlarged = overview.enlarged();
        if enlarged != open.enlarged
            && let Some((hwnd, at)) = enlarged
        {
            log!("overview: {}", expose::enlarge_text(hwnd, at));
        }
        open.enlarged = enlarged;
    }

    fn input(&mut self, input: Input) {
        let Some(open) = &mut self.open else {
            return;
        };
        let by = match input {
            Input::Key(_) => "esc",
            Input::Lost => "lost",
            _ => "wallpaper",
        };
        let asks = open.overview.step(input);
        let generation = open.overview.snapshot().generation;
        self.place();
        let close = asks.contains(&Ask::Close);
        let rest: Vec<Ask> = asks.into_iter().filter(|a| *a != Ask::Close).collect();
        let card = rest.iter().find_map(|a| match *a {
            Ask::Activate { hwnd, .. } => Some(hwnd),
            _ => None,
        });
        let preview = rest.iter().any(|a| matches!(a, Ask::Show { .. }));
        if !rest.is_empty() {
            self.tell(News::Asks {
                generation,
                asks: rest,
            });
        }
        if !close {
            return;
        }
        if let Some(hwnd) = card {
            // While the overview still has the foreground to give.
            focus(HWND(hwnd as *mut _));
        }
        let by = match (card, preview) {
            (Some(_), _) => "card",
            (None, true) => "preview",
            _ => by,
        };
        self.close(Some(by));
    }

    fn events(&mut self) {
        while let Some(event) = screens::next_event() {
            match event {
                Event::Input(input) => self.input(input),
                Event::Active(true) => {
                    if let Some(open) = &mut self.open {
                        open.foreground = true;
                    }
                }
                Event::Active(false) => self.input(Input::Lost),
            }
        }
    }

    /// Every [`FOLLOW_MS`]: the clock, the cards' windows (gone, hidden, minimized or moved), and who has the foreground.
    fn tick(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        let ms = u32::try_from(open.opened.elapsed().as_millis()).unwrap_or(u32::MAX);
        let overview = &open.overview;
        let changed = overview.layouts().iter().any(|l| {
            l.cards.iter().any(|&(hwnd, _)| {
                let h = HWND(hwnd as *mut _);
                // SAFETY: plain queries; a stale handle answers false.
                let gone = unsafe {
                    !IsWindow(h).as_bool() || !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool()
                };
                let moved = || {
                    let frame = overview.window(hwnd).map(|w| w.frame);
                    frame.is_some_and(|f| f != overview_spaces::frame(h))
                };
                gone || moved()
            })
        });
        let refresh = changed && !open.refreshing;
        if refresh {
            open.refreshing = true;
        }
        // SAFETY: plain query.
        let now = unsafe { GetForegroundWindow() };
        let ours = open.screens.iter().any(|s| s.owns(now));
        if ours {
            open.foreground = true;
        }
        let lost = !ours && !now.is_invalid() && (open.foreground || now != open.before);
        if refresh {
            self.tell(News::Refresh);
        }
        self.input(Input::Tick(ms));
        if lost {
            self.input(Input::Lost);
        }
    }

    /// `by`: the overview closed itself and logs it here; `None`: the main thread closed it.
    fn close(&mut self, by: Option<&str>) {
        let Some(open) = self.open.take() else {
            return;
        };
        if let Some(by) = by
            && OPEN.swap(false, Ordering::SeqCst)
        {
            log!("overview: close by={by}");
        }
        keys::take_escape(false);
        // SAFETY: the thread timer set at open.
        let _ = unsafe { KillTimer(None, open.timer) };
        drop(open);
        SHOWN.store(false, Ordering::SeqCst);
        screens::forget_events();
    }
}

fn made_for(snapshot: &Snapshot) -> Vec<(String, Rect)> {
    let screens = snapshot.screens.iter();
    screens.map(|s| (s.device.clone(), s.work)).collect()
}

/// The screen whose work area holds the pointer, else the first.
fn pointer_screen(screens: &[(String, Rect)]) -> Option<usize> {
    let mut at = POINT::default();
    // SAFETY: plain query into a POINT that outlives it.
    let known = unsafe { GetCursorPos(&mut at) }.is_ok();
    let inside = |r: &Rect| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
    let found = screens.iter().position(|(_, work)| known && inside(work));
    found.or((!screens.is_empty()).then_some(0))
}

/// As `watch` asks: each retry after an empty mouse event, since Windows gives the foreground to the last input's sender.
fn focus(hwnd: HWND) -> bool {
    let asked = Instant::now();
    let mut requests = 0;
    loop {
        // SAFETY: plain queries.
        let (now, there) = unsafe { (GetForegroundWindow(), IsWindow(hwnd).as_bool()) };
        if now == hwnd {
            return true;
        }
        if !there || !may_request_focus(requests, asked.elapsed()) {
            return false;
        }
        // SAFETY: plain calls; a refusal leaves the foreground as it was.
        let granted = unsafe {
            if requests > 0 {
                let empty = INPUT {
                    r#type: INPUT_MOUSE,
                    ..Default::default()
                };
                SendInput(&[empty], size_of::<INPUT>() as i32);
            }
            SetForegroundWindow(hwnd).as_bool()
        };
        requests += 1;
        if granted {
            return true;
        }
        thread::sleep(FOCUS_GAP);
    }
}
