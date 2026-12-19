//! One screen's overview windows: a backdrop with the wallpaper, and a cards window of live thumbnails taking the input.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use windows::Win32::Foundation::{
    COLORREF, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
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
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN,
    VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, HTTRANSPARENT, HWND_TOPMOST,
    IDC_ARROW, LWA_ALPHA, LoadCursorW, RegisterClassW, SC_KEYMENU, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    WM_ACTIVATEAPP, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND, WM_GETDPISCALEDSIZE,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT,
    WM_SYSCOMMAND, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::chrome::{Chrome, Scene};
use crate::expose::{Input, Key, Mini, Source};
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

/// One screen's windows; dropping it unregisters every thumbnail and destroys them all.
pub struct ScreenWindows {
    work: Rect,
    backdrop: HWND,
    cards: HWND,
    /// The shell's desktop window, which the wallpaper and the bar's previews show.
    shell: Option<HWND>,
    wallpaper: Option<isize>,
    /// `(window, thumbnail)` per card shown.
    thumbs: Vec<(isize, isize)>,
    /// The cards and the windows whose card hides, as last placed.
    placed: (Vec<(isize, Rect)>, Vec<isize>),
    /// The bar previews' thumbnails as last placed, and theirs.
    minis: Vec<Mini>,
    mini_thumbs: Vec<isize>,
    /// What draws above the rest as last placed, and theirs (none where DWM refused).
    top: Vec<Layer>,
    top_thumbs: Vec<Option<isize>>,
    /// A thumbnail was registered after the top ones, which must be registered again to stay above.
    restack: bool,
    /// Labels and buttons over the cards; none if it could not be made.
    chrome: Option<Chrome>,
    /// What the chrome last drew.
    scene: Option<Scene>,
}

impl ScreenWindows {
    /// Hidden until [`ScreenWindows::show`]; `scale` is DPI / 96, `colour` a `COLORREF`, `shell` the wallpaper's window.
    pub fn create(
        work: Rect,
        scale: f32,
        colour: u32,
        shell: Option<HWND>,
    ) -> Result<ScreenWindows, String> {
        COLOUR.set(colour);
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
            placed: (Vec::new(), Vec::new()),
            minis: Vec::new(),
            mini_thumbs: Vec::new(),
            top: Vec::new(),
            top_thumbs: Vec::new(),
            restack: false,
            chrome: None,
            scene: None,
        };
        made.cards = create(
            CARDS_CLASS,
            WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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

    pub fn owns(&self, hwnd: HWND) -> bool {
        let chrome = self.chrome.as_ref().map(Chrome::window);
        hwnd == self.cards || hwnd == self.backdrop || chrome == Some(hwnd)
    }

    /// The bar previews' thumbnails, registered back to front when they change; none while it is collapsed.
    pub fn place_minis(&mut self, minis: &[Mini]) {
        if minis == self.minis {
            return;
        }
        self.unregister_minis();
        let layers: Vec<Layer> = minis.iter().filter_map(|m| self.layer(m)).collect();
        for layer in layers {
            let source = HWND(layer.source as *mut _);
            match thumbnail(self.cards, source, layer.from, layer.at) {
                Ok(thumb) => self.mini_thumbs.push(thumb),
                Err(e) => log!("overview: no preview thumbnail of {:#x}: {e}", layer.source),
            }
        }
        self.minis = minis.to_vec();
        self.restack = true;
    }

    /// A mini as a layer on this window; none for the desktop if the shell's window is unknown.
    fn layer(&self, mini: &Mini) -> Option<Layer> {
        let source = match mini.of {
            Source::Desktop => self.shell?.0 as isize,
            Source::Window(hwnd) => hwnd,
        };
        Some(Layer {
            source,
            from: Some(mini.from),
            at: mini.at.relative_to(self.work),
        })
    }

    /// Above everything, in order: a dragged preview's thumbnails, then lifted cards; registered last, and moved in place while their sources stay the same.
    pub fn place_top(&mut self, minis: &[Mini], cards: &[(isize, Rect)]) {
        let minis = minis.iter().filter_map(|m| self.layer(m));
        let cards = cards.iter().map(|&(source, at)| Layer {
            source,
            from: None,
            at: at.relative_to(self.work),
        });
        let layers: Vec<Layer> = minis.chain(cards).collect();
        if layers == self.top && !self.restack {
            return;
        }
        let sources = |list: &[Layer]| list.iter().map(|l| l.source).collect::<Vec<_>>();
        if self.restack || sources(&layers) != sources(&self.top) {
            self.unregister_top();
            for layer in &layers {
                let source = HWND(layer.source as *mut _);
                let made = thumbnail(self.cards, source, layer.from, layer.at);
                let made = made.inspect_err(|e| {
                    log!("overview: no lifted thumbnail of {:#x}: {e}", layer.source);
                });
                self.top_thumbs.push(made.ok());
            }
        } else {
            for (layer, thumb) in layers.iter().zip(&self.top_thumbs) {
                let Some(thumb) = *thumb else {
                    continue;
                };
                let source = HWND(layer.source as *mut _);
                if let Err(e) = show(thumb, source, layer.from, layer.at, true) {
                    log!(
                        "overview: lifted thumbnail of {:#x} not placed: {e}",
                        layer.source
                    );
                }
            }
        }
        self.top = layers;
        self.restack = false;
    }

    fn unregister_top(&mut self) {
        for thumb in self.top_thumbs.drain(..).flatten() {
            // SAFETY: a thumbnail of ours, unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(thumb) };
        }
    }

    fn unregister_minis(&mut self) {
        for thumb in self.mini_thumbs.drain(..) {
            // SAFETY: a thumbnail of ours, unregistered once.
            let _ = unsafe { DwmUnregisterThumbnail(thumb) };
        }
    }

    /// The chrome draws `scene` if it differs from what it last drew.
    pub fn draw(&mut self, scene: &Scene) {
        if self.scene.as_ref() == Some(scene) {
            return;
        }
        if let Some(chrome) = &mut self.chrome {
            chrome.draw(scene);
        }
        self.scene = Some(scene.clone());
    }

    /// One live thumbnail per card, at the card's rect, hidden for the windows in `hidden`; a window DWM refuses gets none.
    pub fn place(&mut self, cards: &[(isize, Rect)], hidden: &[isize]) {
        if self.placed.0 == cards && self.placed.1 == hidden {
            return;
        }
        self.thumbs.retain(|&(window, thumb)| {
            let keep = cards.iter().any(|c| c.0 == window);
            if !keep {
                // SAFETY: a thumbnail of ours, unregistered once.
                let _ = unsafe { DwmUnregisterThumbnail(thumb) };
            }
            keep
        });
        for &(window, at) in cards {
            let thumb = match self.thumbs.iter().find(|t| t.0 == window) {
                Some(&(_, thumb)) => thumb,
                // SAFETY: plain call; the source may be gone, then DWM refuses.
                None => match unsafe { DwmRegisterThumbnail(self.cards, HWND(window as *mut _)) } {
                    Ok(thumb) => {
                        self.thumbs.push((window, thumb));
                        self.restack = true;
                        thumb
                    }
                    Err(e) => {
                        log!("overview: no thumbnail hwnd={window:#x}: {e}");
                        continue;
                    }
                },
            };
            let source = HWND(window as *mut _);
            let at = at.relative_to(self.work);
            if let Err(e) = show(thumb, source, None, at, !hidden.contains(&window)) {
                log!("overview: thumbnail hwnd={window:#x} not placed: {e}");
            }
        }
        self.placed = (cards.to_vec(), hidden.to_vec());
    }
}

/// A thumbnail above the rest on a cards window: the part `from` (virtual-screen pixels) of `source`, or all of it, drawn at `at` (client pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layer {
    source: isize,
    from: Option<Rect>,
    at: Rect,
}

impl Drop for ScreenWindows {
    fn drop(&mut self) {
        self.unregister_top();
        self.unregister_minis();
        // Before its owner, the cards window.
        self.chrome = None;
        // SAFETY: thumbnails and windows of this thread, each let go of once.
        unsafe {
            for (_, thumb) in self.thumbs.drain(..) {
                let _ = DwmUnregisterThumbnail(thumb);
            }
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

/// A layered popup over `at`, hidden; it shows nothing until it has its attributes.
fn create(
    class: PCWSTR,
    style: windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE,
    at: Rect,
) -> Result<HWND, String> {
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
    if let Err(e) = show(thumb, source, from, at, true) {
        // SAFETY: the thumbnail just registered, unregistered once.
        let _ = unsafe { DwmUnregisterThumbnail(thumb) };
        return Err(e);
    }
    Ok(thumb)
}

/// Places a thumbnail of `source`: its part `from` (virtual-screen pixels), or all of it, at `at` (client pixels).
fn show(
    thumb: isize,
    source: HWND,
    from: Option<Rect>,
    at: Rect,
    visible: bool,
) -> Result<(), String> {
    let mut props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION
            | DWM_TNP_VISIBLE
            | DWM_TNP_OPACITY
            | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: to_rect(at),
        opacity: 255,
        fVisible: visible.into(),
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

/// The keys the overview reads; an auto-repeat of `Esc`, `Space` or `Return` is dropped.
fn key(vk: u16, repeat: bool) -> Option<Key> {
    let once = |k| (!repeat).then_some(k);
    match vk {
        v if v == VK_ESCAPE.0 => once(Key::Esc),
        v if v == VK_SPACE.0 => once(Key::Space),
        v if v == VK_RETURN.0 => once(Key::Return),
        v if v == VK_LEFT.0 => Some(Key::Left),
        v if v == VK_RIGHT.0 => Some(Key::Right),
        v if v == VK_UP.0 => Some(Key::Up),
        v if v == VK_DOWN.0 => Some(Key::Down),
        v if v == VK_TAB.0 => {
            // SAFETY: plain query of this thread's keyboard state.
            let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
            Some(if shift { Key::BackTab } else { Key::Tab })
        }
        v if v == VK_MENU.0 => once(Key::Alt(true)),
        _ => None,
    }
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
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let repeat = lparam.0 & (1 << 30) != 0;
            if let Some(k) = key(wparam.0 as u16, repeat) {
                push(Event::Input(Input::Key(k)));
            }
        }
        WM_KEYUP | WM_SYSKEYUP if wparam.0 == usize::from(VK_MENU.0) => {
            push(Event::Input(Input::Key(Key::Alt(false))));
        }
        WM_ACTIVATEAPP => push(Event::Active(wparam.0 != 0)),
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
