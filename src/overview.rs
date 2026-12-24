//! Mission Control's overview (spec M10): its own UI thread, a backdrop and a cards window per screen.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{COLOR_DESKTOP, GetSysColor};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetLastInputInfo, INPUT, INPUT_MOUSE, LASTINPUTINFO, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetCursorPos, GetForegroundWindow, GetMessageW,
    GetSystemMetrics, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, KillTimer,
    MSG, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostMessageW, PostThreadMessageW, SM_REMOTESESSION,
    SetForegroundWindow, SetTimer, WM_APP, WM_QUIT, WM_TIMER,
};
use windows::core::w;

use crate::anim;
use crate::arrange::Snapshot;
pub use crate::chrome::CHROME_CLASS;
use crate::decide::{
    AfterClose, OverviewKeys, after_close, lost_foreground, may_ask_foreground, overview_keys,
    shortcut_counts, ticks_after,
};
use crate::desktops;
use crate::expose::{self, Ask, BarLine, Dropped, Input, Key, Look, Mode, Overview, Sent};
use crate::keys;
use crate::layout::Hwnd;
use crate::layout::SpaceId;
use crate::log;
use crate::motion::Rect;
use crate::overview_spaces;
use crate::overview_windows::{self as screens, Event, ScreenWindows};
pub use crate::overview_windows::{BACKDROP_CLASS, CARDS_CLASS};
use crate::reader;
use crate::spaces::{self, How, SpacesEvent};
use crate::triggers::{self, Chord, Routed};

/// Posted to wingspan's window: news from the overview thread is waiting ([`on_news`]).
pub const WM_OVERVIEW: u32 = WM_APP + 41;

/// Posted to the overview thread: commands are waiting in its channel.
const WAKE: u32 = WM_APP + 43;

/// How often the overview looks at its cards' windows and the foreground.
const FOLLOW_MS: u32 = 250;

/// An instant close whose windows take this long to go is logged.
const SLOW_CLOSE_MS: u128 = 500;

/// How long a quit waits for the overview's windows to go; they die with the process anyway.
const CLOSE_WITHIN: Duration = Duration::from_millis(250);

/// How long a stop waits for the thread to end.
const STOP_WITHIN: Duration = Duration::from_millis(250);

/// The chord's own key-ups come just after the open: input this soon after it is not someone going elsewhere.
const INPUT_GRACE_MS: u32 = 100;

/// The pause between two foreground requests, as `watch` makes them.
const FOCUS_GAP: Duration = Duration::from_millis(20);

/// A frame's wait when the compositor cannot say (about 60 Hz).
const FRAME_GUESS: Duration = Duration::from_millis(16);
/// A compositor wait shorter than this showed nothing new.
const FLUSH_AT_LEAST: Duration = Duration::from_millis(1);

/// Open or opening; whoever sets it false logs the close.
static OPEN: AtomicBool = AtomicBool::new(false);
/// The overview's windows exist.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// The overview thread is up and can open.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// `animation` is not off; Windows' own effects are read at each open and close.
static ANIMATE: AtomicBool = AtomicBool::new(false);
/// The card under the pointer (0: none), for a switch to App windows.
static HOVERED: AtomicIsize = AtomicIsize::new(0);

/// The main thread's asks of the overview thread.
enum Command {
    /// `app`: App windows' exe file name.
    Open {
        mode: Mode,
        by: String,
        app: Option<String>,
        snapshot: Snapshot,
    },
    /// The open overview shows `mode` in the same windows.
    Switch {
        mode: Mode,
        by: String,
        app: Option<String>,
        snapshot: Snapshot,
    },
    Snapshot(Snapshot),
    Key(Key),
    /// Closed already by the main thread, which logged it: the windows go, no word; `instant`: no animation.
    Close {
        instant: bool,
    },
    Stop,
}

/// The overview thread's news for the main thread.
enum News {
    /// For `overview_spaces::apply`, by the snapshot of `generation`.
    Asks { generation: u64, asks: Vec<Ask> },
    /// A window it shows went, hid, minimized or moved: a fresh snapshot is wanted.
    Refresh,
    /// It closed itself `by` (`none`: it never opened); `card`: the window picked; `preview`: the screen whose preview was clicked.
    Closed {
        by: String,
        card: Option<isize>,
        preview: Option<String>,
    },
    /// It cannot open any more.
    Unavailable,
}

struct Main {
    /// wingspan's window, where `WM_OVERVIEW` goes.
    engine: isize,
    commands: Option<Sender<Command>>,
    news: Option<Receiver<News>>,
    thread: Option<(u32, JoinHandle<()>)>,
    generation: u64,
    /// The snapshots sent, by generation, for the asks that come back.
    sent: Sent,
    /// The spaces changed since the last snapshot sent: one goes out once the news at hand is read.
    due: bool,
    usable: bool,
    /// The open overview's app filter (App Exposé).
    app: Option<String>,
    mode: Mode,
    /// The front app's exe as it last opened (`overview_spaces::exe_of`).
    front: String,
}

thread_local! {
    static MAIN: RefCell<Main> = const {
        RefCell::new(Main {
            engine: 0,
            commands: None,
            news: None,
            thread: None,
            generation: 0,
            sent: Sent::new(),
            due: false,
            usable: false,
            app: None,
            mode: Mode::Mission,
            front: String::new(),
        })
    };
}

/// Starts the overview thread; without it every chord stays stock Windows.
pub fn start(engine: HWND) {
    spaces::subscribe(on_spaces);
    spaces::before_show_all(on_show_all);
    let (commands, received) = mpsc::channel();
    let (tell, news) = mpsc::channel();
    let (ready, told) = mpsc::channel();
    let engine = engine.0 as isize;
    let spawned = thread::Builder::new()
        .name("overview".to_owned())
        .spawn(move || {
            run(engine, received, tell, ready);
            // Its news channel went with it: `on_news` reads the end (panics abort the process).
            // SAFETY: posting to wingspan's own window; one that is gone just fails.
            let _ =
                unsafe { PostMessageW(HWND(engine as *mut _), WM_OVERVIEW, WPARAM(0), LPARAM(0)) };
        });
    let error = match spawned {
        Ok(handle) => match told.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(id)) => {
                MAIN.with_borrow_mut(|m| {
                    m.engine = engine;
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

/// `usable`: wingspan runs enabled and ready; `animate`: its animation is not off.
pub fn set_settings(usable: bool, animate: bool) {
    ANIMATE.store(animate, Ordering::SeqCst);
    MAIN.with_borrow_mut(|m| m.usable = usable);
    rearm();
}

/// The overview animates: `animation` is not off and Windows' animation effects are on.
fn animates() -> bool {
    ANIMATE.load(Ordering::SeqCst) && anim::windows_animates().effects
}

/// Mission Control's chords are taken: usable, and the overview thread runs.
pub fn armed() -> bool {
    MAIN.with_borrow(|m| m.usable) && RUNNING.load(Ordering::SeqCst)
}

/// Only the overview arms its chords.
fn rearm() {
    keys::arm(triggers::OVERVIEW_CHORDS, armed());
}

/// `by`: `keys` (wingspan's keyboard hook), `touchpad` (a swipe) or `task-view` (Task View replaced). Its own mode's chord closes the open overview, the other one switches it; App windows opens on the front app's windows.
pub fn toggle(chord: Chord, by: &str) {
    log!("overview: asked chord={} by={by}", triggers::word(chord));
    let mode = match chord {
        Chord::Mission => Mode::Mission,
        Chord::AppWindows => Mode::AppWindows,
        // M8's chords go to `watch::on_chord`, never here.
        Chord::SpaceLeft | Chord::SpaceRight | Chord::LeaveFullScreen | Chord::KeepFullScreen => {
            return;
        }
    };
    if OPEN.load(Ordering::SeqCst) {
        if MAIN.with_borrow(|m| m.mode) == mode {
            close_now("toggle");
            return;
        }
        // The hovered card's app, else the one in front as it opened.
        let app = match HOVERED.load(Ordering::SeqCst) {
            0 => MAIN.with_borrow(|m| m.front.clone()),
            hovered => overview_spaces::exe_of(hovered),
        };
        let app = (mode == Mode::AppWindows).then_some(app);
        if let Some((app, snapshot)) = shown(mode, app) {
            let by = by.to_owned();
            send(Command::Switch {
                mode,
                by,
                app,
                snapshot,
            });
        }
        return;
    }
    if !RUNNING.load(Ordering::SeqCst) {
        return;
    }
    let front = front_app();
    let app = (mode == Mode::AppWindows).then(|| front.clone());
    let Some((app, snapshot)) = shown(mode, app) else {
        return;
    };
    OPEN.store(true, Ordering::SeqCst);
    // Till it closes no change of the spaces moves the foreground: the keys reach the hook, the overview stays.
    spaces::hold_focus(true);
    MAIN.with_borrow_mut(|m| m.front = front);
    send(Command::Open {
        mode,
        by: by.to_owned(),
        app,
        snapshot,
    });
}

/// The foreground window's app's exe; while wingspan's own window has it (an overview on its way out) or none does, the one in front at the last open.
fn front_app() -> String {
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    // SAFETY: plain query into a u32 that outlives it; a stale handle leaves it 0.
    unsafe { GetWindowThreadProcessId(front, Some(&mut pid)) };
    if front.is_invalid() || pid == std::process::id() {
        return MAIN.with_borrow(|m| m.front.clone());
    }
    overview_spaces::exe_of(front.0 as Hwnd)
}

/// `mode` and `app` become the overview's: a fresh snapshot, and the app's exe file name for its log; none, and nothing changed, if the app has no windows.
fn shown(mode: Mode, app: Option<String>) -> Option<(Option<String>, Snapshot)> {
    let was = MAIN.with_borrow_mut(|m| {
        let was = (m.mode, m.app.clone());
        (m.mode, m.app) = (mode, app.clone());
        was
    });
    let snapshot = fresh();
    let Some(app) = app else {
        return Some((None, snapshot));
    };
    let name = expose::file_name(&app);
    let mut spaces = snapshot.screens.iter().flat_map(|s| &s.spaces);
    if name.is_empty() || !spaces.any(|s| !s.windows.is_empty()) {
        let name = if name.is_empty() { "?" } else { name };
        log!("overview: app windows: none for {name}");
        MAIN.with_borrow_mut(|m| (m.mode, m.app) = was);
        return None;
    }
    Some((Some(name.to_owned()), snapshot))
}

/// Tab's next app (Shift+Tab's previous) in the open App windows.
fn next_app(back: bool) {
    let app = MAIN.with_borrow(|m| m.app.clone().filter(|_| m.mode == Mode::AppWindows));
    let Some(app) = app.filter(|_| OPEN.load(Ordering::SeqCst)) else {
        return;
    };
    let Some(next) = overview_spaces::next_app(&app, back) else {
        log!("overview: next app: none");
        return;
    };
    if let Some((app, snapshot)) = shown(Mode::AppWindows, Some(next)) {
        send(Command::Switch {
            mode: Mode::AppWindows,
            by: "next-app".to_owned(),
            app,
            snapshot,
        });
    }
}

/// A key the hook routed to the open overview, as its own window would have read it.
pub fn on_key(key: Routed) {
    let read = expose::key_of(key.vk, key.up, key.repeat, key.held.shift);
    if let Some(key) = read.filter(|_| OPEN.load(Ordering::SeqCst)) {
        send(Command::Key(key));
    }
}

/// `why`: `toggle`, `quit`, `display`, `lock`, `alt-tab` or `show-all`; a quit waits a moment for the windows to go.
pub fn close_now(why: &str) {
    // The key again closes it the Mac's way; a quit, a lock, a display change, Windows' switcher or a show-all at once.
    let instant = why != "toggle";
    let was_open = OPEN.swap(false, Ordering::SeqCst);
    if was_open {
        log!("overview: close by={why}");
    }
    // After the close line, before the foreground moves; also one that closed itself and is not yet heard of.
    spaces::hold_focus(false);
    if was_open {
        keys::route(false);
        settle(&after_close(why, None, None, false));
    } else if !(instant && SHOWN.load(Ordering::SeqCst)) {
        return;
    }
    // Closed already, still on its way out: it goes now.
    send(Command::Close { instant });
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

/// What the open overview shows.
pub fn open_mode() -> Option<Mode> {
    is_open().then(|| MAIN.with_borrow(|m| m.mode))
}

/// The spaces changed: the open overview gets a fresh snapshot, one for all the changes up to the next `WM_OVERVIEW`.
pub fn spaces_changed() {
    if !OPEN.load(Ordering::SeqCst) {
        return;
    }
    let (post, engine) = MAIN.with_borrow_mut(|m| (!std::mem::replace(&mut m.due, true), m.engine));
    // Only the main thread knows wingspan's window; `spaces` tells it there.
    if post && engine != 0 {
        // SAFETY: posting to wingspan's own window; one that is gone just fails.
        let _ = unsafe { PostMessageW(HWND(engine as *mut _), WM_OVERVIEW, WPARAM(0), LPARAM(0)) };
    }
}

/// First thing in every `show_all` (menu, session end, shell restart, quit): the overview goes before any window is shown.
fn on_show_all(_why: &str) {
    close_now("show-all");
}

/// `spaces`' news, in its subscription.
fn on_spaces(event: &SpacesEvent) {
    match event {
        SpacesEvent::SpaceShown { .. } | SpacesEvent::SpacesChanged { .. } => spaces_changed(),
        SpacesEvent::FullScreenSettled { .. } => {}
    }
}

/// The overview has closed and `spaces` moves the foreground again: where it goes.
fn settle(after: &AfterClose) {
    match after {
        AfterClose::Nothing => {}
        AfterClose::Activate(hwnd) => {
            // Its space still hidden (its ask came stale and was dropped): shown first.
            if let Some((screen, space)) = overview_spaces::space_of(*hwnd)
                && spaces::shown(&screen) != Some(space)
                && let Err(e) = spaces::show(&screen, space, How::Instant)
            {
                log!("overview: {hwnd:#x}'s space not shown: {e:?}");
            }
            let h = HWND(*hwnd as *mut _);
            // The overview gave it the foreground; a space shown since may have needed it again.
            if front() != h && !focus(h) {
                log!("overview: {hwnd:#x} not given the foreground");
            }
        }
        AfterClose::FocusShown(device) => spaces::focus_shown(&spaces::ScreenId(device.clone())),
        AfterClose::FocusFront => {
            if let Some((screen, _)) = overview_spaces::space_of(front().0 as Hwnd) {
                spaces::focus_shown(&screen);
            }
        }
    }
}

/// `WM_OVERVIEW`: asks applied (then a fresh snapshot, whatever came of them), refreshes, closes, a thread given up; then one fresh snapshot for every change meanwhile.
pub fn on_news() {
    loop {
        let next = MAIN.with_borrow(|m| m.news.as_ref().map(Receiver::try_recv));
        match next {
            Some(Ok(News::Asks { generation, asks })) => {
                let of = MAIN.with_borrow(|m| m.sent.resolve(generation).cloned());
                match of {
                    Ok(of) => apply(&asks, &of),
                    Err(Dropped::Stale { newest }) => {
                        let kept = MAIN.with_borrow(|m| m.sent.get(generation).cloned());
                        for ask in &asks {
                            let line = expose::dropped_text(ask, kept.as_ref(), generation, newest);
                            log!("overview: {line}");
                        }
                    }
                    Err(Dropped::Unknown) => log!(
                        "overview: {} asks dropped: snapshot {generation} is unknown",
                        asks.len()
                    ),
                }
                spaces_changed();
            }
            Some(Ok(News::Refresh)) => spaces_changed(),
            Some(Ok(News::Closed { by, card, preview })) => {
                let open_again = OPEN.load(Ordering::SeqCst);
                if !open_again {
                    spaces::hold_focus(false);
                }
                settle(&after_close(&by, card, preview.as_deref(), open_again));
            }
            Some(Ok(News::Unavailable)) => {
                RUNNING.store(false, Ordering::SeqCst);
                rearm();
                if !OPEN.load(Ordering::SeqCst) {
                    spaces::hold_focus(false);
                }
            }
            Some(Err(TryRecvError::Disconnected)) => {
                // The thread ended unasked (`WM_QUIT`, a failed `GetMessage`): the chords go back to Windows and `spaces` moves the foreground again.
                MAIN.with_borrow_mut(|m| m.news = None);
                RUNNING.store(false, Ordering::SeqCst);
                rearm();
                if OPEN.swap(false, Ordering::SeqCst) {
                    log!("overview: close by=ended");
                    keys::route(false);
                }
                spaces::hold_focus(false);
                break;
            }
            Some(Err(TryRecvError::Empty)) | None => break,
        }
    }
    let due = MAIN.with_borrow_mut(|m| std::mem::take(&mut m.due));
    if due && OPEN.load(Ordering::SeqCst) {
        let snapshot = fresh();
        send(Command::Snapshot(snapshot));
    }
}

/// Each ask through the snapshot it was made on; a refused one is logged and the rest go on.
fn apply(asks: &[Ask], of: &Snapshot) {
    for ask in asks {
        if let Err(e) = overview_spaces::apply(ask, of) {
            log!("overview: {}", expose::failed_text(ask, of, &e));
        }
        if let Ask::NextApp { back } = *ask {
            next_app(back);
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
        m.sent.push(snapshot.clone());
        // This one has everything changed so far.
        m.due = false;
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
        closing: None,
    };
    loop {
        // The channel is drained every turn, not only on a wake-up.
        loop {
            match commands.try_recv() {
                Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                    ui.close(None, None, None, true);
                    return;
                }
                Ok(command) => ui.command(command),
                Err(TryRecvError::Empty) => break,
            }
        }
        ui.events();
        if ui.animating() {
            // A frame, paced by the compositor; then what came meanwhile, without waiting.
            ui.frame();
            // SAFETY: `msg` outlives each call.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    ui.close(None, None, None, true);
                    return;
                }
                ui.message(&msg);
            }
            continue;
        }
        // SAFETY: `msg` outlives the call; 0 is WM_QUIT, -1 an error.
        if unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 <= 0 {
            ui.close(None, None, None, true);
            return;
        }
        ui.message(&msg);
    }
}

/// The overview thread's state.
struct Ui {
    engine: HWND,
    news: Sender<News>,
    open: Option<Open>,
    /// An overview on its way out: its close animation runs, then its windows go.
    closing: Option<Open>,
}

/// The overview on screen.
struct Open {
    overview: Overview,
    screens: Vec<ScreenWindows>,
    /// Each screen's device and work area, as the windows were made for them.
    made_for: Vec<(String, Rect)>,
    opened: Instant,
    timer: usize,
    /// One of its windows had the foreground, as `GetForegroundWindow` said; never from `WM_ACTIVATEAPP` alone.
    foreground: bool,
    /// The foreground at open, for an overview that has not had it; a later one that came with no input replaces it.
    before: HWND,
    /// Input counts only after this (`GetTickCount`): the last look at the foreground, and never within [`INPUT_GRACE_MS`] of the open; a Windows shortcut the hook let through counts from 1.5 s before it ([`SHORTCUT_GRACE_MS`](crate::decide::SHORTCUT_GRACE_MS)).
    checked: u32,
    /// The last look saw input that moved nothing: it still counts at the next.
    pending: bool,
    /// A refresh was asked for and its snapshot has not come.
    refreshing: bool,
    /// Per screen, the cards last placed and logged; none before the first, so even no cards log once.
    placed: Vec<Option<Vec<(isize, Rect)>>>,
    /// Per screen, App windows' tiles as last logged.
    tiles: Vec<Option<Vec<(isize, Rect)>>>,
    /// Per screen, the bar as last logged.
    bars: Vec<Option<BarLine>>,
    /// Per screen, the spaces whose close button showed at the last look.
    buttons: Vec<Vec<SpaceId>>,
    /// The card under the pointer, the enlarged one and the arrows' pick, as last logged.
    hovered: Option<isize>,
    enlarged: Option<(isize, Rect)>,
    selected: Option<isize>,
    /// The spaces a screen reader was told of last ([`Overview::view`]).
    told: Option<Vec<(usize, Vec<SpaceId>)>>,
    /// The `(screen, space)` the last input goes to.
    goes_to: Option<(usize, usize)>,
    /// An animation (open, close, a new layout) is under way; its end logs the `frames` line.
    animating: bool,
    /// The shown windows at the last look, to tell a new one.
    seen: Vec<isize>,
}

impl Open {
    fn owns(&self, hwnd: HWND) -> bool {
        self.screens.iter().any(|s| s.owns(hwnd))
    }

    /// Ms since it opened: the clock its motion runs on.
    fn now(&self) -> u32 {
        u32::try_from(self.opened.elapsed().as_millis()).unwrap_or(u32::MAX)
    }

    /// A new animation begins, unless one is under way: that one goes on, retargeted.
    fn begin(&mut self) {
        if !self.animating {
            for windows in &mut self.screens {
                windows.clear_trail();
            }
            self.animating = true;
        }
    }

    /// Every screen as its motion has it at `now`; an animation that has ended logs its frames.
    fn apply(&mut self, now: u32) {
        let record = self.animating;
        let mut moving = false;
        for windows in &mut self.screens {
            moving |= windows.apply(now, record);
        }
        if self.animating && !moving {
            self.end();
        }
    }

    /// The animation ends, or is cut short: its first card's window and every rect drawn of it.
    fn end(&mut self) {
        self.animating = false;
        if let Some((hwnd, rects)) = self.screens.iter().find_map(ScreenWindows::trail) {
            log!("overview: {}", expose::frames_text(hwnd, rects));
        }
    }

    /// The screen's bar's height, which it drops in from above; none in App windows.
    fn bar(&self, screen: usize) -> i32 {
        let bar = self
            .overview
            .layouts()
            .get(screen)
            .and_then(|l| l.bar.as_ref());
        bar.map_or(0, |b| b.strip.bottom - b.strip.top)
    }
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
            Command::Open {
                mode,
                by,
                app,
                snapshot,
            } => self.open(mode, &by, app.as_deref(), snapshot),
            Command::Switch {
                mode,
                by,
                app,
                snapshot,
            } => self.switch(mode, &by, app.as_deref(), snapshot),
            Command::Snapshot(snapshot) => {
                let Some(open) = &mut self.open else {
                    return;
                };
                open.refreshing = false;
                if made_for(&snapshot) != open.made_for {
                    self.close(Some("display"), None, None, true);
                    return;
                }
                self.input(Input::Snapshot(snapshot));
            }
            Command::Key(key) => self.input(Input::Key(key)),
            Command::Close { instant } => self.close(None, None, None, instant),
            Command::Stop => {}
        }
    }

    /// A thread timer's tick goes to [`Ui::tick`]; a window's message to its proc.
    fn message(&mut self, msg: &MSG) {
        if msg.hwnd.is_invalid() {
            if msg.message == WM_TIMER {
                self.tick();
            }
        } else {
            // SAFETY: dispatches what GetMessageW or PeekMessageW just filled in.
            unsafe { DispatchMessageW(msg) };
        }
    }

    /// An open, close or layout animation is under way.
    fn animating(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.animating) || self.closing.is_some()
    }

    /// One frame of the animation under way, then a wait till the compositor has shown it.
    fn frame(&mut self) {
        if let Some(open) = &mut self.open
            && open.animating
        {
            let now = open.now();
            open.apply(now);
        }
        let ended = match &mut self.closing {
            Some(closing) => {
                let now = closing.now();
                closing.apply(now);
                !closing.animating
            }
            None => false,
        };
        if ended && let Some(closing) = self.closing.take() {
            // Each card is on its window: the backdrop goes first, a frame before them.
            closing.screens.iter().for_each(|s| s.cover(false));
            next_frame();
            drop(closing);
            self.gone();
        }
        if self.animating() {
            next_frame();
        }
    }

    fn open(&mut self, mode: Mode, by: &str, app: Option<&str>, snapshot: Snapshot) {
        self.close(None, None, None, true);
        if snapshot.screens.is_empty() {
            if OPEN.swap(false, Ordering::SeqCst) {
                self.tell(News::Closed {
                    by: "none".to_owned(),
                    card: None,
                    preview: None,
                });
            }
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
        // SAFETY: plain query; none of its windows exists yet.
        let in_front = unsafe { GetForegroundWindow() };
        let above = (!in_front.is_invalid())
            .then(|| desktops::runs_above(in_front))
            .flatten();
        let mut pid = 0;
        // SAFETY: plain queries; `pid` outlives them.
        let own = !in_front.is_invalid()
            && unsafe { GetWindowThreadProcessId(in_front, Some(&mut pid)) } != 0
            && pid == unsafe { GetCurrentProcessId() };
        let keyboard = overview_keys(keys::healthy(), own, above);
        // Before the open line: a test reads it as this open's.
        if let OverviewKeys::Focus(why) = keyboard {
            log!("overview: keys by focus: {why}");
        }
        let (instant, routed) = (!animates(), keyboard == OverviewKeys::Route);
        let mut made = Vec::new();
        for screen in &snapshot.screens {
            match ScreenWindows::create(
                screen.covered(),
                screen.scale,
                colour,
                shell,
                instant,
                routed,
            ) {
                Ok(windows) => made.push(windows),
                Err(e) => {
                    drop(made);
                    self.unavailable(&format!("{}: {e}", screen.device));
                    return;
                }
            }
        }
        SHOWN.store(true, Ordering::SeqCst);
        log!("overview: {}", expose::open_text(mode, app, by, made.len()));
        // The hook takes the keyboard the whole time it is open; where it cannot see the window in front, the overview's own window does.
        keys::route(routed);
        // SAFETY: a thread timer: its WM_TIMER comes to this thread's loop with no window.
        let timer = unsafe { SetTimer(None, 0, FOLLOW_MS, None) };
        let placed = vec![None; made.len()];
        let tiles = vec![None; made.len()];
        let bars = vec![None; made.len()];
        let buttons = vec![Vec::new(); made.len()];
        let mut open = Open {
            made_for: made_for(&snapshot),
            overview: Overview::open(mode, snapshot),
            screens: made,
            opened: Instant::now(),
            timer,
            foreground: false,
            before: HWND::default(),
            checked: 0,
            pending: false,
            refreshing: false,
            placed,
            tiles,
            bars,
            buttons,
            hovered: None,
            enlarged: None,
            selected: None,
            told: None,
            goes_to: None,
            animating: false,
            seen: Vec::new(),
        };
        // The bar drops in and what has no card fades, from before anything shows.
        open.begin();
        let now = open.now();
        for i in 0..open.screens.len() {
            let bar = open.bar(i);
            let here = open.overview.seen_on(i, None);
            let cards = open.overview.layouts().get(i).map(|l| l.cards.as_slice());
            if let Some(windows) = open.screens.get_mut(i) {
                windows.arrive(bar, &here, cards.unwrap_or_default(), now);
            }
        }
        self.open = Some(open);
        // The first frame: each window drawn where it is, the backdrop clear, the bar above its place.
        self.place();
        let Some(open) = &mut self.open else {
            return;
        };
        for windows in &open.screens {
            windows.show();
        }
        if !instant {
            // Once that frame is seen, the backdrop hides the real windows under it.
            next_frame();
            open.screens.iter().for_each(|s| s.cover(true));
        }
        // SAFETY: plain query.
        open.before = unsafe { GetForegroundWindow() };
        // The snapshot's windows: one shown since it was taken is new.
        let spaces = open
            .overview
            .snapshot()
            .screens
            .iter()
            .flat_map(|s| &s.spaces);
        open.seen = spaces.flat_map(|s| &s.windows).map(|w| w.hwnd).collect();
        if !OPEN.load(Ordering::SeqCst) {
            // Closed, or quit, while opening: no foreground taken.
            self.close(None, None, None, true);
            return;
        }
        let Some(open) = &mut self.open else {
            return;
        };
        let target = pointer_screen(&open.made_for)
            .and_then(|i| open.screens.get(i))
            .map(ScreenWindows::cards);
        // No ask after a close or quit that came meanwhile; none at all while the hook routes the keys.
        if let Some(target) = target.filter(|_| !routed) {
            focus_while(target, || OPEN.load(Ordering::SeqCst));
            open.foreground = open.owns(front());
            if !open.foreground {
                log!("overview: no foreground");
            }
        }
        // SAFETY: plain query.
        open.checked = unsafe { GetTickCount() }.wrapping_add(INPUT_GRACE_MS);
        // Showing and focusing took their time: the animation starts with the first frame anyone sees.
        let now = open.now();
        for windows in &mut open.screens {
            windows.restart(now);
        }
    }

    /// Not opened, and never again: the chords go back to Windows.
    fn unavailable(&mut self, why: &str) {
        log!("overview: unavailable: {why}");
        OPEN.store(false, Ordering::SeqCst);
        RUNNING.store(false, Ordering::SeqCst);
        keys::route(false);
        self.tell(News::Unavailable);
    }

    /// The open overview shows `mode` in its windows: its state anew, every line logged again, and each card flying to its new place; App windows' bar goes at once, Mission Control's drops in.
    fn switch(&mut self, mode: Mode, by: &str, app: Option<&str>, snapshot: Snapshot) {
        let Some(open) = &mut self.open else {
            return;
        };
        if made_for(&snapshot) != open.made_for {
            self.close(Some("display"), None, None, true);
            return;
        }
        log!(
            "overview: {}",
            expose::open_text(mode, app, by, open.screens.len())
        );
        let from = open.overview.mode();
        open.overview = Overview::open(mode, snapshot);
        open.refreshing = false;
        open.placed.fill(None);
        open.tiles.fill(None);
        open.bars.fill(None);
        open.buttons.iter_mut().for_each(Vec::clear);
        (open.hovered, open.enlarged, open.selected) = (None, None, None);
        open.told = None;
        // Moved or not, it ends with a frames line, as an open does.
        open.begin();
        if from == Mode::AppWindows && mode == Mode::Mission {
            let now = open.now();
            for i in 0..open.screens.len() {
                let bar = open.bar(i);
                if let Some(windows) = open.screens.get_mut(i) {
                    windows.drop_bar(bar, now);
                }
            }
        }
        self.place();
    }

    /// Thumbnails and chrome follow the layouts; a screen's cards and bar are logged each time they change, a close button as it shows, a hovered or enlarged card as it does.
    fn place(&mut self) {
        let Some(open) = &mut self.open else {
            return;
        };
        let now = open.now();
        let overview = &open.overview;
        let dragged = overview.dragged().map(|d| d.0);
        let mut moves = false;
        let screens = open.screens.iter_mut().zip(&mut open.placed);
        let screens = screens.zip(&mut open.bars).zip(&mut open.buttons);
        let screens = screens.zip(&mut open.tiles).zip(&open.made_for);
        for (i, (((((windows, placed), logged), shown), tiles), (device, _))) in screens.enumerate()
        {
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
            if tiles.as_ref() != Some(&layout.tiles) {
                for &(hwnd, at) in &layout.tiles {
                    log!("overview: {}", expose::tile_text(device, hwnd, at));
                }
                *tiles = Some(layout.tiles.clone());
            }
            windows.span(layout.covered);
            // Registered in this order, which is DWM's from bottom to top; a new card flies in from its window.
            let stack = overview.stack(i);
            let start = |hwnd: isize| overview.window(hwnd).map(|w| w.frame);
            moves |= windows.place(&layout.cards, &stack.hidden, start, now);
            moves |= windows.place_minis(&stack.minis, now);
            moves |= windows.place_top(&stack.top, &stack.lifted, dragged, now);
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
        // Stored before its line, so a chord sent once the line shows finds it.
        HOVERED.store(hovered.unwrap_or(0), Ordering::SeqCst);
        if hovered != open.hovered
            && let Some(hwnd) = hovered
        {
            log!("overview: {}", expose::hover_text(hwnd));
        }
        open.hovered = hovered;
        let view = Some(overview.view());
        if view != open.told {
            reader::say(&overview.spoken());
            open.told = view;
        }
        let selected = overview.selected();
        if selected != open.selected
            && let Some(hwnd) = selected
        {
            reader::say(overview.name(hwnd));
            log!("overview: {}", expose::select_text(hwnd));
        }
        open.selected = selected;
        let enlarged = overview.enlarged();
        if enlarged != open.enlarged
            && let Some((hwnd, at)) = enlarged
        {
            log!("overview: {}", expose::enlarge_text(hwnd, at));
        }
        open.enlarged = enlarged;
        // Each part goes from where it shows to its new place, under way or not.
        if moves {
            open.begin();
        }
        open.apply(now);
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
        let snapshot = open.overview.snapshot();
        let generation = snapshot.generation;
        // The screen whose shown space a clicked preview changes.
        let shows = expose::shown_changed(&asks, snapshot);
        let preview = asks.iter().any(|a| matches!(a, Ask::Show { .. }));
        open.goes_to = expose::goes_to(&asks);
        self.place();
        let close = asks.contains(&Ask::Close);
        let rest: Vec<Ask> = asks.into_iter().filter(|a| *a != Ask::Close).collect();
        let card = rest.iter().find_map(|a| match *a {
            Ask::Activate { hwnd, .. } => Some(hwnd),
            _ => None,
        });
        let tile = rest.iter().any(|a| matches!(a, Ask::Restore { .. }));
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
            // Its own foreground to give where it took one; else the empty input lets wingspan give it.
            focus(HWND(hwnd as *mut _));
        }
        let by = match (card, preview, tile) {
            (Some(_), _, _) => "card",
            (None, true, _) => "preview",
            (None, false, true) => "tile",
            _ => by,
        };
        self.close(Some(by), card, shows, false);
    }

    fn events(&mut self) {
        while let Some(event) = screens::next_event() {
            match event {
                Event::Input(input) => self.input(input),
                // A refused SetForegroundWindow can still activate a window in its own queue: Windows is asked.
                Event::Active(true) => {
                    if let Some(open) = &mut self.open
                        && open.owns(front())
                    {
                        open.foreground = true;
                    }
                }
                Event::Active(false) => {
                    if self.lost() {
                        self.input(Input::Lost);
                    }
                }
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
            }) || l.tiles.iter().any(|&(hwnd, _)| {
                let h = HWND(hwnd as *mut _);
                // SAFETY: plain queries; a stale handle answers false.
                unsafe { !IsWindow(h).as_bool() || !IsIconic(h).as_bool() }
            })
        });
        // One on a space not shown, which no card shows and `spaces` says nothing of: closed, hidden, minimized or restored.
        let changed = changed
            || expose::windows_changed(overview.snapshot(), |hwnd| {
                let h = HWND(hwnd as *mut _);
                // SAFETY: plain queries; a stale handle answers false.
                unsafe {
                    Look {
                        exists: IsWindow(h).as_bool(),
                        visible: IsWindowVisible(h).as_bool(),
                        minimized: IsIconic(h).as_bool(),
                    }
                }
            });
        // A window shown since the last look, which Alt+Tab lists, wants a card too.
        let shown = overview_spaces::shown_windows();
        open.seen.retain(|h| shown.contains(h));
        let new = shown.into_iter().filter(|h| !open.seen.contains(h));
        let (listed, unlisted): (Vec<isize>, Vec<isize>) =
            new.partition(|&h| overview_spaces::listed(h));
        open.seen.extend(unlisted);
        let refresh = (changed || !listed.is_empty()) && !open.refreshing;
        if refresh {
            open.refreshing = true;
            // Seen once a refresh is on its way for it; till then each tick looks again.
            open.seen.extend(listed);
        }
        let lost = self.lost();
        if refresh {
            self.tell(News::Refresh);
        }
        self.input(Input::Tick(ms));
        if lost {
            self.input(Input::Lost);
        }
    }

    /// Another window has the foreground: one the overview had, or (never had) one that came with input this look or the last; input is any since the previous look, or a Windows shortcut the hook let through within 1.5 s before it.
    fn lost(&mut self) -> bool {
        let Some(open) = &mut self.open else {
            return false;
        };
        let now = front();
        let ours = open.owns(now);
        if ours {
            open.foreground = true;
        }
        // SAFETY: plain query; taken first, so input that comes meanwhile counts at the next look too.
        let looked = unsafe { GetTickCount() };
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: plain query into a struct whose size says so.
        let known = unsafe { GetLastInputInfo(&mut last) }.as_bool();
        // A Windows shortcut the hook let through counts a while longer: its window (Win+R's Run) can take a second.
        let input_since = (known && ticks_after(last.dwTime, open.checked))
            || keys::shortcut_at().is_some_and(|at| shortcut_counts(at, open.checked));
        if ticks_after(looked, open.checked) {
            open.checked = looked;
        }
        let mut before = open.before.0 as isize;
        let lost = lost_foreground(
            ours,
            open.foreground,
            now.0 as isize,
            &mut before,
            &mut open.pending,
            input_since,
        );
        open.before = HWND(before as *mut _);
        lost
    }

    /// `by`: the overview closed itself, logs it here and tells the main thread, with `preview`, the screen whose preview was clicked; `None`: the main thread closed it. The cards fly home from where they show, `raise`'s on top; `instant` (a quit, a lock, a display change, a new open): in one frame, and a close under way ends too.
    fn close(
        &mut self,
        by: Option<&str>,
        raise: Option<isize>,
        preview: Option<String>,
        instant: bool,
    ) {
        let started = Instant::now();
        if instant {
            self.finish_closing();
        }
        let Some(mut open) = self.open.take() else {
            return;
        };
        HOVERED.store(0, Ordering::SeqCst);
        reader::say("");
        if let Some(by) = by
            && OPEN.swap(false, Ordering::SeqCst)
        {
            log!("overview: close by={by}");
            // There `spaces` lets go of the foreground, and gives it where the close says.
            self.tell(News::Closed {
                by: by.to_owned(),
                card: raise,
                preview,
            });
        }
        // The keyboard is Windows' again as the close starts, not once its animation ends.
        keys::route(false);
        // SAFETY: the thread timer set at open.
        let _ = unsafe { KillTimer(None, open.timer) };
        if open.animating {
            // Cut short: it still says what it drew.
            open.end();
        }
        let instant = instant || !animates();
        let now = open.now();
        open.begin();
        for i in 0..open.screens.len() {
            let bar = open.bar(i);
            let overview = &open.overview;
            let space = open.goes_to.filter(|to| to.0 == i).map(|to| to.1);
            let here = overview.seen_on(i, space);
            let here: Vec<isize> = here.into_iter().map(|w| w.0).collect();
            let side = if instant {
                0
            } else {
                overview.slides_from(i, space)
            };
            if let Some(windows) = open.screens.get_mut(i) {
                windows.set_instant(instant);
                windows.leave(bar, (&here, side), |hwnd| home(overview, hwnd), raise, now);
            }
        }
        open.apply(now);
        if open.animating {
            self.closing = Some(open);
        } else {
            drop(open);
            self.gone();
            // Its windows should go within a frame or two; a slow one is worth a line.
            let ms = started.elapsed().as_millis();
            if ms >= SLOW_CLOSE_MS {
                log!("overview: close took {ms} ms");
            }
        }
    }

    /// A close under way ends now: its windows go.
    fn finish_closing(&mut self) {
        let Some(mut closing) = self.closing.take() else {
            return;
        };
        if closing.animating {
            closing.end();
        }
        drop(closing);
        self.gone();
    }

    /// Windows went: whether any are still shown, and what they said while going is for nobody. Any overview window still about that no live overview owns goes too.
    fn gone(&mut self) {
        let shown = self.open.is_some() || self.closing.is_some();
        SHOWN.store(shown, Ordering::SeqCst);
        screens::forget_events();
        let live = self.open.iter().chain(&self.closing);
        let owned: Vec<isize> = live
            .flat_map(|o| &o.screens)
            .flat_map(ScreenWindows::handles)
            .collect();
        let swept = screens::sweep(&owned);
        if !swept.is_empty() {
            log!(
                "overview: swept {} leftover: {}",
                swept.len(),
                swept.join(" ")
            );
        }
    }
}

/// Waits till the compositor has shown the next frame.
fn next_frame() {
    // SAFETY: plain query.
    let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
    let asked = Instant::now();
    // SAFETY: plain call; it returns once the compositor has shown the next frame.
    let composed = !remote && unsafe { DwmFlush() }.is_ok();
    // A remote session's compositor may never answer; none, or nothing to show: about 60 Hz.
    if !composed || asked.elapsed() < FLUSH_AT_LEAST {
        thread::sleep(FRAME_GUESS);
    }
}

/// Where a card flies home to: its window's frame now, else as the snapshot had it; none for a minimized window.
fn home(overview: &Overview, hwnd: isize) -> Option<Rect> {
    let h = HWND(hwnd as *mut _);
    // SAFETY: plain query; a stale handle answers false.
    if unsafe { IsIconic(h) }.as_bool() {
        return None;
    }
    let now = overview_spaces::frame(h);
    let empty = now.right <= now.left || now.bottom <= now.top;
    if empty {
        overview.window(hwnd).map(|w| w.frame)
    } else {
        Some(now)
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

/// [`focus_while`] with nothing to stop it: still three asks at most.
pub(crate) fn focus(hwnd: HWND) -> bool {
    focus_while(hwnd, || true)
}

/// Windows lets the last input's sender take the foreground: an empty mouse event before each ask, up to three asks, each after the first only while nobody else took it; none once `still` is false.
fn focus_while(hwnd: HWND, still: impl Fn() -> bool) -> bool {
    let found = front();
    let mut asked = 0;
    loop {
        let now = front();
        if now == hwnd {
            return true;
        }
        // SAFETY: plain query.
        let there = unsafe { IsWindow(hwnd) }.as_bool();
        if !there || !still() || !may_ask_foreground(asked, now.0 as isize, found.0 as isize) {
            return false;
        }
        let empty = INPUT {
            r#type: INPUT_MOUSE,
            ..Default::default()
        };
        // SAFETY: plain calls; a refusal leaves the foreground as it was.
        let granted = unsafe {
            SendInput(&[empty], size_of::<INPUT>() as i32);
            SetForegroundWindow(hwnd).as_bool()
        };
        asked += 1;
        if granted {
            return true;
        }
        thread::sleep(FOCUS_GAP);
    }
}

/// The foreground window now.
fn front() -> HWND {
    // SAFETY: plain query.
    unsafe { GetForegroundWindow() }
}
