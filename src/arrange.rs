//! Mission Control's layout (spec M10): where windows, space previews and the bar go; pure.

use crate::decide::Bounds;
use crate::layout::{Hwnd, Kind, Screen, Space, SpaceId};
use crate::motion::Rect;
use crate::triggers::TASK_VIEW_CLASS;

pub const MAX_SPACES: usize = 16;
pub const GAP_DIP: i32 = 24;
pub const MARGIN_DIP: i32 = 48;
pub const STRIP_DIP: i32 = 32;
pub const LABEL_DIP: i32 = 22;
pub const PLUS_DIP: i32 = 40;
/// A minimized window's tile in App windows.
pub const TILE_W_DIP: i32 = 160;
pub const TILE_H_DIP: i32 = 40;
/// A preview's height as a share of the work area's height.
pub const PREVIEW_SHARE: f32 = 0.12;
/// What the log calls a window whose program is not known.
pub const UNNAMED: &str = "unnamed";
/// A collapsed label's width (a click target).
const LABEL_WIDTH_DIP: i32 = 96;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowView {
    pub hwnd: isize,
    /// The extended frame bounds.
    pub frame: Rect,
    pub title: String,
    /// The app's label (`desktops::start_name`).
    pub app: String,
    /// The app process's full path, lowercased (`decide::app_process`).
    pub exe: String,
    pub minimized: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SpaceView {
    /// Opaque and stable for as long as the space lives.
    pub id: SpaceId,
    pub kind: Kind,
    /// In App windows only that app's.
    pub windows: Vec<WindowView>,
    /// What it shows, front to back, each at its frame: every app's windows but the minimized.
    pub seen: Vec<(isize, Rect)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScreenView {
    pub device: String,
    pub monitor: Rect,
    pub work: Rect,
    /// DPI / 96.
    pub scale: f32,
    pub spaces: Vec<SpaceView>,
    pub shown: usize,
}

impl ScreenView {
    /// What its overview covers: the work area, so the taskbar stays usable; the whole screen while it shows a full-screen space, whose window has the taskbar behind it.
    pub fn covered(&self) -> Rect {
        match self.spaces.get(self.shown).map(|s| s.kind) {
            Some(Kind::FullScreen(_)) => self.monitor,
            _ => self.work,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub generation: u64,
    pub screens: Vec<ScreenView>,
}

/// A screen of `spaces` as the overview shows it: M8's spaces in order under their own ids, the shown one by its id (else the first), each space's windows front to back by `place`, only those `view` lists (Alt+Tab's) and, for App windows, of `app`.
pub fn screen_view(
    screen: &Screen,
    spaces: &[Space],
    shown: Option<SpaceId>,
    scale: f32,
    place: impl Fn(Hwnd) -> usize,
    app: Option<&str>,
    mut view: impl FnMut(Hwnd) -> Option<WindowView>,
) -> ScreenView {
    let rect = |b: Bounds| Rect {
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
    };
    let views = spaces.iter().map(|space| {
        let mut hwnds = space.windows.clone();
        hwnds.sort_by_key(|&h| place(h));
        let mut windows: Vec<WindowView> = hwnds.into_iter().filter_map(&mut view).collect();
        let seen = windows.iter().filter(|w| !w.minimized);
        let seen = seen.map(|w| (w.hwnd, w.frame)).collect();
        windows.retain(|w| app.is_none_or(|a| w.exe == a));
        SpaceView {
            id: space.id,
            kind: space.kind,
            windows,
            seen,
        }
    });
    ScreenView {
        device: screen.id.0.clone(),
        monitor: rect(screen.monitor),
        work: rect(screen.work),
        scale,
        spaces: views.collect(),
        shown: spaces.iter().position(|s| Some(s.id) == shown).unwrap_or(0),
    }
}

fn width(a: Rect) -> i32 {
    a.right - a.left
}

fn height(a: Rect) -> i32 {
    a.bottom - a.top
}

/// The frames' row split: top to bottom by centre y, each row left to right by centre x.
fn rows_for(frames: &[Rect], rows: usize) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..frames.len()).collect();
    let cx = |i: usize| frames[i].left + frames[i].right;
    let cy = |i: usize| frames[i].top + frames[i].bottom;
    order.sort_by_key(|&i| (cy(i), cx(i)));
    let total: f64 = frames.iter().map(|f| f64::from(width(*f))).sum();
    let target = total / rows as f64;
    let mut out: Vec<Vec<usize>> = vec![Vec::new()];
    let mut used = 0.0;
    for i in order {
        let w = f64::from(width(frames[i]));
        let last = out.len() - 1;
        if used + w > target && !out[last].is_empty() && out.len() < rows {
            out.push(Vec::new());
            used = 0.0;
        }
        let last = out.len() - 1;
        out[last].push(i);
        used += w;
    }
    for row in &mut out {
        row.sort_by_key(|&i| cx(i));
    }
    out
}

/// The one scale (at most 1) at which the rows fit `area` with `gap` between neighbours.
fn fit_scale(area: Rect, frames: &[Rect], layout: &[Vec<usize>], gap: i32) -> f64 {
    let mut scale: f64 = 1.0;
    let mut heights = 0.0;
    for row in layout {
        let sum: f64 = row.iter().map(|&i| f64::from(width(frames[i]))).sum();
        let tall = row.iter().map(|&i| height(frames[i])).max().unwrap_or(0);
        scale = scale.min(f64::from(width(area) - gap * (row.len() as i32 - 1)) / sum);
        heights += f64::from(tall);
    }
    scale = scale.min(f64::from(height(area) - gap * (layout.len() as i32 - 1)) / heights);
    scale.max(0.0)
}

/// Where each frame goes so none overlap inside `area`: one scale for all, never above 1.
pub fn spread(area: Rect, frames: &[Rect], gap: i32) -> Vec<Rect> {
    if frames.is_empty() {
        return Vec::new();
    }
    let mut best: Option<(f64, Vec<Vec<usize>>)> = None;
    for rows in 1..=frames.len() {
        let layout = rows_for(frames, rows);
        let scale = fit_scale(area, frames, &layout, gap);
        match &best {
            Some((b, _)) if scale <= *b + 1e-9 => {}
            _ => best = Some((scale, layout)),
        }
    }
    let Some((scale, layout)) = best else {
        return Vec::new();
    };
    // Rounded down, so the rows never outgrow the area.
    let size = |i: usize| {
        let cut = |v: i32| (f64::from(v) * scale + 1e-9).floor() as i32;
        (cut(width(frames[i])), cut(height(frames[i])))
    };
    let row_h: Vec<i32> = layout
        .iter()
        .map(|row| row.iter().map(|&i| size(i).1).max().unwrap_or(0))
        .collect();
    let block = row_h.iter().sum::<i32>() + gap * (layout.len() as i32 - 1);
    let mut top = area.top + (height(area) - block) / 2;
    let mut out = vec![area; frames.len()];
    for (row, tall) in layout.iter().zip(&row_h) {
        let line = row.iter().map(|&i| size(i).0).sum::<i32>() + gap * (row.len() as i32 - 1);
        let mut left = area.left + (width(area) - line) / 2;
        for &i in row {
            let (w, h) = size(i);
            let y = top + (tall - h) / 2;
            out[i] = Rect {
                left,
                top: y,
                right: left + w,
                bottom: y + h,
            };
            left += w + gap;
        }
        top += tall + gap;
    }
    out
}

/// The Mac's names: "Desktop" when it is the only desktop, else "Desktop 1, 2, …" with a full-screen space named for its app.
pub fn space_labels(spaces: &[SpaceView]) -> Vec<String> {
    labels_by(spaces, |w| &w.app)
}

/// [`space_labels`] for the log: a window whose program is unknown may go by its title, which the log never holds.
pub fn logged_labels(spaces: &[SpaceView]) -> Vec<String> {
    labels_by(spaces, |w| if w.exe.is_empty() { UNNAMED } else { &w.app })
}

fn labels_by(spaces: &[SpaceView], name: impl Fn(&WindowView) -> &str) -> Vec<String> {
    let desktops = spaces.iter().filter(|s| s.kind == Kind::Normal).count();
    let mut number = 0;
    spaces
        .iter()
        .map(|space| match space.kind {
            Kind::Normal => {
                number += 1;
                if desktops == 1 {
                    "Desktop".to_string()
                } else {
                    format!("Desktop {number}")
                }
            }
            Kind::FullScreen(hwnd) => space
                .windows
                .iter()
                .find(|w| w.hwnd == hwnd)
                .or(space.windows.first())
                .map_or_else(|| "Full Screen".to_string(), |w| name(w).to_owned()),
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub strip: Rect,
    /// When collapsed these are the label rects, which are the click targets.
    pub previews: Vec<Rect>,
    pub labels: Vec<Rect>,
    pub plus: Option<Rect>,
    pub bottom: i32,
}

/// The strip along the top of `work`: previews and labels centred in one row, a "+" at the right end.
pub fn bar(work: Rect, monitor: Rect, count: usize, expanded: bool, scale: f32) -> Bar {
    let dip = |v: i32| (v as f32 * scale).round() as i32;
    let (gap, label_h) = (dip(GAP_DIP), dip(LABEL_DIP));
    let n = count as i32;
    if !expanded {
        let strip = Rect {
            left: work.left,
            top: work.top,
            right: work.right,
            bottom: work.top + dip(STRIP_DIP),
        };
        // As the expanded previews do: the labels shrink till the row fits inside the gaps at both ends.
        let free = width(work) - 2 * gap - (n - 1).max(0) * gap;
        let label_w = match n {
            0 => dip(LABEL_WIDTH_DIP),
            _ => dip(LABEL_WIDTH_DIP).min(free.max(n) / n),
        };
        let line = n * label_w + (n - 1).max(0) * gap;
        let top = strip.top + (height(strip) - label_h) / 2;
        let mut left = work.left + (width(work) - line) / 2;
        let labels: Vec<Rect> = (0..n)
            .map(|_| {
                let l = Rect {
                    left,
                    top,
                    right: left + label_w,
                    bottom: top + label_h,
                };
                left += label_w + gap;
                l
            })
            .collect();
        return Bar {
            strip,
            previews: labels.clone(),
            labels,
            plus: None,
            bottom: strip.bottom,
        };
    }
    let plus_size = dip(PLUS_DIP);
    let mut ph = (height(work) as f32 * PREVIEW_SHARE).round() as i32;
    let mut pw = (ph as f32 * width(monitor) as f32 / height(monitor).max(1) as f32).round() as i32;
    // The previews stay clear of the "+" on both sides, so they centre on the work area.
    let free = width(work) - 2 * (gap + plus_size + gap) - (n - 1).max(0) * gap;
    if n > 0 && n * pw > free {
        let k = free.max(1) as f32 / (n * pw) as f32;
        ph = (ph as f32 * k).floor() as i32;
        pw = (pw as f32 * k).floor() as i32;
    }
    let pad = gap / 2;
    let top = work.top + pad;
    let line = n * pw + (n - 1).max(0) * gap;
    let mut left = work.left + (width(work) - line) / 2;
    let mut previews = Vec::new();
    let mut labels = Vec::new();
    for _ in 0..n {
        previews.push(Rect {
            left,
            top,
            right: left + pw,
            bottom: top + ph,
        });
        let label_top = top + ph + gap / 3;
        labels.push(Rect {
            left,
            top: label_top,
            right: left + pw,
            bottom: label_top + label_h,
        });
        left += pw + gap;
    }
    let bottom = top + ph + gap / 3 + label_h + pad;
    let plus = (count < MAX_SPACES).then(|| {
        let y = top + (ph - plus_size) / 2;
        Rect {
            left: work.right - gap - plus_size,
            top: y,
            right: work.right - gap,
            bottom: y + plus_size,
        }
    });
    let strip = Rect {
        left: work.left,
        top: work.top,
        right: work.right,
        bottom,
    };
    Bar {
        strip,
        previews,
        labels,
        plus,
        bottom,
    }
}

/// Where the windows go: `work` inset by the margin, below the bar.
pub fn windows_area(work: Rect, bar_bottom: i32, scale: f32) -> Rect {
    let margin = (MARGIN_DIP as f32 * scale).round() as i32;
    Rect {
        left: work.left + margin,
        top: bar_bottom + margin / 2,
        right: work.right - margin,
        bottom: work.bottom - margin,
    }
}

/// The area left above, and a bottom row of `count` tiles, centred, `GAP_DIP` apart, each `TILE_W_DIP` by `TILE_H_DIP`; a row too wide narrows its tiles and gaps alike.
pub fn tiles(area: Rect, count: usize, scale: f32) -> (Rect, Vec<Rect>) {
    if count == 0 {
        return (area, Vec::new());
    }
    let dip = |v: i32| (v as f32 * scale).round() as i32;
    let (mut gap, mut w) = (dip(GAP_DIP), dip(TILE_W_DIP));
    let h = dip(TILE_H_DIP).min(height(area).max(0));
    let n = i32::try_from(count).unwrap_or(i32::MAX);
    let room = width(area).max(0);
    let line = |w: i32, gap: i32| i64::from(n) * i64::from(w) + i64::from(n - 1) * i64::from(gap);
    if line(w, gap) > i64::from(room) {
        // The gaps shrink by the row's share; the tiles take what is left, rounded down.
        gap = (i64::from(gap) * i64::from(room) / line(w, gap)) as i32;
        w = ((i64::from(room) - i64::from(n - 1) * i64::from(gap)) / i64::from(n)) as i32;
    }
    let mut left = area.left + (room - line(w, gap) as i32) / 2;
    let top = area.bottom - h;
    let row = (0..count).map(|_| {
        let tile = Rect {
            left,
            top,
            right: left + w,
            bottom: area.bottom,
        };
        left += w + gap;
        tile
    });
    let row: Vec<Rect> = row.collect();
    let above = Rect {
        bottom: (top - dip(GAP_DIP)).max(area.top),
        ..area
    };
    (above, row)
}

/// The app after `current` (before it if `back`), wrapping, among the apps in the order of their frontmost window; `windows` are `(exe, in a full-screen space)` front to back, and an app with only full-screen windows is skipped.
pub fn app_after(windows: &[(String, bool)], current: &str, back: bool) -> Option<String> {
    let mut apps: Vec<&str> = Vec::new();
    for (exe, _) in windows {
        let shown = windows.iter().any(|(e, full)| e == exe && !full);
        if !exe.is_empty() && shown && !apps.contains(&exe.as_str()) {
            apps.push(exe);
        }
    }
    let n = apps.len();
    let next = match apps.iter().position(|a| *a == current) {
        Some(i) if back => apps.get((i + n - 1) % n),
        Some(i) => apps.get((i + 1) % n),
        None if back => apps.last(),
        None => apps.first(),
    };
    next.filter(|a| **a != current).map(|a| (*a).to_owned())
}

/// A window's place inside a space preview.
pub fn mini(frame: Rect, monitor: Rect, preview: Rect) -> Rect {
    let along = |v: i32, from: i32, size: i32, to: i32, to_size: i32| {
        to + (f64::from(v - from) * f64::from(to_size) / f64::from(size.max(1))).round() as i32
    };
    let (mw, mh, pw, ph) = (
        width(monitor),
        height(monitor),
        width(preview),
        height(preview),
    );
    Rect {
        left: along(frame.left, monitor.left, mw, preview.left, pw),
        top: along(frame.top, monitor.top, mh, preview.top, ph),
        right: along(frame.right, monitor.left, mw, preview.left, pw),
        bottom: along(frame.bottom, monitor.top, mh, preview.top, ph),
    }
}

/// What `Alt+Tab` asks about a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFacts {
    pub visible: bool,
    pub root: bool,
    pub own: bool,
    pub empty: bool,
    pub tool: bool,
    pub app_window: bool,
    /// By a real owner: a hidden or empty one counts as none, as on a space.
    pub owned: bool,
    pub no_activate: bool,
    pub cloaked_by_other: bool,
    /// The shell's own: its desktop window, or one of [`shell_class`]'s (`Progman`, a taskbar, Start).
    pub shell: bool,
}

/// The shell's own top-level classes, never listed: the desktop's, the taskbars', the core windows that host Start and search (which `spaces` never tracks), and Explorer's popups (a taskbar button's preview).
pub fn shell_class(class: &str) -> bool {
    [
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Windows.UI.Core.CoreWindow",
        TASK_VIEW_CLASS,
    ]
    .contains(&class)
}

/// Hidden by someone other than wingspan's spaces: another Windows desktop, the app's own cloak, the closed Start menu. A hidden space's windows are cloaked by `spaces` and still listed.
pub fn cloaked_by_other(cloaked: bool, on_a_space: bool) -> bool {
    cloaked && !on_a_space
}

/// The windows `Alt+Tab` lists (minimized ones too; the Mission view drops them).
pub fn listed(f: WindowFacts) -> bool {
    f.visible
        && f.root
        && !f.own
        && !f.empty
        && (!f.no_activate || f.app_window)
        && !f.cloaked_by_other
        && !f.shell
        && (f.app_window || (!f.tool && !f.owned))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::layout::ScreenId;

    const AREA: Rect = Rect {
        left: 48,
        top: 80,
        right: 1872,
        bottom: 1032,
    };

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }
    fn width(a: Rect) -> i32 {
        a.right - a.left
    }
    fn height(a: Rect) -> i32 {
        a.bottom - a.top
    }
    fn centre(a: Rect) -> (i32, i32) {
        ((a.left + a.right) / 2, (a.top + a.bottom) / 2)
    }
    fn inside(a: Rect, area: Rect) -> bool {
        a.left >= area.left && a.top >= area.top && a.right <= area.right && a.bottom <= area.bottom
    }
    fn apart(a: Rect, b: Rect, gap: i32) -> bool {
        a.right + gap <= b.left
            || b.right + gap <= a.left
            || a.bottom + gap <= b.top
            || b.bottom + gap <= a.top
    }
    /// `n` frames of mixed sizes over a 1920x1080 monitor.
    fn sample(n: usize) -> Vec<Rect> {
        const SIZES: [(i32, i32); 7] = [
            (800, 600),
            (1200, 800),
            (500, 400),
            (1000, 700),
            (640, 480),
            (1400, 900),
            (300, 300),
        ];
        (0..n)
            .map(|i| {
                let (w, h) = SIZES[i % SIZES.len()];
                let left = (i as i32 * 263) % (1920 - w);
                let top = (i as i32 * 177) % (1080 - h);
                r(left, top, left + w, top + h)
            })
            .collect()
    }
    pub(crate) fn normal(id: u64) -> SpaceView {
        SpaceView {
            id: SpaceId(id),
            kind: Kind::Normal,
            windows: Vec::new(),
            seen: Vec::new(),
        }
    }
    pub(crate) fn full(id: u64, hwnd: isize, app: &str) -> SpaceView {
        let window = WindowView {
            hwnd,
            frame: r(0, 0, 100, 100),
            title: String::new(),
            app: app.into(),
            exe: format!("{app}.exe"),
            minimized: false,
        };
        SpaceView {
            id: SpaceId(id),
            kind: Kind::FullScreen(hwnd),
            windows: vec![window],
            seen: Vec::new(),
        }
    }

    #[test]
    fn spread_never_overlaps_and_stays_inside() {
        for n in 1..=30 {
            let out = spread(AREA, &sample(n), 24);
            assert_eq!(out.len(), n);
            for (i, a) in out.iter().enumerate() {
                assert!(inside(*a, AREA), "n={n} {a:?}");
                for b in &out[i + 1..] {
                    assert!(apart(*a, *b, 24), "n={n} {a:?} {b:?}");
                }
            }
        }
    }

    #[test]
    fn spread_uses_one_scale_never_above_one() {
        let frames = sample(7);
        let out = spread(AREA, &frames, 24);
        let s = width(out[0]) as f64 / width(frames[0]) as f64;
        assert!(s <= 1.0);
        for (o, f) in out.iter().zip(&frames) {
            assert!((width(*o) as f64 - width(*f) as f64 * s).abs() <= 1.0);
            assert!((height(*o) as f64 - height(*f) as f64 * s).abs() <= 1.0);
        }
    }

    #[test]
    fn spread_keeps_a_small_window_at_real_size_centred() {
        let out = spread(AREA, &[r(100, 100, 500, 400)], 24);
        assert_eq!((width(out[0]), height(out[0])), (400, 300));
        assert_eq!(centre(out[0]), centre(AREA));
    }

    #[test]
    fn spread_keeps_rough_place() {
        let out = spread(AREA, &[r(1200, 600, 1800, 1000), r(0, 0, 600, 400)], 24);
        assert!(out[1].left < out[0].left);
    }

    #[test]
    fn spread_on_the_left_screen() {
        let left = Rect {
            left: -1024 + 48,
            top: 80,
            right: -48,
            bottom: 690,
        };
        for o in spread(left, &sample(5), 24) {
            assert!(inside(o, left));
        }
    }

    #[test]
    fn labels_follow_the_mac() {
        assert_eq!(space_labels(&[normal(0)]), ["Desktop"]);
        assert_eq!(
            space_labels(&[normal(0), full(1, 9, "Notepad")]),
            ["Desktop", "Notepad"]
        );
        assert_eq!(
            space_labels(&[normal(0), normal(1)]),
            ["Desktop 1", "Desktop 2"]
        );
        assert_eq!(
            space_labels(&[normal(0), full(1, 9, "Notepad"), normal(2)]),
            ["Desktop 1", "Notepad", "Desktop 2"]
        );
    }

    #[test]
    fn bar_collapsed_expanded_and_full() {
        let work = r(0, 0, 1920, 1032);
        let monitor = r(0, 0, 1920, 1080);
        let c = bar(work, monitor, 2, false, 1.0);
        assert_eq!(c.strip.bottom - c.strip.top, 32);
        assert!(c.plus.is_none());
        let e = bar(work, monitor, 2, true, 1.0);
        let p = e.previews[0];
        assert_eq!(height(p), (1032.0_f32 * PREVIEW_SHARE).round() as i32);
        assert!((width(p) as f32 / height(p) as f32 - 1920.0 / 1080.0).abs() < 0.02);
        assert!(e.plus.unwrap().left > e.previews[1].right);
        assert!(bar(work, monitor, 16, true, 1.0).plus.is_none());
        let many = bar(work, monitor, 15, true, 1.0);
        assert!(many.plus.unwrap().right <= work.right); // previews shrink to fit
        assert_eq!(bar(work, monitor, 1, false, 1.5).strip.bottom, 48);
    }

    #[test]
    fn collapsed_labels_shrink_to_fit() {
        for work in [r(0, 0, 1024, 720), r(-1024, 0, 0, 720)] {
            let monitor = Rect {
                bottom: 768,
                ..work
            };
            let c = bar(work, monitor, MAX_SPACES, false, 1.0);
            assert_eq!(c.labels.len(), MAX_SPACES);
            for (i, a) in c.labels.iter().enumerate() {
                assert!(inside(*a, work), "{a:?} outside {work:?}");
                assert!(width(*a) > 0);
                for b in &c.labels[i + 1..] {
                    assert!(apart(*a, *b, 0), "{a:?} overlaps {b:?}");
                }
            }
            // A few keep their full width.
            let few = bar(work, monitor, 2, false, 1.0);
            assert_eq!(width(few.labels[0]), LABEL_WIDTH_DIP);
        }
    }

    #[test]
    fn mini_scales_a_frame_into_its_preview() {
        assert_eq!(
            mini(r(0, 0, 960, 540), r(0, 0, 1920, 1080), r(100, 10, 292, 118)),
            r(100, 10, 196, 64)
        );
    }

    #[test]
    fn tiles_sit_in_a_bottom_row_and_fit() {
        let area = r(0, 100, 1024, 700);
        let (above, three) = tiles(area, 3, 1.0);
        assert_eq!(three.len(), 3);
        for (i, t) in three.iter().enumerate() {
            assert_eq!((width(*t), height(*t)), (TILE_W_DIP, TILE_H_DIP));
            assert_eq!(t.top, three[0].top);
            assert_eq!(t.bottom, area.bottom);
            assert!(inside(*t, area), "{t:?}");
            if let Some(next) = three.get(i + 1) {
                assert_eq!(next.left - t.right, GAP_DIP);
            }
        }
        // Centred.
        assert_eq!(three[0].left - area.left, area.right - three[2].right);
        assert!(above.bottom <= three[0].top - GAP_DIP);
        assert_eq!((above.left, above.top, above.right), (0, 100, 1024));
        let (above, many) = tiles(area, 40, 1.0);
        assert_eq!(many.len(), 40);
        for (i, t) in many.iter().enumerate() {
            assert!(inside(*t, area), "{t:?}");
            assert!(width(*t) > 0 && width(*t) < TILE_W_DIP);
            assert_eq!(t.top, many[0].top);
            for u in &many[i + 1..] {
                assert!(apart(*t, *u, 1), "{t:?} {u:?}");
            }
        }
        assert!(above.bottom < many[0].top);
        // At 1.5 they are half as big again.
        let (_, big) = tiles(area, 1, 1.5);
        assert_eq!((width(big[0]), height(big[0])), (240, 60));
        assert_eq!(tiles(area, 0, 1.0), (area, Vec::new()));
        // An area lower than a tile: the tiles fill it, and none is left above.
        let low = r(0, 100, 1024, 130);
        let (above, short) = tiles(low, 2, 1.0);
        for t in &short {
            assert!(inside(*t, low), "{t:?}");
            assert_eq!(height(*t), 30);
        }
        assert_eq!(above.bottom, low.top);
    }

    #[test]
    fn app_after_follows_the_front_windows_and_skips_full_screen() {
        let w = |exe: &str, full: bool| (exe.to_owned(), full);
        let windows = [
            w("a.exe", false),
            w("b.exe", false),
            w("a.exe", false),
            w("f.exe", true),
            w("c.exe", false),
            w("", false),
        ];
        let after = |current: &str, back: bool| app_after(&windows, current, back);
        assert_eq!(after("a.exe", false).as_deref(), Some("b.exe"));
        assert_eq!(after("b.exe", false).as_deref(), Some("c.exe"));
        // It wraps, and Shift+Tab goes back.
        assert_eq!(after("c.exe", false).as_deref(), Some("a.exe"));
        assert_eq!(after("a.exe", true).as_deref(), Some("c.exe"));
        // An app gone from the list starts again from the front (or the back).
        assert_eq!(after("gone.exe", false).as_deref(), Some("a.exe"));
        assert_eq!(after("gone.exe", true).as_deref(), Some("c.exe"));
        // A full-screen window does not hide an app that has others.
        let mixed = [w("a.exe", false), w("f.exe", true), w("f.exe", false)];
        assert_eq!(app_after(&mixed, "a.exe", false).as_deref(), Some("f.exe"));
        // Alone, there is no other app.
        assert_eq!(app_after(&[w("a.exe", false)], "a.exe", false), None);
        assert_eq!(app_after(&[], "a.exe", false), None);
    }

    #[test]
    fn listed_like_alt_tab() {
        let base = WindowFacts {
            visible: true,
            root: true,
            own: false,
            empty: false,
            tool: false,
            app_window: false,
            owned: false,
            no_activate: false,
            cloaked_by_other: false,
            shell: false,
        };
        assert!(listed(base));
        assert!(listed(WindowFacts {
            tool: true,
            app_window: true,
            ..base
        }));
        assert!(listed(WindowFacts {
            owned: true,
            app_window: true,
            ..base
        }));
        assert!(listed(WindowFacts {
            no_activate: true,
            app_window: true,
            ..base
        }));
        for f in [
            WindowFacts {
                visible: false,
                ..base
            },
            WindowFacts {
                root: false,
                ..base
            },
            WindowFacts { own: true, ..base },
            WindowFacts {
                empty: true,
                ..base
            },
            WindowFacts { tool: true, ..base },
            WindowFacts {
                owned: true,
                ..base
            },
            WindowFacts {
                no_activate: true,
                ..base
            },
            WindowFacts {
                cloaked_by_other: true,
                ..base
            },
            WindowFacts {
                shell: true,
                ..base
            },
            WindowFacts {
                shell: true,
                app_window: true,
                ..base
            },
        ] {
            assert!(!listed(f), "{f:?}");
        }
    }

    #[test]
    fn a_window_on_a_hidden_space_is_listed() {
        // wingspan's spaces cloak a hidden space's windows: still Alt+Tab's, so still the overview's.
        assert!(!cloaked_by_other(true, true));
        // Another desktop's, an app's own cloak, the closed Start menu: nobody's to list.
        assert!(cloaked_by_other(true, false));
        assert!(!cloaked_by_other(false, false));
        assert!(!cloaked_by_other(false, true));
    }

    #[test]
    fn the_shells_own_windows_are_not_listed() {
        for class in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            // Start and search: `spaces` never tracks a top-level core window either.
            "Windows.UI.Core.CoreWindow",
            // A taskbar button's preview, the size of its whole screen.
            "XamlExplorerHostIslandWindow",
        ] {
            assert!(shell_class(class), "{class}");
        }
        for class in ["ApplicationFrameWindow", "Notepad", "CabinetWClass", ""] {
            assert!(!shell_class(class), "{class}");
        }
    }

    fn seen(hwnd: isize) -> WindowView {
        WindowView {
            hwnd,
            frame: r(0, 0, 100, 100),
            title: format!("w{hwnd}"),
            app: "App".into(),
            exe: "c:\\app.exe".into(),
            minimized: false,
        }
    }

    fn screen() -> Screen {
        let b = |left, top, right, bottom| Bounds {
            left,
            top,
            right,
            bottom,
        };
        Screen {
            id: ScreenId("\\\\.\\DISPLAY1".into()),
            monitor: b(0, 0, 1920, 1080),
            work: b(0, 0, 1920, 1040),
        }
    }

    fn space(id: u64, kind: Kind, windows: &[isize]) -> Space {
        Space {
            id: SpaceId(id),
            kind,
            windows: windows.to_vec(),
        }
    }

    #[test]
    fn a_screen_maps_to_its_view_space_by_space() {
        let spaces = [
            space(1, Kind::Normal, &[11, 12]),
            space(7, Kind::FullScreen(70), &[70]),
            space(3, Kind::Normal, &[]),
        ];
        let all = |h| Some(seen(h));
        let view = screen_view(&screen(), &spaces, Some(SpaceId(7)), 1.5, |_| 0, None, all);
        assert_eq!(view.device, "\\\\.\\DISPLAY1");
        assert_eq!(view.monitor, r(0, 0, 1920, 1080));
        assert_eq!(view.work, r(0, 0, 1920, 1040));
        assert_eq!(view.scale, 1.5);
        // M8's ids are the views' ids, in M8's order; the shown one found by its id.
        let ids: Vec<SpaceId> = view.spaces.iter().map(|s| s.id).collect();
        assert_eq!(ids, [SpaceId(1), SpaceId(7), SpaceId(3)]);
        let kinds: Vec<Kind> = view.spaces.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [Kind::Normal, Kind::FullScreen(70), Kind::Normal]);
        assert_eq!(view.shown, 1);
        // None shown, or one gone meanwhile: the first.
        let none = screen_view(&screen(), &spaces, None, 1.0, |_| 0, None, all);
        assert_eq!(none.shown, 0);
        let gone = screen_view(&screen(), &spaces, Some(SpaceId(9)), 1.0, |_| 0, None, all);
        assert_eq!(gone.shown, 0);
    }

    #[test]
    fn a_spaces_windows_go_front_to_back_and_only_those_kept() {
        let spaces = [
            space(1, Kind::Normal, &[11, 12, 13, 14]),
            // A guest that went full screen there, and an owned dialog.
            space(2, Kind::FullScreen(20), &[20, 21, 22]),
        ];
        let z = [14, 22, 12, 20, 11, 21];
        let place = |h: isize| z.iter().position(|&x| x == h).unwrap_or(usize::MAX);
        // 13 and 22 are not Alt+Tab's (owned dialogs, say).
        let keep = |h: isize| (h != 13 && h != 22).then(|| seen(h));
        let view = screen_view(&screen(), &spaces, Some(SpaceId(1)), 1.0, place, None, keep);
        let hwnds =
            |i: usize| -> Vec<isize> { view.spaces[i].windows.iter().map(|w| w.hwnd).collect() };
        assert_eq!(hwnds(0), [14, 12, 11]);
        // A full-screen space keeps every window it holds: they are cards when it is shown.
        assert_eq!(hwnds(1), [20, 21]);
    }

    #[test]
    fn app_windows_knows_what_else_the_space_shows() {
        let spaces = [space(1, Kind::Normal, &[11, 12, 13])];
        let view = |h: isize| {
            let mut w = seen(h);
            w.exe = if h == 12 { "other" } else { "app" }.to_owned();
            w.minimized = h == 13;
            Some(w)
        };
        let shown = Some(SpaceId(1));
        let of = |app| screen_view(&screen(), &spaces, shown, 1.0, |h| h as usize, app, view);
        for (app, want) in [(Some("app"), vec![11, 13]), (None, vec![11, 12, 13])] {
            let screen = of(app);
            let space = &screen.spaces[0];
            let hwnds: Vec<isize> = space.windows.iter().map(|w| w.hwnd).collect();
            assert_eq!(hwnds, want);
            let shows: Vec<isize> = space.seen.iter().map(|w| w.0).collect();
            assert_eq!(shows, [11, 12]);
        }
    }
}
