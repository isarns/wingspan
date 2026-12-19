//! Mission Control's layout (spec M10): where windows, space previews and the bar go; pure.

use crate::layout::{Kind, SpaceId};
use crate::motion::Rect;

pub const MAX_SPACES: usize = 16;
pub const GAP_DIP: i32 = 24;
pub const MARGIN_DIP: i32 = 48;
pub const STRIP_DIP: i32 = 32;
pub const LABEL_DIP: i32 = 22;
pub const PLUS_DIP: i32 = 40;
/// A preview's height as a share of the work area's height.
pub const PREVIEW_SHARE: f32 = 0.12;
/// A collapsed label's width (a click target).
const LABEL_WIDTH_DIP: i32 = 96;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowView {
    pub hwnd: isize,
    /// The extended frame bounds.
    pub frame: Rect,
    pub title: String,
    /// The app's label (`desktops::app_name`).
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
    pub windows: Vec<WindowView>,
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

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub generation: u64,
    pub screens: Vec<ScreenView>,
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
                .map_or_else(|| "Full Screen".to_string(), |w| w.app.clone()),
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

/// The same size (each side shrunk to fit), its centre at the same relative place in `to_work`.
pub fn land_on(frame: Rect, from_work: Rect, to_work: Rect) -> Rect {
    let place = |lo: i32, hi: i32, from_lo: i32, from_size: i32, to_lo: i32, to_size: i32| {
        let size = (hi - lo).min(to_size);
        let share = f64::from(lo + hi) / 2.0 - f64::from(from_lo);
        let share = share / f64::from(from_size.max(1));
        let start =
            (f64::from(to_lo) + share * f64::from(to_size) - f64::from(size) / 2.0).round() as i32;
        let start = start.min(to_lo + to_size - size).max(to_lo);
        (start, start + size)
    };
    let (left, right) = place(
        frame.left,
        frame.right,
        from_work.left,
        width(from_work),
        to_work.left,
        width(to_work),
    );
    let (top, bottom) = place(
        frame.top,
        frame.bottom,
        from_work.top,
        height(from_work),
        to_work.top,
        height(to_work),
    );
    Rect {
        left,
        top,
        right,
        bottom,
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
    pub owned: bool,
    pub no_activate: bool,
    pub cloaked_by_other: bool,
    /// The shell's own: its desktop window, `Progman`, `WorkerW` or a taskbar.
    pub shell: bool,
}

/// The windows `Alt+Tab` lists (minimized ones too; the Mission view drops them).
pub fn listed(f: WindowFacts) -> bool {
    f.visible
        && f.root
        && !f.own
        && !f.empty
        && !f.no_activate
        && !f.cloaked_by_other
        && !f.shell
        && (f.app_window || (!f.tool && !f.owned))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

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
        }
    }
    pub(crate) fn full(id: u64, hwnd: isize, app: &str) -> SpaceView {
        let window = WindowView {
            hwnd,
            frame: r(0, 0, 100, 100),
            title: String::new(),
            app: app.into(),
            exe: String::new(),
            minimized: false,
        };
        SpaceView {
            id: SpaceId(id),
            kind: Kind::FullScreen(hwnd),
            windows: vec![window],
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
    fn mini_and_land_on() {
        assert_eq!(
            mini(r(0, 0, 960, 540), r(0, 0, 1920, 1080), r(100, 10, 292, 118)),
            r(100, 10, 196, 64)
        );
        // From DISPLAY1 to DISPLAY2 (left): same relative place; a too-big window shrinks to fit.
        assert_eq!(
            land_on(
                r(100, 100, 500, 400),
                r(0, 0, 1024, 720),
                r(-1024, 0, 0, 720)
            ),
            r(-924, 100, -524, 400)
        );
        assert_eq!(
            land_on(r(0, 0, 2000, 900), r(0, 0, 2560, 1400), r(-1024, 0, 0, 720)),
            r(-1024, 0, 0, 720)
        );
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
}
