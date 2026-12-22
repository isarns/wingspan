//! One screen's overview chrome: the bar's labels, its "+", the shown preview's border, the close buttons, the hovered card's ring and title, and App windows' tiles, drawn with per-pixel alpha over the cards window; it takes no input.

use windows::Win32::Foundation::{
    COLORREF, D2DERR_RECREATE_TARGET, ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM,
    LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_POINT_2F, D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
    D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory, ID2D1PathGeometry,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_METRICS, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, RegisterClassW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindow,
    ULW_ALPHA, UpdateLayeredWindow, WM_CLOSE, WM_DPICHANGED, WM_GETDPISCALEDSIZE, WM_NCHITTEST,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP,
};
use windows::core::{PCWSTR, w};

pub use crate::expose::Scene;
use crate::flyout::{family, text_format};
use crate::motion::Rect;
use crate::{log, look, tray};

/// The end-to-end driver looks for this class.
pub const CHROME_CLASS: PCWSTR = w!("wingspan-overview-chrome");

const LABEL_DIP: f32 = 13.0;
/// The labels of the spaces not shown, as a share of white.
const LABEL_DIM: f32 = 0.7;
const BORDER_DIP: f32 = 3.0;
const PLUS_FILL: f32 = 0.2;
const PLUS_RADIUS_DIP: f32 = 8.0;
/// Half the "+" glyph's width.
const PLUS_ARM_DIP: f32 = 8.0;
const PLUS_LINE_DIP: f32 = 1.5;
/// A close button's disc, under its white glyph.
pub const CLOSE_DISC: u32 = 0x3C3C3C;
/// The light ring round the disc, as a share of white, so it shows on a dark wallpaper.
const CLOSE_RING: f32 = 0.6;
const CLOSE_RING_DIP: f32 = 1.0;
/// Half the × glyph's width.
const CROSS_ARM_DIP: f32 = 3.5;
const CROSS_LINE_DIP: f32 = 1.5;
/// The exit glyph: two triangles, their right angles this far from the centre, pointing in.
const EXIT_GAP_DIP: f32 = 1.0;
const EXIT_LEG_DIP: f32 = 5.0;
/// The hovered card's accent ring: this wide, this far outside the card.
pub const RING_DIP: f32 = 3.0;
pub const RING_GAP_DIP: f32 = 4.0;
/// The title pill: black at this alpha, its text this far from its ends.
pub const PILL_ALPHA: f32 = 0.6;
const PILL_PAD_DIP: f32 = 10.0;
const WHITE: u32 = 0xFFFFFF;

/// A layered window over what its screen's overview covers, owned by its cards window so it stays above it.
pub struct Chrome {
    window: HWND,
    work: Rect,
    scale: f32,
    accent: u32,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    regular: IDWriteTextFormat,
    bold: IDWriteTextFormat,
    /// Made at the first draw, and again after the display device was lost.
    surface: Option<Surface>,
    shown: bool,
    /// How far below its place it is (the bar's slide), negative while above.
    dy: i32,
}

impl Chrome {
    /// Hidden until its first [`Chrome::draw`]; `scale` is the screen's DPI / 96.
    pub fn new(owner: HWND, work: Rect, scale: f32) -> Result<Chrome, String> {
        register()?;
        let (d2d, dwrite, regular, bold) = graphics(scale)?;
        // SAFETY: a registered class and a static title; the owner is a window of this thread.
        let window = unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST,
                CHROME_CLASS,
                w!("wingspan overview"),
                WS_POPUP,
                work.left,
                work.top,
                work.right - work.left,
                work.bottom - work.top,
                owner,
                None,
                instance,
                None,
            )
        }
        .map_err(|e| format!("create: {e}"))?;
        Ok(Chrome {
            window,
            work,
            scale,
            accent: look::palette(tray::windows_is_dark()).accent,
            d2d,
            dwrite,
            regular,
            bold,
            surface: None,
            shown: false,
            dy: 0,
        })
    }

    pub fn window(&self) -> HWND {
        self.window
    }

    /// Over `area` from its next [`Chrome::draw`] on.
    pub fn cover(&mut self, area: Rect) {
        self.work = area;
        self.surface = None;
    }

    /// `dy` below its place, by moving the window: nothing is drawn again.
    pub fn slide(&mut self, dy: i32) {
        if dy == self.dy {
            return;
        }
        self.dy = dy;
        let (left, top) = (self.work.left, self.work.top + dy);
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: our window, on the thread that made it.
        let moved = unsafe { SetWindowPos(self.window, HWND::default(), left, top, 0, 0, flags) };
        if let Err(e) = moved {
            log!("overview: chrome not moved: {e}");
        }
    }

    /// Draws `scene` in place of what it showed; a failure is logged and leaves the last one.
    pub fn draw(&mut self, scene: &Scene) {
        if let Err(e) = self.render(scene) {
            log!("overview: chrome not drawn: {e}");
        }
    }

    fn size(&self) -> (i32, i32) {
        (
            self.work.right - self.work.left,
            self.work.bottom - self.work.top,
        )
    }

    /// A lost display device gets a new surface and one more try.
    fn render(&mut self, scene: &Scene) -> Result<(), String> {
        let (width, height) = self.size();
        for _ in 0..2 {
            if self.surface.is_none() {
                self.surface = Some(Surface::new(&self.d2d, width, height)?);
            }
            let Some(surface) = &self.surface else {
                break;
            };
            match self.paint(&surface.target, scene) {
                Err(e) if e.code() == D2DERR_RECREATE_TARGET => self.surface = None,
                Err(e) => return Err(e.to_string()),
                Ok(()) => return self.present(),
            }
        }
        Err("the display device keeps going away".to_owned())
    }

    fn paint(&self, target: &ID2D1DCRenderTarget, scene: &Scene) -> windows::core::Result<()> {
        let rt: &ID2D1RenderTarget = target;
        let dip = |v: f32| v * self.scale;
        let exits = scene.close.iter().filter(|c| c.1);
        let glyphs = exits.map(|&(at, _)| self.exit_glyph(at));
        let glyphs = glyphs.collect::<windows::core::Result<Vec<ID2D1PathGeometry>>>()?;
        let pill = match &scene.title {
            Some((band, title)) => Some(self.pill(*band, title)?),
            None => None,
        };
        // SAFETY: drawing calls on our render target, between BeginDraw and EndDraw.
        unsafe {
            let brush: ID2D1SolidColorBrush =
                rt.CreateSolidColorBrush(&colour(WHITE, 1.0), None)?;
            let ink = |rgb: u32, alpha: f32| brush.SetColor(&colour(rgb, alpha));
            rt.BeginDraw();
            rt.Clear(Some(&colour(0, 0.0)));
            for (at, name, shown) in &scene.labels {
                let (format, alpha) = match shown {
                    true => (&self.bold, 1.0),
                    false => (&self.regular, LABEL_DIM),
                };
                let wide: Vec<u16> = name.encode_utf16().collect();
                let (clip, natural) = (D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                ink(WHITE, alpha);
                rt.DrawText(&wide, format, &self.local(*at, 0.0), &brush, clip, natural);
            }
            if let Some(plus) = scene.plus {
                let square = D2D1_ROUNDED_RECT {
                    rect: self.local(plus, 0.0),
                    radiusX: dip(PLUS_RADIUS_DIP),
                    radiusY: dip(PLUS_RADIUS_DIP),
                };
                ink(WHITE, PLUS_FILL);
                rt.FillRoundedRectangle(&square, &brush);
                let c = self.local(plus, 0.0);
                let (x, y) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
                let arm = dip(PLUS_ARM_DIP);
                let line = dip(PLUS_LINE_DIP);
                let none = None::<&ID2D1StrokeStyle>;
                ink(WHITE, 1.0);
                rt.DrawLine(point(x - arm, y), point(x + arm, y), &brush, line, none);
                rt.DrawLine(point(x, y - arm), point(x, y + arm), &brush, line, none);
            }
            if let Some(border) = scene.border {
                // Just outside the preview, so none of its picture is covered.
                let width = dip(BORDER_DIP);
                let edge = self.local(border, width / 2.0);
                let none = None::<&ID2D1StrokeStyle>;
                ink(self.accent, 1.0);
                rt.DrawRectangle(&edge, &brush, width, none);
            }
            let mut glyphs = glyphs.iter();
            for &(at, exit) in &scene.close {
                // A disc filling the button's box, a light ring, then the × or the exit glyph.
                let c = self.local(at, 0.0);
                let (x, y) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
                let radius = (c.right - c.left) / 2.0;
                let disc = D2D1_ELLIPSE {
                    point: point(x, y),
                    radiusX: radius,
                    radiusY: radius,
                };
                ink(CLOSE_DISC, 1.0);
                rt.FillEllipse(&disc, &brush);
                let ring = dip(CLOSE_RING_DIP);
                let edge = D2D1_ELLIPSE {
                    radiusX: radius - ring / 2.0,
                    radiusY: radius - ring / 2.0,
                    ..disc
                };
                let none = None::<&ID2D1StrokeStyle>;
                ink(WHITE, CLOSE_RING);
                rt.DrawEllipse(&edge, &brush, ring, none);
                ink(WHITE, 1.0);
                if exit {
                    if let Some(glyph) = glyphs.next() {
                        rt.FillGeometry(glyph, &brush, None::<&ID2D1Brush>);
                    }
                } else {
                    let (arm, line) = (dip(CROSS_ARM_DIP), dip(CROSS_LINE_DIP));
                    let (a, b) = (point(x - arm, y - arm), point(x + arm, y + arm));
                    rt.DrawLine(a, b, &brush, line, none);
                    let (a, b) = (point(x - arm, y + arm), point(x + arm, y - arm));
                    rt.DrawLine(a, b, &brush, line, none);
                }
            }
            for (at, title) in &scene.tiles {
                // A minimized window's tile: the title pill's look, its title cut to fit.
                let tile = self.local(*at, 0.0);
                let round = D2D1_ROUNDED_RECT {
                    rect: tile,
                    radiusX: dip(PLUS_RADIUS_DIP),
                    radiusY: dip(PLUS_RADIUS_DIP),
                };
                ink(0, PILL_ALPHA);
                rt.FillRoundedRectangle(&round, &brush);
                let left = tile.left + dip(PILL_PAD_DIP);
                let right = (tile.right - dip(PILL_PAD_DIP)).max(left);
                let text = D2D_RECT_F {
                    left,
                    right,
                    ..tile
                };
                let wide: Vec<u16> = title.encode_utf16().collect();
                let (clip, natural) = (D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
                ink(WHITE, 1.0);
                rt.DrawText(&wide, &self.regular, &text, &brush, clip, natural);
            }
            if let Some(card) = scene.ring {
                let width = dip(RING_DIP);
                let edge = self.local(card, dip(RING_GAP_DIP) + width / 2.0);
                ink(self.accent, 1.0);
                rt.DrawRectangle(&edge, &brush, width, None::<&ID2D1StrokeStyle>);
            }
            if let Some((rect, text, origin)) = &pill {
                let radius = (rect.bottom - rect.top) / 2.0;
                let round = D2D1_ROUNDED_RECT {
                    rect: *rect,
                    radiusX: radius,
                    radiusY: radius,
                };
                ink(0, PILL_ALPHA);
                rt.FillRoundedRectangle(&round, &brush);
                ink(WHITE, 1.0);
                rt.DrawTextLayout(*origin, text, &brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
            rt.EndDraw(None, None)
        }
    }

    /// The exit button's glyph centred in `at`: two triangles whose right angles point at the centre.
    fn exit_glyph(&self, at: Rect) -> windows::core::Result<ID2D1PathGeometry> {
        let c = self.local(at, 0.0);
        let (x, y) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
        let (gap, leg) = (EXIT_GAP_DIP * self.scale, EXIT_LEG_DIP * self.scale);
        // SAFETY: a geometry of our factory, filled and closed here before it is drawn.
        unsafe {
            let path = self.d2d.CreatePathGeometry()?;
            let sink = path.Open()?;
            for side in [-1.0, 1.0] {
                let (cx, cy) = (x + side * gap, y + side * gap);
                sink.BeginFigure(point(cx, cy), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLines(&[point(cx + side * leg, cy), point(cx, cy + side * leg)]);
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            sink.Close()?;
            Ok(path)
        }
    }

    /// The title pill centred in `band`, as wide as its text (cut with an ellipsis to fit), and its text laid out with where it goes.
    fn pill(
        &self,
        band: Rect,
        title: &str,
    ) -> windows::core::Result<(D2D_RECT_F, IDWriteTextLayout, D2D_POINT_2F)> {
        let b = self.local(band, 0.0);
        let pad = PILL_PAD_DIP * self.scale;
        let room = (b.right - b.left - 2.0 * pad).max(0.0);
        let wide: Vec<u16> = title.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: plain calls on our factory and format; `metrics` outlives the query.
        let text = unsafe {
            let text =
                self.dwrite
                    .CreateTextLayout(&wide, &self.regular, room, b.bottom - b.top)?;
            text.GetMetrics(&mut metrics)?;
            text
        };
        let half = metrics.width.min(room) / 2.0 + pad;
        let middle = (b.left + b.right) / 2.0;
        let rect = D2D_RECT_F {
            left: middle - half,
            top: b.top,
            right: middle + half,
            bottom: b.bottom,
        };
        // The layout centres the text in its width, which starts one pad in from the band.
        Ok((rect, text, point(b.left + pad, b.top)))
    }

    /// `at` in this window's pixels, grown by `by` on every side.
    fn local(&self, at: Rect, by: f32) -> D2D_RECT_F {
        let r = at.relative_to(self.work);
        D2D_RECT_F {
            left: r.left as f32 - by,
            top: r.top as f32 - by,
            right: r.right as f32 + by,
            bottom: r.bottom as f32 + by,
        }
    }

    /// Hands the drawn bitmap to the window where it slid to, alpha and all; the first time, shows it.
    fn present(&mut self) -> Result<(), String> {
        let Some(surface) = &self.surface else {
            return Ok(());
        };
        let (width, height) = self.size();
        let at = POINT {
            x: self.work.left,
            y: self.work.top + self.dy,
        };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: our window and memory DC; every pointer outlives the call.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                HDC::default(),
                Some(&at),
                Some(&size),
                surface.dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
        .map_err(|e| format!("update the window: {e}"))?;
        if !self.shown {
            // SAFETY: our window; it takes no activation.
            let _ = unsafe { ShowWindow(self.window, SW_SHOWNOACTIVATE) };
            self.shown = true;
        }
        Ok(())
    }
}

impl Drop for Chrome {
    fn drop(&mut self) {
        self.surface = None;
        // SAFETY: our window, destroyed once, on the thread that made it.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

/// A 32-bit top-down bitmap selected into a memory DC, and Direct2D's target bound to it.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    target: ID2D1DCRenderTarget,
}

impl Surface {
    fn new(d2d: &ID2D1Factory, width: i32, height: i32) -> Result<Surface, String> {
        let properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            // One unit is one physical pixel, as the layouts' rects are.
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the target and GDI objects are made here; Drop frees what was made if a later step fails.
        unsafe {
            let target = d2d
                .CreateDCRenderTarget(&properties)
                .map_err(|e| format!("render target: {e}"))?;
            // ClearType needs an opaque background; this one is see-through.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dc = CreateCompatibleDC(HDC::default());
            if dc.is_invalid() {
                return Err("no memory DC".to_owned());
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => bitmap,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(format!("bitmap: {e}"));
                }
            };
            let old = SelectObject(dc, bitmap);
            let surface = Surface {
                dc,
                bitmap,
                old,
                target,
            };
            let whole = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            surface
                .target
                .BindDC(surface.dc, &whole)
                .map_err(|e| format!("bind: {e}"))?;
            Ok(surface)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: GDI objects of this surface, each freed once, the bitmap after it is deselected.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Direct2D's and DirectWrite's factories, and the labels' regular and bold formats.
type Graphics = (
    ID2D1Factory,
    IDWriteFactory,
    IDWriteTextFormat,
    IDWriteTextFormat,
);

/// Direct2D's and DirectWrite's factories and the labels' two text formats, `LABEL_DIP` at `scale`, centred.
fn graphics(scale: f32) -> Result<Graphics, String> {
    // SAFETY: plain factory calls; the factories are reference counted.
    unsafe {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
            .map_err(|e| format!("Direct2D: {e}"))?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
            .map_err(|e| format!("DirectWrite: {e}"))?;
        let family = family(&dwrite, "Segoe UI Variable Text", "overview");
        let format = |weight: DWRITE_FONT_WEIGHT| {
            let made = text_format(&dwrite, &family, LABEL_DIP * scale, weight)?;
            made.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            Ok::<_, windows::core::Error>(made)
        };
        let regular = format(DWRITE_FONT_WEIGHT_NORMAL).map_err(|e| format!("text format: {e}"))?;
        let bold = format(DWRITE_FONT_WEIGHT_BOLD).map_err(|e| format!("text format: {e}"))?;
        Ok((d2d, dwrite, regular, bold))
    }
}

/// Its class, on the overview thread; one already registered (a later open) is fine.
fn register() -> Result<(), String> {
    // SAFETY: a static class name; the proc matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module handle: {e}"))?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: CHROME_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!(
                "register its class: {}",
                windows::core::Error::from_win32()
            ));
        }
    }
    Ok(())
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

fn point(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

/// Every pointer event falls through to the cards window under it.
extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_GETDPISCALEDSIZE | WM_CLOSE => LRESULT(1),
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: default handling for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
