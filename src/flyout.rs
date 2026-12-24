//! The settings flyout a left click on the icon opens: a popup drawn with Direct2D, acting through `tray::run`.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOL, COLORREF, D2DERR_RECREATE_TARGET, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_UNKNOWN, D2D1_COLOR_F,
    D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_EXTEND_MODE_CLAMP, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_GAMMA_2_2, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Factory,
    ID2D1HwndRenderTarget, ID2D1LinearGradientBrush, ID2D1RenderTarget, ID2D1SolidColorBrush,
    ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING,
    DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory,
    IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CLOAK, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, MonitorFromRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetForegroundWindow, GetWindowRect, IDC_ARROW, KillTimer, LoadCursorW, RegisterClassW,
    SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowPos,
    ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, w};

use crate::look::{self, Action, Area, Key, Login, Palette, Panel, Spot, Step, Target};
use crate::settings::{self, Animation};
use crate::tray;
use crate::{autostart, log, update};

/// Its window class; the driver finds the flyout by it.
pub const CLASS: &str = "wingspan flyout";

/// A click this soon after it opened, or after a click closed it, is the same double click.
const GRACE: Duration = Duration::from_millis(300);

/// While open it looks again at what it shows: hand edits, start at login, updates, the theme.
const REBUILD_EVERY_MS: u32 = 250;
const REBUILD_TIMER: usize = 1;
/// When the grace after opening ends: closes it if it lost the foreground meanwhile and did not get it back.
const SETTLE_TIMER: usize = 2;

/// What it opens above, in device-independent pixels of its monitor.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    icon: Option<Area>,
    click: (f32, f32),
    work: Area,
    dpi: u32,
}

struct Flyout {
    window: HWND,
    owner: HWND,
    anchor: Anchor,
    graphics: Graphics,
    /// Made again after the display device was lost.
    target: Option<ID2D1HwndRenderTarget>,
    panel: Panel,
    dark: bool,
    whole: Area,
    spots: Vec<Spot>,
    hover: Option<Target>,
    pressed: Option<Target>,
    focus: Target,
    /// A key was used: the focus ring shows.
    keyboard: bool,
    /// The Excluded apps popup runs: losing activation to it does not close the flyout.
    popup: bool,
    leave_tracked: bool,
}

/// Released with the flyout: kept to the process's end, Windows would release them under its loader lock.
#[derive(Clone)]
struct Graphics {
    d2d: ID2D1Factory,
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    small: IDWriteTextFormat,
}

thread_local! {
    static FLYOUT: RefCell<Option<Flyout>> = const { RefCell::new(None) };
    /// When it last opened, and when a click last closed it (see [`GRACE`]).
    static OPENED: Cell<Option<Instant>> = const { Cell::new(None) };
    static CLOSED: Cell<Option<Instant>> = const { Cell::new(None) };
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
}

/// The open flyout's state; a call re-entered from a Windows call made inside `f` gets `None`.
fn with<R>(f: impl FnOnce(&mut Flyout) -> R) -> Option<R> {
    FLYOUT.with(|cell| cell.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn is_open() -> bool {
    FLYOUT.with(|cell| cell.try_borrow().map_or(true, |f| f.is_some()))
}

/// What is left of the grace after `at`.
fn grace_left(at: Option<Instant>) -> Option<Duration> {
    at.and_then(|at| GRACE.checked_sub(at.elapsed()))
        .filter(|left| !left.is_zero())
}

/// Opens it, or closes it when open; a double click opens it once. On failure logs `tray: no flyout: <why>`.
pub fn toggle(owner: HWND, icon: Option<RECT>, click: POINT) -> Result<(), String> {
    if is_open() {
        if grace_left(OPENED.get()).is_some() {
            again();
        } else {
            close_as(Closing::Clicked);
        }
        return Ok(());
    }
    if grace_left(CLOSED.get()).is_some() {
        return Ok(());
    }
    open(owner, icon, click).inspect_err(|why| log!("tray: no flyout: {why}"))
}

/// A double click's second click, which may have taken the foreground: the flyout takes it back.
pub fn again() {
    if grace_left(OPENED.get()).is_none() {
        return;
    }
    if let Some(window) = with(|f| f.window) {
        // SAFETY: our own window; Explorer gives this process the foreground with each click.
        let _ = unsafe { SetForegroundWindow(window) };
    }
}

pub fn close() {
    close_as(Closing::Asked);
}

enum Closing {
    Asked,
    /// A click on the icon.
    Clicked,
    /// A click elsewhere, which may be the click on the icon that would toggle it.
    Deactivated,
    /// Its window goes already, with its owner.
    Destroyed,
}

fn close_as(how: Closing) {
    let Some(flyout) = store(None) else {
        return;
    };
    if let Closing::Clicked | Closing::Deactivated = how {
        CLOSED.set(Some(Instant::now()));
    }
    // SAFETY: the flyout's own window and timers, on this thread; nothing refers to them any more.
    unsafe {
        let _ = KillTimer(flyout.window, REBUILD_TIMER);
        let _ = KillTimer(flyout.window, SETTLE_TIMER);
        if !matches!(how, Closing::Destroyed) {
            let _ = DestroyWindow(flyout.window);
        }
    }
    log!("tray: flyout closed");
}

/// Puts `flyout` in place of the one there, returned; a re-entered call changes nothing.
fn store(flyout: Option<Flyout>) -> Option<Flyout> {
    FLYOUT.with(|cell| {
        cell.try_borrow_mut()
            .ok()
            .and_then(|mut f| std::mem::replace(&mut *f, flyout))
    })
}

fn open(owner: HWND, icon: Option<RECT>, click: POINT) -> Result<(), String> {
    let graphics = make_graphics()?;
    register()?;
    let panel = panel_now();
    let dark = tray::windows_is_dark();
    let anchor = anchor(icon, click);
    let (whole, spots) = look::layout(&panel);
    let at = placed(&anchor, whole);
    // SAFETY: a registered class, static names; the window belongs to this thread.
    let window = unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            &HSTRING::from(CLASS),
            w!("wingspan"),
            WS_POPUP,
            at.left,
            at.top,
            at.right - at.left,
            at.bottom - at.top,
            owner,
            None,
            instance,
            None,
        )
        .map_err(|e| format!("window: {e}"))?
    };
    let corner = DWMWCP_ROUND;
    // SAFETY: our window; the value outlives the call. Without it the corners stay square.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of_val(&corner) as u32,
        )
    };
    let palette = look::palette(dark);
    border(window, &palette);
    let target = match make_target(&graphics.d2d, window, anchor.dpi) {
        Ok(target) => target,
        Err(e) => {
            // SAFETY: the window just made, shown nowhere.
            let _ = unsafe { DestroyWindow(window) };
            return Err(e);
        }
    };
    let stops = look::stops(&panel);
    let focus = stops.first().copied().unwrap_or(Target::Enabled);
    store(Some(Flyout {
        window,
        owner,
        anchor,
        graphics,
        target: Some(target),
        panel,
        dark,
        whole,
        spots,
        hover: None,
        pressed: None,
        focus,
        keyboard: false,
        popup: false,
        leave_tracked: false,
    }));
    OPENED.set(Some(Instant::now()));
    // Hidden from the screen until its first frame is drawn.
    cloak(window, true);
    // SAFETY: our own window, on its thread.
    unsafe {
        if SetTimer(window, REBUILD_TIMER, REBUILD_EVERY_MS, None) == 0 {
            log!("tray: flyout: no timer; it shows changes made elsewhere only when opened again");
        }
        let _ = ShowWindow(window, SW_SHOWNA);
    }
    if let Err(e) = render() {
        store(None);
        // SAFETY: our own window, on its thread.
        let _ = unsafe { DestroyWindow(window) };
        return Err(format!("draw: {e}"));
    }
    cloak(window, false);
    // SAFETY: our own window; Explorer gave this process the foreground for the click.
    let _ = unsafe { SetForegroundWindow(window) };
    log!("tray: flyout shown");
    Ok(())
}

fn make_graphics() -> Result<Graphics, String> {
    // SAFETY: plain factory calls; the factories are reference counted.
    unsafe {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| format!("Direct2D: {e}"))?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
            .map_err(|e| format!("DirectWrite: {e}"))?;
        let family = family(&dwrite, "Segoe UI Variable Text", "tray: flyout");
        let format = |size, weight| {
            text_format(&dwrite, &family, size, weight).map_err(|e| format!("text format: {e}"))
        };
        Ok(Graphics {
            d2d,
            title: format(14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            body: format(13.5, DWRITE_FONT_WEIGHT_NORMAL)?,
            caption: format(11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            small: format(12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
        })
    }
}

/// `name` if Windows has it, else Segoe UI; `by` names who logs the fallback.
pub(crate) fn family(dwrite: &IDWriteFactory, name: &str, by: &str) -> HSTRING {
    let mut collection: Option<IDWriteFontCollection> = None;
    let (mut index, mut exists) = (0, BOOL(0));
    // SAFETY: out-values that outlive the calls.
    let found = unsafe {
        dwrite
            .GetSystemFontCollection(&mut collection, false)
            .is_ok()
            && collection.is_some_and(|c| {
                c.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists)
                    .is_ok()
                    && exists.as_bool()
            })
    };
    if found {
        HSTRING::from(name)
    } else {
        log!("{by}: no {name} font; using Segoe UI");
        HSTRING::from("Segoe UI")
    }
}

/// One line, centred in its box from top to bottom, cut with an ellipsis.
pub(crate) fn text_format(
    dwrite: &IDWriteFactory,
    family: &HSTRING,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
) -> windows::core::Result<IDWriteTextFormat> {
    // SAFETY: plain calls on objects made here.
    unsafe {
        let format = dwrite.CreateTextFormat(
            family,
            None::<&IDWriteFontCollection>,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        let sign = dwrite.CreateEllipsisTrimmingSign(&format)?;
        let trimming = DWRITE_TRIMMING {
            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
            delimiter: 0,
            delimiterCount: 0,
        };
        format.SetTrimming(&trimming, &sign)?;
        Ok(format)
    }
}

fn register() -> Result<(), String> {
    if REGISTERED.get() {
        return Ok(());
    }
    let class = HSTRING::from(CLASS);
    // SAFETY: `proc` matches WNDPROC; the class name lives in `class` until registered (copied).
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let wc = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return Err(format!(
                "window class: {}",
                windows::core::Error::from_win32()
            ));
        }
    }
    REGISTERED.set(true);
    Ok(())
}

fn version() -> String {
    if update::TEST_BUILD {
        format!("{} (test build)", update::VERSION)
    } else {
        update::VERSION.to_owned()
    }
}

/// From the settings in force, start at login, the updater and the tray's state.
fn panel_now() -> Panel {
    let settings = settings::in_force();
    let login = if autostart::changing() {
        Login::Changing
    } else if autostart::is_enabled() {
        Login::On
    } else {
        Login::Off
    };
    Panel {
        version: version(),
        offer: update::offered().map(|v| (v.to_string(), update::updating())),
        problem: tray::problem(),
        enabled: settings.enabled,
        animation: settings.animation,
        excluded: settings.exclude.len(),
        login,
        check_for_updates: settings.check_for_updates,
    }
}

/// The icon only if the click is on it: in the overflow Explorer may say where it was before.
fn anchor(icon: Option<RECT>, click: POINT) -> Anchor {
    let icon = icon
        .filter(|r| (r.left..r.right).contains(&click.x) && (r.top..r.bottom).contains(&click.y));
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut dpi_y) = (96, 96);
    // SAFETY: plain queries; the out-values outlive them.
    let work = unsafe {
        let monitor = match &icon {
            Some(rect) => MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(click, MONITOR_DEFAULTTONEAREST),
        };
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y).is_err() || dpi == 0 {
            dpi = 96;
        }
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: click.x - 400,
                top: click.y - 800,
                right: click.x + 400,
                bottom: click.y,
            }
        }
    };
    let dips = |px: i32| px as f32 * 96.0 / dpi as f32;
    let dips_of = |r: RECT| {
        area(
            dips(r.left),
            dips(r.top),
            dips(r.right - r.left),
            dips(r.bottom - r.top),
        )
    };
    Anchor {
        icon: icon.map(dips_of),
        click: (dips(click.x), dips(click.y)),
        work: dips_of(work),
        dpi,
    }
}

/// Where the window goes, in physical pixels.
fn placed(anchor: &Anchor, whole: Area) -> RECT {
    let (x, y) = look::place((whole.w, whole.h), anchor.icon, anchor.click, anchor.work);
    let px = |dips: f32| dips * anchor.dpi as f32 / 96.0;
    let (left, top) = (px(x).round() as i32, px(y).round() as i32);
    RECT {
        left,
        top,
        right: left + px(whole.w).ceil() as i32,
        bottom: top + px(whole.h).ceil() as i32,
    }
}

fn cloak(window: HWND, on: bool) {
    let value = BOOL::from(on);
    // SAFETY: our window; the value outlives the call. Without it the first frame may show blank.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_CLOAK,
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    };
}

/// DWM's border, drawn where Windows rounds the corners, in the panel border's colour.
fn border(window: HWND, palette: &Palette) {
    let rgb = palette.border;
    let colour = COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF));
    // SAFETY: our window; the value outlives the call. Without it Windows picks the colour.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            DWMWA_BORDER_COLOR,
            (&raw const colour).cast(),
            size_of_val(&colour) as u32,
        )
    };
}

fn make_target(
    d2d: &ID2D1Factory,
    window: HWND,
    dpi: u32,
) -> Result<ID2D1HwndRenderTarget, String> {
    let mut client = RECT::default();
    // SAFETY: our window; `client` outlives the call.
    unsafe { GetClientRect(window, &mut client) }.map_err(|e| format!("client size: {e}"))?;
    let properties = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_UNKNOWN,
            alphaMode: D2D1_ALPHA_MODE_UNKNOWN,
        },
        // Drawing in device-independent pixels; Direct2D scales to the monitor's.
        dpiX: dpi as f32,
        dpiY: dpi as f32,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let hwnd = D2D1_HWND_RENDER_TARGET_PROPERTIES {
        hwnd: window,
        pixelSize: D2D_SIZE_U {
            width: (client.right - client.left).max(1) as u32,
            height: (client.bottom - client.top).max(1) as u32,
        },
        presentOptions: D2D1_PRESENT_OPTIONS_NONE,
    };
    // SAFETY: both property blocks outlive the call.
    unsafe { d2d.CreateHwndRenderTarget(&properties, &hwnd) }
        .map_err(|e| format!("render target: {e}"))
}

/// Everything a frame needs, copied out so no state is held while drawing.
struct Scene {
    graphics: Graphics,
    target: ID2D1HwndRenderTarget,
    panel: Panel,
    whole: Area,
    spots: Vec<Spot>,
    palette: Palette,
    hover: Option<Target>,
    ring: Option<Target>,
    dpi: u32,
}

/// Draws a frame; a lost display device gets a new render target and one more try.
fn render() -> Result<(), String> {
    for _ in 0..2 {
        let scene = with(|f| {
            if f.target.is_none() {
                f.target = make_target(&f.graphics.d2d, f.window, f.anchor.dpi).ok();
            }
            Some(Scene {
                graphics: f.graphics.clone(),
                target: f.target.clone()?,
                panel: f.panel.clone(),
                whole: f.whole,
                spots: f.spots.clone(),
                palette: look::palette(f.dark),
                hover: f.hover,
                ring: f.keyboard.then_some(f.focus),
                dpi: f.anchor.dpi,
            })
        });
        let Some(scene) = scene.flatten() else {
            return Err("no render target".to_owned());
        };
        match draw(&scene) {
            Err(e) if e.code() == D2DERR_RECREATE_TARGET => {
                with(|f| f.target = None);
            }
            done => return done.map_err(|e| e.to_string()),
        }
    }
    Err("the display device keeps going away".to_owned())
}

fn colour(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    let channel = |shift: u32| ((rgb >> shift) & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: alpha,
    }
}

fn rect(a: Area) -> D2D_RECT_F {
    D2D_RECT_F {
        left: a.x,
        top: a.y,
        right: a.x + a.w,
        bottom: a.y + a.h,
    }
}

fn rounded(a: Area, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: rect(a),
        radiusX: radius,
        radiusY: radius,
    }
}

fn inset(a: Area, by: f32) -> Area {
    area(a.x + by, a.y + by, a.w - 2.0 * by, a.h - 2.0 * by)
}

fn area(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area { x, y, w, h }
}

fn point(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

/// Paints with one brush, its colour set per call.
struct Pen<'a> {
    rt: &'a ID2D1RenderTarget,
    brush: &'a ID2D1SolidColorBrush,
    /// A crisp line: whole physical pixels, in device-independent ones.
    line: f32,
}

impl Pen<'_> {
    fn ink(&self, rgb: u32, alpha: f32) -> &ID2D1SolidColorBrush {
        // SAFETY: a plain call on our brush.
        unsafe { self.brush.SetColor(&colour(rgb, alpha)) };
        self.brush
    }

    fn fill(&self, a: Area, radius: f32, rgb: u32, alpha: f32) {
        let brush = self.ink(rgb, alpha);
        // SAFETY: drawing calls between BeginDraw and EndDraw (as all below).
        unsafe { self.rt.FillRoundedRectangle(&rounded(a, radius), brush) };
    }

    /// A line just inside `a`'s edge.
    fn outline(&self, a: Area, radius: f32, rgb: u32, alpha: f32, width: f32) {
        let brush = self.ink(rgb, alpha);
        let edge = rounded(inset(a, width / 2.0), radius);
        // SAFETY: as above.
        unsafe {
            self.rt
                .DrawRoundedRectangle(&edge, brush, width, None::<&ID2D1StrokeStyle>)
        };
    }

    fn dot(&self, x: f32, y: f32, radius: f32, rgb: u32, alpha: f32) {
        let brush = self.ink(rgb, alpha);
        let dot = D2D1_ELLIPSE {
            point: point(x, y),
            radiusX: radius,
            radiusY: radius,
        };
        // SAFETY: as above.
        unsafe { self.rt.FillEllipse(&dot, brush) };
    }

    fn stroke(&self, from: D2D_POINT_2F, to: D2D_POINT_2F, rgb: u32, width: f32) {
        let brush = self.ink(rgb, 1.0);
        // SAFETY: as above.
        unsafe {
            self.rt
                .DrawLine(from, to, brush, width, None::<&ID2D1StrokeStyle>)
        };
    }

    fn left(&self, format: &IDWriteTextFormat, text: &str, a: Area, rgb: u32) {
        self.write(format, text, a, DWRITE_TEXT_ALIGNMENT_LEADING, rgb, 1.0);
    }

    fn centred(&self, format: &IDWriteTextFormat, text: &str, a: Area, rgb: u32, alpha: f32) {
        self.write(format, text, a, DWRITE_TEXT_ALIGNMENT_CENTER, rgb, alpha);
    }

    fn write(
        &self,
        format: &IDWriteTextFormat,
        text: &str,
        a: Area,
        align: DWRITE_TEXT_ALIGNMENT,
        rgb: u32,
        alpha: f32,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let brush = self.ink(rgb, alpha);
        let (clip, natural) = (D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        // SAFETY: as above; the text outlives the call.
        unsafe {
            let _ = format.SetTextAlignment(align);
            self.rt
                .DrawText(&wide, format, &rect(a), brush, clip, natural);
        }
    }

    /// Fills `a` with `radius`, clipped to `clip`: one end of a segmented control.
    fn fill_clipped(&self, a: Area, radius: f32, clip: Area, rgb: u32, alpha: f32) {
        // SAFETY: as above; the clip is popped before returning.
        unsafe {
            let edges = D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;
            self.rt.PushAxisAlignedClip(&rect(clip), edges);
            self.fill(a, radius, rgb, alpha);
            self.rt.PopAxisAlignedClip();
        }
    }
}

/// Hover tint over a row or button, in the text colour.
const TINT: f32 = 0.06;
const SWITCH_W: f32 = 40.0;
const SWITCH_H: f32 = 20.0;

fn draw(s: &Scene) -> windows::core::Result<()> {
    let (p, g) = (&s.palette, &s.graphics);
    let rt: &ID2D1RenderTarget = &s.target;
    // SAFETY: drawing calls on our render target, between BeginDraw and EndDraw.
    unsafe {
        let brush = rt.CreateSolidColorBrush(&colour(p.text, 1.0), None)?;
        let front = logo_gradient(rt)?;
        let line = (s.dpi as f32 / 96.0).round().max(1.0) * 96.0 / s.dpi as f32;
        let pen = Pen {
            rt,
            brush: &brush,
            line,
        };
        rt.BeginDraw();
        rt.Clear(Some(&colour(p.panel, 1.0)));
        pen.outline(s.whole, 0.0, p.border, 1.0, line);
        header(&pen, g, s, &front);
        if let Some(problem) = look::problem_line(&s.panel) {
            pen.fill(problem, 6.0, p.problem_fill, 1.0);
            let words = area(problem.x + 12.0, problem.y, problem.w - 24.0, problem.h);
            let warning = "Virtual desktops unavailable. See the log.";
            pen.left(&g.small, warning, words, p.problem_text);
        }
        rows(&pen, g, s);
        picker(&pen, g, s);
        footer(&pen, g, s);
        if let Some(focus) = s.ring
            && let Some((area, radius)) = ring_of(s, focus)
        {
            pen.outline(inset(area, -3.0), radius + 3.0, p.text, 1.0, 2.0 * line);
        }
        rt.EndDraw(None, None)
    }
}

/// The logo's three layers on a 16-unit grid at `at`; the gaps between them are painted in the panel's colour.
fn logo(pen: &Pen, at: Area, panel: u32, front: &ID2D1LinearGradientBrush) {
    let k = at.w / 16.0;
    let part = |x: f32, y: f32, w: f32, h: f32| area(at.x + x * k, at.y + y * k, w * k, h * k);
    pen.fill(part(1.0, 7.0, 8.0, 7.5), 1.6 * k, 0xA9CCEE, 1.0);
    pen.fill(part(3.0, 3.5, 10.5, 9.5), 2.5 * k, panel, 1.0);
    pen.fill(part(4.0, 4.5, 8.5, 7.5), 1.6 * k, 0x5C9BD8, 1.0);
    pen.fill(part(5.5, 1.0, 10.5, 9.5), 2.5 * k, panel, 1.0);
    let face = part(6.5, 2.0, 8.5, 7.5);
    // SAFETY: drawing calls between BeginDraw and EndDraw; the gradient spans `face`.
    unsafe {
        front.SetStartPoint(point(face.x, face.y));
        front.SetEndPoint(point(face.x + face.w, face.y + face.h));
        pen.rt.FillRoundedRectangle(&rounded(face, 1.6 * k), front);
    }
}

/// The front layer's top-left `#4CA2F0` to bottom-right `#0A4A85`.
fn logo_gradient(rt: &ID2D1RenderTarget) -> windows::core::Result<ID2D1LinearGradientBrush> {
    let stops = [(0.0, 0x4CA2F0), (1.0, 0x0A4A85)].map(|(position, rgb)| D2D1_GRADIENT_STOP {
        position,
        color: colour(rgb, 1.0),
    });
    let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
        startPoint: point(0.0, 0.0),
        endPoint: point(1.0, 1.0),
    };
    // SAFETY: plain calls on our render target; the stops are copied.
    unsafe {
        let collection =
            rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
        rt.CreateLinearGradientBrush(&line, None, &collection)
    }
}

fn header(pen: &Pen, g: &Graphics, s: &Scene, front: &ID2D1LinearGradientBrush) {
    let p = &s.palette;
    let h = look::header(&s.panel);
    logo(pen, h.logo, p.panel, front);
    pen.left(&g.title, "wingspan", h.name, p.text);
    pen.left(&g.caption, &s.panel.version, h.version, p.secondary);
    let (Some((offered, updating)), Some(button)) = (&s.panel.offer, spot(s, Target::Update))
    else {
        return;
    };
    let alpha = if *updating { 0.45 } else { 1.0 };
    pen.fill(button, 4.0, p.accent, alpha);
    if s.hover == Some(Target::Update) && !updating {
        pen.fill(button, 4.0, p.on_accent, 0.12);
    }
    let label = look::update_label(offered);
    pen.centred(&g.caption, &label, inset(button, 2.0), p.on_accent, alpha);
}

fn spot(s: &Scene, target: Target) -> Option<Area> {
    s.spots.iter().find(|x| x.target == target).map(|x| x.area)
}

/// A card: fill, hover tint, border.
fn card(pen: &Pen, s: &Scene, at: Area, hovered: bool) {
    let p = &s.palette;
    pen.fill(at, 6.0, p.row, 1.0);
    if hovered {
        pen.fill(at, 6.0, p.text, TINT);
    }
    pen.outline(at, 6.0, p.border, 1.0, pen.line);
}

enum End {
    /// On, off, or `None` while start at login changes.
    Switch(Option<bool>),
    Chevron,
}

fn rows(pen: &Pen, g: &Graphics, s: &Scene) {
    let p = &s.palette;
    let excluded = look::apps_caption(s.panel.excluded);
    let login = match s.panel.login {
        Login::On => Some(true),
        Login::Off => Some(false),
        Login::Changing => None,
    };
    for spot in &s.spots {
        let (label, caption, end) = match spot.target {
            Target::Enabled => {
                let caption = "Maximize button: its own space";
                ("On", Some(caption), End::Switch(Some(s.panel.enabled)))
            }
            Target::Excluded => ("Excluded apps", Some(excluded.as_str()), End::Chevron),
            Target::StartAtLogin => ("Start at login", None, End::Switch(login)),
            Target::CheckForUpdates => {
                let on = Some(s.panel.check_for_updates);
                ("Check for updates", None, End::Switch(on))
            }
            _ => continue,
        };
        let row = spot.area;
        card(pen, s, row, s.hover == Some(spot.target));
        let words = Area {
            x: row.x + 12.0,
            w: row.w - 24.0 - SWITCH_W - 4.0,
            ..row
        };
        match caption {
            Some(caption) => {
                pen.left(
                    &g.body,
                    label,
                    Area {
                        y: row.y + 9.0,
                        h: 18.0,
                        ..words
                    },
                    p.text,
                );
                let under = Area {
                    y: row.y + 27.0,
                    h: 15.0,
                    ..words
                };
                pen.left(&g.caption, caption, under, p.secondary);
            }
            None => pen.left(&g.body, label, words, p.text),
        }
        match end {
            End::Switch(on) => switch(pen, p, row, on),
            End::Chevron => {
                let (x, y) = (row.x + row.w - 18.0, row.y + row.h / 2.0);
                pen.stroke(point(x - 2.5, y - 5.0), point(x + 2.5, y), p.text, 1.25);
                pen.stroke(point(x + 2.5, y), point(x - 2.5, y + 5.0), p.text, 1.25);
            }
        }
    }
}

fn switch(pen: &Pen, p: &Palette, row: Area, on: Option<bool>) {
    let x = row.x + row.w - 12.0 - SWITCH_W;
    let track = area(x, row.y + (row.h - SWITCH_H) / 2.0, SWITCH_W, SWITCH_H);
    let (y, radius) = (track.y + SWITCH_H / 2.0, SWITCH_H / 2.0);
    match on {
        Some(true) => {
            pen.fill(track, radius, p.accent, 1.0);
            pen.dot(x + SWITCH_W - radius, y, 6.0, p.on_accent, 1.0);
        }
        Some(false) => {
            pen.outline(track, radius, p.switch_off, 1.0, 1.0);
            pen.dot(x + radius, y, 6.0, p.switch_off, 1.0);
        }
        // Pending: the knob waits in the middle, greyed.
        None => {
            pen.outline(track, radius, p.switch_off, 0.6, 1.0);
            pen.dot(x + SWITCH_W / 2.0, y, 6.0, p.switch_off, 0.6);
        }
    }
}

fn picker(pen: &Pen, g: &Graphics, s: &Scene) {
    let p = &s.palette;
    let card_at = look::picker(&s.panel);
    card(pen, s, card_at, false);
    let label = area(card_at.x + 12.0, card_at.y + 9.0, card_at.w - 24.0, 18.0);
    pen.left(&g.body, "Animation", label, p.text);
    let segments: Vec<(Animation, Area)> = s
        .spots
        .iter()
        .filter_map(|x| match x.target {
            Target::Animation(animation) => Some((animation, x.area)),
            _ => None,
        })
        .collect();
    let (Some(&(_, first)), Some(&(_, last))) = (segments.first(), segments.last()) else {
        return;
    };
    let whole = Area {
        w: last.x + last.w - first.x,
        ..first
    };
    pen.outline(whole, 5.0, p.border, 1.0, pen.line);
    let inside = inset(whole, pen.line);
    for (animation, segment) in segments {
        let picked = animation == s.panel.animation;
        if picked {
            pen.fill_clipped(inside, 5.0 - pen.line, segment, p.accent, 1.0);
        } else if s.hover == Some(Target::Animation(animation)) {
            pen.fill_clipped(inside, 5.0 - pen.line, segment, p.text, TINT);
        }
        let name = match animation {
            Animation::Mac => "Mac-style",
            Animation::Slide => "Slide",
            Animation::Off => "Off",
        };
        let ink = if picked { p.on_accent } else { p.text };
        pen.centred(&g.small, name, segment, ink, 1.0);
    }
}

fn footer(pen: &Pen, g: &Graphics, s: &Scene) {
    let p = &s.palette;
    let rule = area(0.0, s.whole.h - look::FOOTER, s.whole.w, pen.line);
    pen.fill(rule, 0.0, p.border, 1.0);
    for spot in &s.spots {
        let name = match spot.target {
            Target::CheckNow => "Check now",
            Target::OpenLog => "Open log",
            Target::Quit => "Quit",
            _ => continue,
        };
        if s.hover == Some(spot.target) {
            pen.fill(spot.area, 4.0, p.text, TINT);
        }
        pen.centred(&g.small, name, spot.area, p.text, 1.0);
    }
}

/// Where the focus ring goes for `focus`: the picked segment stands for the picker.
fn ring_of(s: &Scene, focus: Target) -> Option<(Area, f32)> {
    let (target, radius) = match focus {
        Target::Animation(_) => (Target::Animation(s.panel.animation), 5.0),
        Target::Update | Target::CheckNow | Target::OpenLog | Target::Quit => (focus, 4.0),
        _ => (focus, 6.0),
    };
    spot(s, target).map(|area| (area, radius))
}

/// From the client area's physical pixels.
fn dips(lparam: LPARAM, dpi: u32) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16;
    let k = 96.0 / dpi as f32;
    (f32::from(x) * k, f32::from(y) * k)
}

fn invalidate(window: HWND) {
    // SAFETY: our own window; queues a paint.
    let _ = unsafe { InvalidateRect(window, None, false) };
}

/// Looks again at what it shows; redraws, moves and resizes as needed.
fn rebuild() {
    let panel = panel_now();
    let dark = tray::windows_is_dark();
    let changed = with(|f| {
        if f.panel == panel && f.dark == dark {
            return None;
        }
        let (whole, spots) = look::layout(&panel);
        let moved = (whole.h != f.whole.h).then(|| placed(&f.anchor, whole));
        let stops = look::stops(&panel);
        f.focus = stops
            .get(look::focus_index(&stops, f.focus))
            .copied()
            .unwrap_or(Target::Enabled);
        let theme = (f.dark != dark).then(|| look::palette(dark));
        f.panel = panel;
        f.dark = dark;
        f.whole = whole;
        f.spots = spots;
        Some((f.window, moved, theme))
    });
    let Some(Some((window, moved, theme))) = changed else {
        return;
    };
    if let Some(at) = moved {
        // SAFETY: our own window; WM_SIZE resizes the render target.
        let _ = unsafe {
            SetWindowPos(
                window,
                None,
                at.left,
                at.top,
                at.right - at.left,
                at.bottom - at.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
    if let Some(palette) = theme {
        border(window, &palette);
    }
    invalidate(window);
}

/// A click or a key on `target`, as `look::action` decides.
fn act(target: Target) {
    let Some((owner, action, row)) = with(|f| {
        let row = f.spots.iter().find(|s| s.target == target).map(|s| s.area);
        (f.owner, look::action(&f.panel, target), row)
    }) else {
        return;
    };
    match action {
        Action::Stay(command) => {
            tray::run(owner, command, None);
            rebuild();
        }
        Action::Close(command) => {
            close();
            tray::run(owner, command, None);
        }
        Action::Popup => {
            if let Some(row) = row {
                excluded(row);
            }
        }
        Action::Nothing => {}
    }
}

/// Today's Excluded apps popup under the row; the flyout stays open behind it, then takes the keys back.
fn excluded(row: Area) {
    let Some((window, owner, dpi)) = with(|f| {
        f.popup = true;
        f.hover = None;
        (f.window, f.owner, f.anchor.dpi)
    }) else {
        return;
    };
    let mut frame = RECT::default();
    // SAFETY: our own window; `frame` outlives the call.
    let _ = unsafe { GetWindowRect(window, &mut frame) };
    let px = |dips: f32| (dips * dpi as f32 / 96.0).round() as i32;
    let at = POINT {
        x: frame.left + px(row.x),
        y: frame.top + px(row.y + row.h),
    };
    invalidate(window);
    tray::open_excluded(owner, at);
    if with(|f| f.popup = false).is_none() {
        return;
    }
    // SAFETY: plain queries and our own window.
    let now = unsafe { GetForegroundWindow() };
    if now == owner || now == window || now.is_invalid() {
        // SAFETY: our process has the foreground: the popup just had it.
        let _ = unsafe { SetForegroundWindow(window) };
        rebuild();
        invalidate(window);
    } else {
        close_as(Closing::Deactivated);
    }
}

/// `repeat`: the key is held; a switch flips once per press.
fn on_key(vk: VIRTUAL_KEY, repeat: bool) {
    // SAFETY: plain query of the keyboard state that came with this message.
    let shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
    let key = match vk {
        VK_SPACE | VK_RETURN if repeat => return,
        VK_TAB if shift => Key::BackTab,
        VK_TAB => Key::Tab,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_SPACE | VK_RETURN => Key::Activate,
        VK_ESCAPE => Key::Escape,
        _ => return,
    };
    let Some((window, stops, step)) = with(|f| {
        let ring = std::mem::replace(&mut f.keyboard, true);
        let stops = look::stops(&f.panel);
        let at = look::focus_index(&stops, f.focus);
        let step = look::on_key(&stops, at, ring, key, f.panel.animation);
        (f.window, stops, step)
    }) else {
        return;
    };
    match step {
        Step::Focus(at) => {
            with(|f| f.focus = stops.get(at).copied().unwrap_or(f.focus));
            invalidate(window);
        }
        Step::Act(target) => {
            if let Target::Animation(_) = target {
                with(|f| f.focus = target);
            }
            act(target);
        }
        Step::Close => close(),
        Step::Nothing => invalidate(window),
    }
}

fn on_mouse_move(window: HWND, lparam: LPARAM) {
    let Some((hover, track)) = with(|f| {
        let (x, y) = dips(lparam, f.anchor.dpi);
        let hover = look::hit(&f.spots, x, y);
        let changed = hover != f.hover;
        f.hover = hover;
        let track = !f.leave_tracked;
        f.leave_tracked = true;
        (changed, track)
    }) else {
        return;
    };
    if track {
        let mut leave = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: window,
            dwHoverTime: 0,
        };
        // SAFETY: `leave` outlives the call; our own window.
        let _ = unsafe { TrackMouseEvent(&mut leave) };
    }
    if hover {
        invalidate(window);
    }
}

fn target_at(lparam: LPARAM) -> Option<Target> {
    with(|f| {
        let (x, y) = dips(lparam, f.anchor.dpi);
        look::hit(&f.spots, x, y)
    })
    .flatten()
}

extern "system" fn proc(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: our own window; BeginPaint and EndPaint pair up.
            unsafe { BeginPaint(window, &mut paint) };
            let drawn = render();
            // SAFETY: as above.
            let _ = unsafe { EndPaint(window, &paint) };
            if let Err(e) = drawn
                && with(|f| f.window == window) == Some(true)
            {
                log!("tray: no flyout: draw: {e}");
                close();
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let size = D2D_SIZE_U {
                width: (lparam.0 & 0xFFFF) as u32,
                height: ((lparam.0 >> 16) & 0xFFFF) as u32,
            };
            if let Some(Some(target)) = with(|f| f.target.clone()) {
                // SAFETY: our render target; a failure shows at the next EndDraw.
                let _ = unsafe { target.Resize(&size) };
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == REBUILD_TIMER => {
            rebuild();
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == SETTLE_TIMER => {
            // SAFETY: our own window's one-shot timer; plain query.
            let away = unsafe {
                let _ = KillTimer(window, SETTLE_TIMER);
                GetForegroundWindow() != window
            };
            if away && with(|f| f.popup || f.window != window) == Some(false) {
                close_as(Closing::Deactivated);
            }
            LRESULT(0)
        }
        // `ImmersiveColorSet` among them: the theme changed.
        WM_SETTINGCHANGE => {
            rebuild();
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let keep = with(|f| f.popup || f.window != window);
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE && keep == Some(false) {
                // Perhaps a double click's second click: decided when the grace ends.
                let settle = grace_left(OPENED.get()).map(|left| left.as_millis() as u32 + 1);
                // SAFETY: our own window; a timer without a callback.
                if settle.is_none_or(|ms| unsafe { SetTimer(window, SETTLE_TIMER, ms, None) } == 0)
                {
                    close_as(Closing::Deactivated);
                    return LRESULT(0);
                }
            }
            // SAFETY: default handling (it gives the window the keyboard focus).
            unsafe { DefWindowProcW(window, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            on_mouse_move(window, lparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let had = with(|f| {
                f.leave_tracked = false;
                f.hover.take().is_some()
            });
            if had == Some(true) {
                invalidate(window);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let pressed = target_at(lparam);
            with(|f| f.pressed = pressed);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let released = target_at(lparam);
            let pressed = with(|f| f.pressed.take()).flatten();
            if let Some(target) = released.filter(|&t| Some(t) == pressed) {
                act(target);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            on_key(VIRTUAL_KEY(wparam.0 as u16), lparam.0 >> 30 & 1 == 1);
            LRESULT(0)
        }
        // Alt+F4.
        WM_CLOSE => {
            close();
            LRESULT(0)
        }
        // Gone with its owner (wingspan quits): forget it.
        WM_DESTROY => {
            if with(|f| f.window == window) == Some(true) {
                close_as(Closing::Destroyed);
            }
            LRESULT(0)
        }
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(window, msg, wparam, lparam) },
    }
}
