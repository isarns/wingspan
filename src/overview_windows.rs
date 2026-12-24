//! One screen's overview windows: a backdrop with the wallpaper, and a cards window of live thumbnails taking the input.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use windows::Win32::Foundation::{
    BOOL, COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_RECTSOURCE,
    DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
    UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumThreadWindows, GWL_EXSTYLE, GetClassNameW,
    GetWindowLongW, GetWindowRect, HTTRANSPARENT, HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, LoadCursorW,
    MA_ACTIVATE, MA_NOACTIVATE, MA_NOACTIVATEANDEAT, RegisterClassW, SC_KEYMENU, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowPos,
    ShowWindow, WINDOW_EX_STYLE, WM_ACTIVATEAPP, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETDPISCALEDSIZE, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SYSCOMMAND, WM_SYSKEYDOWN,
    WM_SYSKEYUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::chrome::{CHROME_CLASS, Chrome, Scene};
use crate::decide::leftovers;
use crate::expose::{Input, Mini, Motion, Part, Source, key_of, level, shifted};
use crate::log;
use crate::motion::Rect;

/// The end-to-end driver looks for these classes.
pub const CARDS_CLASS: PCWSTR = w!("wingspan-overview");
pub const BACKDROP_CLASS: PCWSTR = w!("wingspan-overview-backdrop");

/// What the procs saw; the overview thread's loop handles it, never a proc (they run inside calls).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Input(Input),
    /// `WM_ACTIVATEAPP`: wingspan's overview got (true) or lost the foreground.
    Active(bool),
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Event>> = const { RefCell::new(VecDeque::new()) };
    /// The left button went down on a cards window and has not come up.
    static PRESSED: Cell<bool> = const { Cell::new(false) };
    /// The pointer's last place, for the release a lost capture still owes.
    static LAST: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    /// What the backdrops paint under the wallpaper (a `COLORREF`).
    static COLOUR: Cell<u32> = const { Cell::new(0) };
    /// The overview is on its way out: its cards windows take no click and no foreground.
    static CLOSING: Cell<bool> = const { Cell::new(false) };
}

fn push(event: Event) {
    EVENTS.with_borrow_mut(|events| events.push_back(event));
}

pub fn next_event() -> Option<Event> {
    EVENTS.with_borrow_mut(VecDeque::pop_front)
}

/// After a close: what the windows said while going is for nobody.
pub fn forget_events() {
    EVENTS.with_borrow_mut(VecDeque::clear);
    PRESSED.set(false);
}

/// Both classes, on the overview thread; one already registered (a restart) is fine.
pub fn register() -> Result<(), String> {
    // SAFETY: static class names; the procs match WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        for (class, proc) in [
            (CARDS_CLASS, cards_proc as WndProc),
            (BACKDROP_CLASS, backdrop_proc as WndProc),
        ] {
            let registration = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                hCursor: cursor,
                lpszClassName: class,
                ..Default::default()
            };
            if RegisterClassW(&registration) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(format!(
                    "register a window class: {}",
                    windows::core::Error::from_win32()
                ));
            }
        }
    }
    Ok(())
}

type WndProc = extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

/// Each card's rects drawn in one animation are kept up to this many (about 10 s at 60 Hz).
const TRAIL_MAX: usize = 600;

/// A thumbnail on a cards window: what it shows and what DWM was last told.
struct Thumb {
    part: Part,
    source: isize,
    /// The part of the source it shows (virtual-screen pixels); none for all of it.
    from: Option<Rect>,
    /// None where DWM refused it.
    handle: Option<isize>,
    /// The client rect and opacity DWM was last given.
    drawn: Option<(Rect, u8)>,
    /// A placement failed and was logged; later ones are not.
    failed: bool,
}

impl Thumb {
    /// Registered on `on` now, so it draws above every thumbnail registered before it.
    fn new(on: HWND, part: Part, source: isize, from: Option<Rect>, what: &str) -> Thumb {
        // SAFETY: plain call; the source may be gone, then DWM refuses.
        let handle = unsafe { DwmRegisterThumbnail(on, HWND(source as *mut _)) };
        let handle =
            handle.inspect_err(|e| log!("overview: no {what} thumbnail of {source:#x}: {e}"));
        Thumb {
            part,
            source,
            from,
            handle: handle.ok(),
            drawn: None,
            failed: false,
        }
    }

    /// At `at` (client pixels) with `opacity`, unless DWM was told so already.
    fn draw(&mut self, at: Rect, opacity: u8) {
        let Some(handle) = self.handle else {
            return;
        };
        if self.drawn == Some((at, opacity)) {
            return;
        }
        self.drawn = Some((at, opacity));
        let source = HWND(self.source as *mut _);
        if let Err(e) = show(handle, source, self.from, at, opacity)
            && !std::mem::replace(&mut self.failed, true)
        {
            log!("overview: thumbnail of {:#x} not placed: {e}", self.source);
        }
    }
}

impl Drop for Thumb {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: a thumbnail of ours, unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(handle) };
        }
    }
}

/// One screen's windows; dropping it unregisters every thumbnail and destroys them all.
pub struct ScreenWindows {
    /// What they cover ([`ScreenWindows::span`]).
    work: Rect,
    backdrop: HWND,
    cards: HWND,
    /// The shell's desktop window, which the wallpaper and the bar's previews show.
    shell: Option<HWND>,
    wallpaper: Option<isize>,
    /// The cards' thumbnails; DWM stacks them in the order registered.
    thumbs: Vec<Thumb>,
    /// The windows on the space its screen shows, or will once closed; any other's card fades as it flies.
    here: Vec<isize>,
    /// Those of them with no card, each in its place: they fade out as it opens and in as it closes.
    rest: Vec<Thumb>,
    /// The cards and the windows whose card hides, as last placed.
    placed: (Vec<(isize, Rect)>, Vec<isize>),
    /// The bar previews' thumbnails as last placed, and theirs.
    minis: Vec<Mini>,
    mini_thumbs: Vec<Thumb>,
    /// What draws above the rest as last placed (a dragged preview's thumbnails, lifted cards, the dragged one), and theirs.
    top: (Vec<Mini>, Vec<(isize, Rect)>, Option<isize>),
    top_thumbs: Vec<Thumb>,
    /// A thumbnail was registered after the top ones, which must be registered again to stay above.
    restack: bool,
    /// Labels and buttons over the cards; none if it could not be made.
    chrome: Option<Chrome>,
    /// What the chrome draws once every part has landed.
    scene: Option<Scene>,
    /// Whether it last drew the ring and the border, which wait for a card or preview on its way; none if it must draw again.
    framed: Option<(bool, bool)>,
    /// Where each card, preview thumbnail, the opacity of the rest and the bar's drop are on their way to.
    motion: Motion,
    /// Each card's rects (relative to what they cover) drawn since the animation began.
    trail: Vec<(isize, Vec<Rect>)>,
}

impl ScreenWindows {
    /// Hidden until [`ScreenWindows::show`]; `scale` is DPI / 96, `colour` a `COLORREF`, `shell` the wallpaper's window; `instant`: no animation; `routed`: the hook routes the keys, so no click takes the foreground.
    pub fn create(
        work: Rect,
        scale: f32,
        colour: u32,
        shell: Option<HWND>,
        instant: bool,
        routed: bool,
    ) -> Result<ScreenWindows, String> {
        COLOUR.set(colour);
        CLOSING.set(false);
        let backdrop = create(
            BACKDROP_CLASS,
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
            work,
        )
        .map_err(|e| format!("the backdrop: {e}"))?;
        let mut made = ScreenWindows {
            work,
            backdrop,
            cards: HWND::default(),
            shell,
            wallpaper: None,
            thumbs: Vec::new(),
            here: Vec::new(),
            rest: Vec::new(),
            placed: (Vec::new(), Vec::new()),
            minis: Vec::new(),
            mini_thumbs: Vec::new(),
            top: (Vec::new(), Vec::new(), None),
            top_thumbs: Vec::new(),
            restack: false,
            chrome: None,
            scene: None,
            framed: None,
            motion: Motion::new(instant),
            trail: Vec::new(),
        };
        // Routed, a click must leave the foreground where it is; by focus, a click may still give it the keyboard.
        let activate = if routed {
            WS_EX_NOACTIVATE
        } else {
            WINDOW_EX_STYLE(0)
        };
        made.cards = create(
            CARDS_CLASS,
            WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP | activate | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            work,
        )
        .map_err(|e| format!("the cards window: {e}"))?;
        if let Some(shell) = shell {
            let size = work.relative_to(work);
            made.wallpaper = thumbnail(backdrop, shell, Some(work), size)
                .inspect_err(|e| log!("overview: no wallpaper thumbnail: {e}; its colour only"))
                .ok();
        }
        made.chrome = Chrome::new(made.cards, work, scale)
            .inspect_err(|e| log!("overview: no chrome: {e}"))
            .ok();
        Ok(made)
    }

    /// Its windows over `area` from now on (its screen shows a full-screen space, or no longer does).
    pub fn span(&mut self, area: Rect) {
        if area == self.work {
            return;
        }
        self.work = area;
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        for window in [self.backdrop, self.cards] {
            // SAFETY: windows of this thread.
            let moved = unsafe {
                SetWindowPos(
                    window,
                    HWND::default(),
                    area.left,
                    area.top,
                    width,
                    height,
                    flags,
                )
            };
            if let Err(e) = moved {
                log!("overview: a window not resized: {e}");
            }
        }
        if let (Some(thumb), Some(shell)) = (self.wallpaper, self.shell)
            && let Err(e) = show(thumb, shell, Some(area), area.relative_to(area), 255)
        {
            log!("overview: wallpaper not resized: {e}");
        }
        if let Some(chrome) = &mut self.chrome {
            chrome.cover(area);
        }
        self.scene = None;
    }

    /// The backdrop, then the cards window above it; neither takes the foreground.
    pub fn show(&self) {
        // SAFETY: windows of this thread.
        unsafe {
            let _ = ShowWindow(self.backdrop, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(self.backdrop);
            let _ = ShowWindow(self.cards, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                self.cards,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn cards(&self) -> HWND {
        self.cards
    }

    /// Its windows: cards, backdrop and chrome.
    pub fn handles(&self) -> Vec<isize> {
        let chrome = self.chrome.as_ref().map(Chrome::window);
        let all = [Some(self.cards), Some(self.backdrop), chrome];
        all.into_iter().flatten().map(|h| h.0 as isize).collect()
    }

    pub fn owns(&self, hwnd: HWND) -> bool {
        let chrome = self.chrome.as_ref().map(Chrome::window);
        hwnd == self.cards || hwnd == self.backdrop || chrome == Some(hwnd)
    }

    /// No animation from now on (Windows' effects were turned off), or animation again.
    pub fn set_instant(&mut self, instant: bool) {
        self.motion.set_instant(instant);
    }

    /// Every part's way plays again from its start at `now`, the first frame these windows can show.
    pub fn restart(&mut self, now: u32) {
        self.motion.restart(now);
    }

    /// Opening, before any card is placed: the bar, `bar` high, drops in from above its place, and the windows of `here` (front to back) with none of `cards` fade where they are; animated, the backdrop stays clear till [`ScreenWindows::cover`].
    pub fn arrive(&mut self, bar: i32, here: &[(isize, Rect)], cards: &[(isize, Rect)], now: u32) {
        self.here = here.iter().map(|w| w.0).collect();
        self.motion.aim(Part::Rest, level(0), level(255), now);
        self.motion.aim(Part::Bar, level(0), level(-bar), now);
        self.slide(now);
        if self.motion.instant() {
            return;
        }
        self.cover(false);
        for &(window, at) in here.iter().rev() {
            if !cards.iter().any(|c| c.0 == window) {
                self.stand(window, at, now);
            }
        }
    }

    /// A window with no card, where it is.
    fn stand(&mut self, window: isize, at: Rect, now: u32) {
        let part = Part::Card(window);
        self.motion.snap(part, at, now);
        let thumb = Thumb::new(self.cards, part, window, None, "window");
        self.rest.push(thumb);
    }

    /// The backdrop hides the screen's windows, or nothing: only while each is drawn in its place, so nobody sees it come or go.
    pub fn cover(&self, on: bool) {
        let alpha = if on { 255 } else { 0 };
        // SAFETY: our own window; a refusal leaves the alpha as it was.
        let _ = unsafe { SetLayeredWindowAttributes(self.backdrop, COLORREF(0), alpha, LWA_ALPHA) };
    }

    /// Switched to Mission Control: the bar, `bar` high, drops in from above its place.
    pub fn drop_bar(&mut self, bar: i32, now: u32) {
        self.motion.snap(Part::Bar, level(-bar), now);
        self.motion.aim(Part::Bar, level(0), level(-bar), now);
    }

    /// Closing: every card shown here flies to its window's `frame` and the bar rises `bar`; `here` is what the screen shows then, front to back, but `raise` in front of all. Another space's windows come in from `side` pixels aside, and the cards go the other way.
    pub fn leave(
        &mut self,
        bar: i32,
        (here, side): (&[isize], i32),
        frame: impl Fn(isize) -> Option<Rect>,
        raise: Option<isize>,
        now: u32,
    ) {
        CLOSING.set(true);
        self.motion.aim(Part::Rest, level(255), level(0), now);
        self.motion.aim(Part::Bar, level(-bar), level(0), now);
        let shown = self.shown_cards();
        for &window in &shown {
            let to = if side != 0 && !here.contains(&window) {
                let card = self.motion.at(Part::Card(window), now);
                card.map(|at| shifted(at, -side))
            } else {
                frame(window)
            };
            if let Some(to) = to {
                self.motion.aim(Part::Card(window), to, to, now);
            }
        }
        // Nothing flies in an instant close: more would only be DWM work before the windows go.
        if self.motion.instant() {
            self.cover(false);
            return;
        }
        self.stack_home((here, side), &shown, frame, raise, now);
        // A hovered card's ring and title would stay behind as it flies home.
        if let Some(scene) = &self.scene {
            let bare = Scene {
                ring: None,
                title: None,
                ..scene.clone()
            };
            self.draw(&bare);
        }
    }

    /// Every thumbnail that flies, slides or fades home registered again, back to front as the windows stand then: those of another space, then `here`'s, `raise`'s last.
    fn stack_home(
        &mut self,
        (here, side): (&[isize], i32),
        shown: &[isize],
        frame: impl Fn(isize) -> Option<Rect>,
        raise: Option<isize>,
        now: u32,
    ) {
        self.here = here.to_vec();
        let away = shown.iter().filter(|w| !here.contains(w));
        let mut order: Vec<isize> = away.chain(here.iter().rev()).copied().collect();
        if let Some(at) = order.iter().position(|&w| Some(w) == raise) {
            let front = order.remove(at);
            order.push(front);
        }
        if side != 0 {
            // Both spaces slide, neither fades.
            self.here.clone_from(&order);
            self.motion.snap(Part::Rest, level(255), now);
        }
        let top = std::mem::take(&mut self.top_thumbs);
        let (lifted, top): (Vec<Thumb>, Vec<Thumb>) =
            (top.into_iter()).partition(|t| matches!(t.part, Part::Card(_)));
        self.top_thumbs = top;
        let old = (
            std::mem::take(&mut self.thumbs),
            std::mem::take(&mut self.rest),
            lifted,
        );
        self.placed.1.retain(|w| !shown.contains(w));
        for window in order {
            if shown.contains(&window) {
                let part = Part::Card(window);
                let thumb = Thumb::new(self.cards, part, window, None, "card");
                self.thumbs.push(thumb);
            } else if let Some(at) = frame(window) {
                self.stand(window, shifted(at, side), now);
                self.motion.aim(Part::Card(window), at, at, now);
            }
        }
        self.apply(now, false);
        // Gone only once the new ones are in their place.
        drop(old);
    }

    /// The windows whose card shows here: resting and not hidden, or lifted; in layout order, then lifted ones from elsewhere.
    fn shown_cards(&self) -> Vec<isize> {
        let (cards, hidden) = &self.placed;
        let lifted: Vec<isize> = (self.top_thumbs.iter())
            .filter_map(|t| match t.part {
                Part::Card(window) => Some(window),
                _ => None,
            })
            .collect();
        let resting = cards.iter().map(|c| c.0);
        let mut shown: Vec<isize> = resting
            .filter(|w| !hidden.contains(w) || lifted.contains(w))
            .collect();
        let others: Vec<isize> = lifted.into_iter().filter(|w| !shown.contains(w)).collect();
        shown.extend(others);
        shown
    }

    /// The cards' targets: a thumbnail each, registered back to front, hidden for the windows in `hidden`; a new card flies in from `start` (its window's frame).
    pub fn place(
        &mut self,
        cards: &[(isize, Rect)],
        hidden: &[isize],
        start: impl Fn(isize) -> Option<Rect>,
        now: u32,
    ) -> bool {
        if self.placed.0 == cards && self.placed.1 == hidden {
            return false;
        }
        self.thumbs
            .retain(|t| cards.iter().any(|c| c.0 == t.source));
        // While they fly they overlap: the front window registers last, to draw on top.
        for &(window, _) in cards.iter().rev() {
            if self.thumbs.iter().any(|t| t.source == window) {
                continue;
            }
            let thumb = Thumb::new(self.cards, Part::Card(window), window, None, "card");
            if thumb.handle.is_some() {
                self.thumbs.push(thumb);
                self.restack = true;
            }
        }
        let mut moves = false;
        for &(window, at) in cards {
            // A hidden card keeps its path; a lifted one's is led by `place_top`.
            if !hidden.contains(&window) {
                let from = start(window).unwrap_or(at);
                moves |= self.motion.aim(Part::Card(window), at, from, now);
            }
        }
        self.placed = (cards.to_vec(), hidden.to_vec());
        moves
    }

    /// A mini's source window; none for the desktop if the shell's window is unknown.
    fn source_of(&self, mini: &Mini) -> Option<isize> {
        match mini.of {
            Source::Desktop => Some(self.shell?.0 as isize),
            Source::Window(hwnd) => Some(hwnd),
        }
    }

    /// The bar previews' targets, back to front; registered again only when their sources change; none while it is collapsed.
    pub fn place_minis(&mut self, minis: &[Mini], now: u32) -> bool {
        if minis == self.minis {
            return false;
        }
        let layers: Vec<(Part, isize, Rect)> = minis
            .iter()
            .filter_map(|m| Some((Part::Mini(m.space, m.of), self.source_of(m)?, m.from)))
            .collect();
        let same = layers.len() == self.mini_thumbs.len()
            && (layers.iter().zip(&self.mini_thumbs))
                .all(|(l, t)| l.0 == t.part && l.1 == t.source);
        if same {
            for (&(_, _, from), thumb) in layers.iter().zip(&mut self.mini_thumbs) {
                if thumb.from != Some(from) {
                    thumb.from = Some(from);
                    thumb.drawn = None;
                }
            }
        } else {
            self.mini_thumbs.clear();
            for &(part, source, from) in &layers {
                let thumb = Thumb::new(self.cards, part, source, Some(from), "preview");
                self.mini_thumbs.push(thumb);
            }
            self.restack = true;
        }
        let mut moves = false;
        for m in minis {
            moves |= self.motion.aim(Part::Mini(m.space, m.of), m.at, m.at, now);
        }
        self.minis = minis.to_vec();
        moves
    }

    /// Above everything, in order: a dragged preview's thumbnails, then lifted cards; registered last, and moved in place while their sources stay the same. The dragged card and preview follow the pointer at once; an enlarged card flies.
    pub fn place_top(
        &mut self,
        minis: &[Mini],
        cards: &[(isize, Rect)],
        dragged: Option<isize>,
        now: u32,
    ) -> bool {
        let wanted = (minis.to_vec(), cards.to_vec(), dragged);
        if wanted == self.top && !self.restack {
            return false;
        }
        let minis = minis.iter().filter_map(|m| {
            let source = self.source_of(m)?;
            Some((Part::Mini(m.space, m.of), source, Some(m.from), m.at, true))
        });
        let cards = cards.iter().map(|&(window, at)| {
            let snap = dragged == Some(window);
            (Part::Card(window), window, None, at, snap)
        });
        let layers: Vec<(Part, isize, Option<Rect>, Rect, bool)> = minis.chain(cards).collect();
        let same = !self.restack
            && layers.len() == self.top_thumbs.len()
            && (layers.iter().zip(&self.top_thumbs)).all(|(l, t)| l.0 == t.part && l.1 == t.source);
        if same {
            for (&(_, _, from, _, _), thumb) in layers.iter().zip(&mut self.top_thumbs) {
                if thumb.from != from {
                    thumb.from = from;
                    thumb.drawn = None;
                }
            }
        } else {
            self.top_thumbs.clear();
            for &(part, source, from, _, _) in &layers {
                let thumb = Thumb::new(self.cards, part, source, from, "lifted");
                self.top_thumbs.push(thumb);
            }
        }
        let mut moves = false;
        for (part, _, _, at, snap) in layers {
            if snap {
                self.motion.snap(part, at, now);
            } else {
                moves |= self.motion.aim(part, at, at, now);
            }
        }
        self.top = wanted;
        self.restack = false;
        moves
    }

    /// The chrome shows `scene` from the next [`ScreenWindows::apply`] on.
    pub fn draw(&mut self, scene: &Scene) {
        if self.scene.as_ref() != Some(scene) {
            self.scene = Some(scene.clone());
            self.framed = None;
        }
    }

    /// The chrome's scene, if it is not drawn already: without the ring and title, or the border, while what they frame is on its way.
    fn frame(&mut self, now: u32) {
        let card = |p| matches!(p, Part::Card(_));
        let mini = |p| matches!(p, Part::Mini(..));
        let framed = (
            !self.motion.any_moving(now, card),
            !self.motion.any_moving(now, mini),
        );
        let (Some(chrome), Some(scene)) = (&mut self.chrome, &self.scene) else {
            return;
        };
        if self.framed == Some(framed) {
            return;
        }
        self.framed = Some(framed);
        let (ring, border) = framed;
        chrome.draw(&Scene {
            ring: scene.ring.filter(|_| ring),
            title: scene.title.clone().filter(|_| ring),
            border: scene.border.filter(|_| border),
            ..scene.clone()
        });
    }

    /// Every thumbnail and the chrome where the motion has them at `now`; `record`: the cards' rects join the trail. True while some part is still on its way.
    pub fn apply(&mut self, now: u32, record: bool) -> bool {
        self.slide(now);
        self.frame(now);
        let rest = self.motion.at(Part::Rest, now);
        let rest = rest.map_or(0, |r| r.left.clamp(0, 255) as u8);
        let dy = self.motion.at(Part::Bar, now).map_or(0, |r| r.top);
        let (motion, work, hidden) = (&self.motion, self.work, &self.placed.1);
        let place = |part: Part| {
            let at = motion.at(part, now)?;
            // The bar's previews go with it as it drops in or rises.
            let at = match part {
                Part::Mini(..) => Rect {
                    top: at.top + dy,
                    bottom: at.bottom + dy,
                    ..at
                },
                _ => at,
            };
            Some(at.relative_to(work))
        };
        for thumb in &mut self.rest {
            if let Some(at) = place(thumb.part) {
                thumb.draw(at, rest);
            }
        }
        for thumb in &mut self.thumbs {
            let opacity = match thumb.source {
                w if hidden.contains(&w) => 0,
                w if self.here.contains(&w) => 255,
                _ => 255 - rest,
            };
            if let Some(at) = place(thumb.part) {
                thumb.draw(at, opacity);
            }
        }
        for thumb in self.mini_thumbs.iter_mut().chain(&mut self.top_thumbs) {
            if let Some(at) = place(thumb.part) {
                thumb.draw(at, 255);
            }
        }
        if record {
            self.record(now);
        }
        self.motion.moving(now)
    }

    /// The chrome where the motion has the bar at `now`.
    fn slide(&mut self, now: u32) {
        let dy = self.motion.at(Part::Bar, now).map_or(0, |r| r.top);
        if let Some(chrome) = &mut self.chrome {
            chrome.slide(dy);
        }
    }

    /// Each card shown here, where the motion has it at `now`, relative to what they cover.
    fn record(&mut self, now: u32) {
        let shown = self.shown_cards();
        for &(window, _) in &self.placed.0 {
            if !shown.contains(&window) {
                continue;
            }
            let Some(at) = self.motion.at(Part::Card(window), now) else {
                continue;
            };
            let at = at.relative_to(self.work);
            match self.trail.iter_mut().find(|t| t.0 == window) {
                Some((_, rects)) if rects.len() < TRAIL_MAX => rects.push(at),
                Some(_) => {}
                None => self.trail.push((window, vec![at])),
            }
        }
    }

    /// The first card's window, in layout order, that has a trail, and its rects.
    pub fn trail(&self) -> Option<(isize, &[Rect])> {
        self.placed.0.iter().find_map(|&(window, _)| {
            let (_, rects) = self.trail.iter().find(|t| t.0 == window)?;
            (!rects.is_empty()).then_some((window, rects.as_slice()))
        })
    }

    /// A new animation begins: no trail yet.
    pub fn clear_trail(&mut self) {
        self.trail.clear();
    }
}

impl Drop for ScreenWindows {
    fn drop(&mut self) {
        self.cover(false);
        self.top_thumbs.clear();
        self.mini_thumbs.clear();
        self.thumbs.clear();
        self.rest.clear();
        // Before its owner, the cards window.
        self.chrome = None;
        // SAFETY: a thumbnail and windows of this thread, each let go of once.
        unsafe {
            if let Some(thumb) = self.wallpaper.take() {
                let _ = DwmUnregisterThumbnail(thumb);
            }
            if !self.cards.is_invalid() {
                let _ = DestroyWindow(self.cards);
            }
            let _ = DestroyWindow(self.backdrop);
        }
    }
}

/// Overview windows of this thread that `owned` does not hold are destroyed; their classes, for the log.
pub fn sweep(owned: &[isize]) -> Vec<String> {
    let mut found: Vec<(isize, String)> = Vec::new();
    // SAFETY: `found` outlives the call, which runs `collect_overview` on this thread only.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(collect_overview),
            LPARAM(&raw mut found as isize),
        );
    }
    let handles: Vec<isize> = found.iter().map(|f| f.0).collect();
    let left = leftovers(&handles, owned);
    for &hwnd in &left {
        // SAFETY: a window of this thread that no overview owns any longer.
        let _ = unsafe { DestroyWindow(HWND(hwnd as *mut _)) };
    }
    let class = |h: isize| found.iter().find(|f| f.0 == h).map(|f| f.1.clone());
    left.into_iter().filter_map(class).collect()
}

/// Collects this thread's windows of the overview's classes, with their class names.
unsafe extern "system" fn collect_overview(hwnd: HWND, found: LPARAM) -> BOOL {
    let mut name = [0u16; 64];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { GetClassNameW(hwnd, &mut name) };
    let name = String::from_utf16_lossy(&name[..usize::try_from(len).unwrap_or(0)]);
    let ours = [CARDS_CLASS, BACKDROP_CLASS, CHROME_CLASS]
        // SAFETY: static class names.
        .map(|c| unsafe { c.to_string() }.unwrap_or_default());
    if ours.contains(&name) {
        // SAFETY: `found` is the Vec `sweep` passed, alive for the whole enumeration.
        let found = unsafe { &mut *(found.0 as *mut Vec<(isize, String)>) };
        found.push((hwnd.0 as isize, name));
    }
    true.into()
}

/// A layered popup over `at`, hidden; it shows nothing until it has its attributes.
fn create(class: PCWSTR, style: WINDOW_EX_STYLE, at: Rect) -> Result<HWND, String> {
    // SAFETY: a registered class and a static title.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let window = CreateWindowExW(
            style,
            class,
            w!("wingspan overview"),
            WS_POPUP,
            at.left,
            at.top,
            at.right - at.left,
            at.bottom - at.top,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create: {e}"))?;
        if let Err(e) = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA) {
            let _ = DestroyWindow(window);
            return Err(format!("attributes: {e}"));
        }
        Ok(window)
    }
}

/// A live thumbnail on `on`: the part `from` (virtual-screen pixels) of `source`, or all of it, drawn at `at` (`on`'s client pixels).
fn thumbnail(on: HWND, source: HWND, from: Option<Rect>, at: Rect) -> Result<isize, String> {
    // SAFETY: plain call; the source may be gone, then DWM refuses.
    let thumb = unsafe { DwmRegisterThumbnail(on, source) }.map_err(|e| e.to_string())?;
    if let Err(e) = show(thumb, source, from, at, 255) {
        // SAFETY: the thumbnail just registered, unregistered once.
        let _ = unsafe { DwmUnregisterThumbnail(thumb) };
        return Err(e);
    }
    Ok(thumb)
}

/// Places a thumbnail of `source`: its part `from` (virtual-screen pixels), or all of it, at `at` (client pixels) with `opacity`.
fn show(
    thumb: isize,
    source: HWND,
    from: Option<Rect>,
    at: Rect,
    opacity: u8,
) -> Result<(), String> {
    let mut props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION
            | DWM_TNP_VISIBLE
            | DWM_TNP_OPACITY
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: to_rect(at),
        opacity,
        fVisible: (opacity > 0).into(),
        fSourceClientAreaOnly: false.into(),
        ..Default::default()
    };
    if let Some(from) = from {
        let mut origin = RECT::default();
        // SAFETY: plain query into a RECT that outlives it.
        unsafe { GetWindowRect(source, &mut origin) }.map_err(|e| format!("its rect: {e}"))?;
        let origin = Rect {
            left: origin.left,
            top: origin.top,
            right: origin.right,
            bottom: origin.bottom,
        };
        props.dwFlags |= DWM_TNP_RECTSOURCE;
        props.rcSource = to_rect(from.relative_to(origin));
    }
    // SAFETY: a thumbnail of ours; `props` outlives the call.
    unsafe { DwmUpdateThumbnailProperties(thumb, &props) }.map_err(|e| e.to_string())
}

fn to_rect(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// The pointer in virtual-screen pixels, from a mouse message's client coordinates.
fn pointer(hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
    let mut point = POINT {
        x: i32::from(lparam.0 as u16 as i16),
        y: i32::from((lparam.0 >> 16) as u16 as i16),
    };
    // SAFETY: plain call on a window of this thread; `point` outlives it.
    let _ = unsafe { ClientToScreen(hwnd, &mut point) };
    LAST.set((point.x, point.y));
    (point.x, point.y)
}

/// Takes the mouse and keys; every press gets its release, even when the capture is lost.
extern "system" fn cards_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let (x, y) = pointer(hwnd, lparam);
            push(Event::Input(Input::Move(x, y)));
        }
        WM_LBUTTONDOWN => {
            let (x, y) = pointer(hwnd, lparam);
            PRESSED.set(true);
            // SAFETY: a window of this thread.
            unsafe { SetCapture(hwnd) };
            push(Event::Input(Input::Press(x, y)));
        }
        WM_LBUTTONUP => {
            let (x, y) = pointer(hwnd, lparam);
            if PRESSED.replace(false) {
                push(Event::Input(Input::Release(x, y)));
            }
            // SAFETY: plain call; its WM_CAPTURECHANGED finds nothing pressed.
            let _ = unsafe { ReleaseCapture() };
        }
        WM_CAPTURECHANGED => {
            if PRESSED.replace(false) {
                let (x, y) = LAST.get();
                push(Event::Input(Input::Release(x, y)));
            }
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
            let repeat = lparam.0 & (1 << 30) != 0;
            // SAFETY: plain query of this thread's keyboard state.
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            if let Some(k) = key_of(wparam.0 as u16, up, repeat, shift) {
                push(Event::Input(Input::Key(k)));
            }
        }
        WM_ACTIVATEAPP => push(Event::Active(wparam.0 != 0)),
        // A double-click's second click must not take the foreground back from the window just activated.
        WM_MOUSEACTIVATE if CLOSING.get() => return LRESULT(MA_NOACTIVATEANDEAT as isize),
        WM_MOUSEACTIVATE => {
            // SAFETY: plain query of this thread's own window.
            let routed = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_NOACTIVATE.0;
            let answer = if routed != 0 {
                MA_NOACTIVATE
            } else {
                MA_ACTIVATE
            };
            return LRESULT(answer as isize);
        }
        WM_GETDPISCALEDSIZE => return LRESULT(1),
        // Alt+F4 and Alt's menu do nothing: the overview closes its own ways.
        WM_CLOSE | WM_ERASEBKGND => return LRESULT(1),
        WM_DPICHANGED => {}
        WM_SYSCOMMAND if wparam.0 & 0xFFF0 == SC_KEYMENU as usize => return LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// Painted in the wallpaper's colour; the shell's thumbnail, if any, lies over it.
extern "system" fn backdrop_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: paints this thread's own window between BeginPaint and EndPaint.
            unsafe {
                let dc = BeginPaint(hwnd, &mut paint);
                let brush = CreateSolidBrush(COLORREF(COLOUR.get()));
                FillRect(dc, &paint.rcPaint, brush);
                let _ = DeleteObject(brush);
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND | WM_GETDPISCALEDSIZE | WM_CLOSE => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
