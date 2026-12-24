//! Mission Control's state machine (spec M10): input and snapshots in, asks out; pure.

use std::cmp::Ordering;
use std::collections::VecDeque;

use crate::arrange::{
    self, Bar, GAP_DIP, STRIP_DIP, ScreenView, Snapshot, SpaceView, WindowView, mini, spread,
    windows_area,
};
use crate::layout::{Hwnd, Kind, ScreenId, SpaceId};
use crate::motion::{Rect, ease, lerp_rect};

/// How far the pointer moves from a press before it drags (Windows' default `SM_CXDRAG`).
pub const DRAG_PX: i32 = 4;
/// How long the pointer rests on a desktop's preview before its close button shows.
pub const CLOSE_AFTER_MS: u32 = 500;
/// How long a dropped preview waits for its reorder to show before it goes back to its slot.
pub const DROP_WAIT_MS: u32 = 1000;
/// A close button's side.
pub const CLOSE_DIP: i32 = 18;
/// The hovered card's title pill: its height, and its gap below the card (clear of the ring).
pub const PILL_DIP: i32 = 24;
const PILL_GAP_DIP: i32 = 10;
/// The overview's motion: open, close and every new layout.
pub const ANIM_MS: u32 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Mission,
    AppWindows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Esc,
    Space,
    Return,
    Left,
    Right,
    Up,
    Down,
    Tab,
    BackTab,
    Alt(bool),
}

/// The keys the overview reads, from a key event: an auto-repeat of `Esc`, `Space`, `Return` or `Alt` is dropped, and only `Alt`'s up counts.
pub fn key_of(vk: u16, up: bool, repeat: bool, shift: bool) -> Option<Key> {
    // Alt as the hook sees it (left, right) and as a window does.
    let alt = matches!(vk, 0x12 | 0xA4 | 0xA5);
    if up {
        return alt.then_some(Key::Alt(false));
    }
    let once = |k| (!repeat).then_some(k);
    match vk {
        _ if alt => once(Key::Alt(true)),
        0x1B => once(Key::Esc),
        0x20 => once(Key::Space),
        0x0D => once(Key::Return),
        0x25 => Some(Key::Left),
        0x27 => Some(Key::Right),
        0x26 => Some(Key::Up),
        0x28 => Some(Key::Down),
        0x09 => Some(if shift { Key::BackTab } else { Key::Tab }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Move(i32, i32),
    Press(i32, i32),
    Release(i32, i32),
    Key(Key),
    Tick(u32),
    Snapshot(Snapshot),
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Show {
        screen: usize,
        space: usize,
    },
    Activate {
        hwnd: isize,
        screen: usize,
        space: usize,
    },
    Restore {
        hwnd: isize,
    },
    MoveWindow {
        hwnd: isize,
        screen: usize,
        space: usize,
    },
    NewSpace {
        screen: usize,
        with: Option<isize>,
    },
    RemoveSpace {
        screen: usize,
        space: usize,
    },
    Reorder {
        screen: usize,
        from: usize,
        to: usize,
    },
    LeaveFullScreen {
        hwnd: isize,
    },
    NextApp {
        back: bool,
    },
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Card { screen: usize, hwnd: isize },
    Preview { screen: usize, space: usize },
    CloseButton { screen: usize, space: usize },
    Plus { screen: usize },
    Strip { screen: usize },
    Tile { screen: usize, hwnd: isize },
    Wallpaper { screen: usize },
}

/// One screen's overview: what `hit` reads and the chrome draws.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenLayout {
    /// The Spaces bar; none in App windows.
    pub bar: Option<Bar>,
    /// Where the cards are spread.
    pub area: Rect,
    /// The laid-out windows, in the snapshot's (z) order.
    pub cards: Vec<(isize, Rect)>,
    /// One list per bar preview, back to front ([`minis`]), filled only while the bar is expanded.
    pub minis: Vec<Vec<Mini>>,
    pub tiles: Vec<(isize, Rect)>,
    /// What its overview covers ([`ScreenView::covered`]).
    pub covered: Rect,
    /// DPI / 96.
    pub scale: f32,
}

/// What a bar preview's live thumbnail shows: the desktop (the shell's window) or a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Desktop,
    Window(isize),
}

/// A live thumbnail in a bar preview: the part `from` (virtual-screen pixels) of `of`, drawn at `at`, in the preview of `space`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mini {
    pub space: SpaceId,
    pub of: Source,
    pub from: Rect,
    pub at: Rect,
}

/// What a screen's `overview: bar` line says ([`bar_text`]).
#[derive(Debug, Clone, PartialEq)]
pub struct BarLine {
    pub expanded: bool,
    pub shown: usize,
    pub labels: Vec<String>,
    pub ids: Vec<SpaceId>,
    /// The collapsed bar's are its labels.
    pub previews: Vec<Rect>,
    pub plus: Option<Rect>,
    /// Per space, the windows it holds.
    pub windows: Vec<Vec<isize>>,
}

/// What a screen's chrome draws, in virtual-screen pixels.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    /// Each space's name where its label goes, and whether its screen shows it.
    pub labels: Vec<(Rect, String, bool)>,
    pub plus: Option<Rect>,
    /// The expanded bar's shown preview, framed in the accent colour.
    pub border: Option<Rect>,
    /// Each shown close button's box, and whether it leaves full screen (else it removes a desktop).
    pub close: Vec<(Rect, bool)>,
    /// The hovered card where it shows, ringed in the accent colour.
    pub ring: Option<Rect>,
    /// Its title, in a pill centred in this band under it ([`title_band`]).
    pub title: Option<(Rect, String)>,
    /// App windows: each minimized window's tile and its title.
    pub tiles: Vec<(Rect, String)>,
}

/// What a screen's cards window shows besides its resting cards, each list back to front.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stack {
    /// Windows whose resting card hides: dragged, enlarged, or just dropped elsewhere.
    pub hidden: Vec<isize>,
    /// The bar previews' thumbnails, but a dragged preview's.
    pub minis: Vec<Mini>,
    /// A dragged preview's thumbnails, where the pointer has them; above the other previews.
    pub top: Vec<Mini>,
    /// Cards above everything: the enlarged one, then the dragged one while the pointer is on this screen.
    pub lifted: Vec<(isize, Rect)>,
}

/// A shown close button: its space by index and id, whether it leaves full screen, and its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Button {
    pub space: usize,
    pub id: SpaceId,
    pub exit: bool,
    pub at: Rect,
}

/// One call an ask makes of `spaces`, by screen device and space id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// Nothing if the screen shows it already.
    Show {
        screen: ScreenId,
        space: SpaceId,
    },
    MoveWindow {
        hwnd: Hwnd,
        screen: ScreenId,
        space: SpaceId,
    },
    /// Then `with` moves into it.
    NewSpace {
        screen: ScreenId,
        with: Option<Hwnd>,
    },
    RemoveSpace {
        screen: ScreenId,
        space: SpaceId,
        to: SpaceId,
    },
    MoveSpace {
        screen: ScreenId,
        space: SpaceId,
        to: usize,
    },
    LeaveFullScreen {
        hwnd: Hwnd,
    },
}

/// The pointer's button: up, pressed (it may still click), or dragging a card or a preview.
#[derive(Debug, Clone, Copy)]
enum Press {
    Up,
    Down {
        at: (i32, i32),
        on: Option<Target>,
    },
    Card {
        screen: usize,
        hwnd: isize,
        at: (i32, i32),
        grab: Rect,
    },
    Preview {
        screen: usize,
        space: usize,
        at: (i32, i32),
    },
}

/// The space whose preview the pointer rests on; `since` is the first tick after it got there.
#[derive(Debug, Clone, Copy)]
struct Rest {
    screen: usize,
    id: SpaceId,
    since: Option<u32>,
}

pub struct Overview {
    mode: Mode,
    snapshot: Snapshot,
    layouts: Vec<ScreenLayout>,
    expanded: Vec<bool>,
    pointer: Option<(i32, i32)>,
    hover: Option<Target>,
    press: Press,
    rest: Option<Rest>,
    now: u32,
    alt: bool,
    closes: Vec<(usize, usize)>,
    /// `(screen, space id)` whose close button was clicked: inert till the next snapshot.
    spent: Vec<(usize, SpaceId)>,
    enlarged: Option<isize>,
    selected: Option<isize>,
    /// The window a drop asked to move away: its card stays hidden till the next snapshot.
    leaving: Option<isize>,
    /// A preview dropped to reorder, and when: it stays where it was let go till its screen's spaces change order.
    dropped: Option<((usize, usize, i32), u32)>,
}

impl Overview {
    pub fn open(mode: Mode, snapshot: Snapshot) -> Overview {
        let layouts = snapshot.screens.iter().map(|s| lay_out(mode, s, false));
        Overview {
            mode,
            layouts: layouts.collect(),
            expanded: vec![false; snapshot.screens.len()],
            snapshot,
            pointer: None,
            hover: None,
            press: Press::Up,
            rest: None,
            now: 0,
            alt: false,
            closes: Vec::new(),
            spent: Vec::new(),
            enlarged: None,
            selected: None,
            leaving: None,
            dropped: None,
        }
    }

    pub fn step(&mut self, input: Input) -> Vec<Ask> {
        let asks = match input {
            Input::Move(x, y) => {
                self.point(x, y);
                self.drag_from(x, y);
                Vec::new()
            }
            Input::Press(x, y) => {
                self.point(x, y);
                self.press = Press::Down {
                    at: (x, y),
                    on: self.hover,
                };
                Vec::new()
            }
            Input::Release(x, y) => {
                self.point(x, y);
                self.release(x, y)
            }
            Input::Key(key) => self.key(key),
            Input::Tick(ms) => {
                self.now = ms;
                // A reorder refused, or long in coming: the preview goes back to its slot.
                if self
                    .dropped
                    .is_some_and(|d| ms.saturating_sub(d.1) >= DROP_WAIT_MS)
                {
                    self.dropped = None;
                }
                if let Some(rest) = &mut self.rest {
                    rest.since.get_or_insert(ms);
                }
                Vec::new()
            }
            Input::Snapshot(snapshot) => {
                self.reload(snapshot);
                Vec::new()
            }
            Input::Lost => vec![Ask::Close],
        };
        self.settle();
        asks
    }

    pub fn layouts(&self) -> &[ScreenLayout] {
        &self.layouts
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn hover(&self) -> Option<Target> {
        self.hover
    }

    /// The dragged card where the pointer has it.
    pub fn dragged(&self) -> Option<(isize, Rect)> {
        let (Press::Card { hwnd, at, grab, .. }, Some((x, y))) = (self.press, self.pointer) else {
            return None;
        };
        let (dx, dy) = (x - at.0, y - at.1);
        let moved = Rect {
            left: grab.left + dx,
            top: grab.top + dy,
            right: grab.right + dx,
            bottom: grab.bottom + dy,
        };
        Some((hwnd, moved))
    }

    /// The window `Space` enlarged (Quick Look), and where it shows.
    pub fn enlarged(&self) -> Option<(isize, Rect)> {
        let hwnd = self.enlarged?;
        let (layout, card) = self
            .layouts
            .iter()
            .find_map(|l| Some((l, l.cards.iter().find(|c| c.0 == hwnd)?.1)))?;
        let frame = self.window(hwnd)?.frame;
        Some((hwnd, quick_look(frame, card, layout.area)))
    }

    /// The preview being dragged: its screen and index, and how far it follows the pointer sideways, kept within the row.
    pub fn dragged_preview(&self) -> Option<(usize, usize, i32)> {
        let (Press::Preview { screen, space, at }, Some((x, _))) = (self.press, self.pointer)
        else {
            return None;
        };
        let bar = self.layouts.get(screen)?.bar.as_ref()?;
        let preview = *bar.previews.get(space)?;
        let left = bar.previews.iter().map(|p| p.left).min()?;
        let right = bar.previews.iter().map(|p| p.right).max()?;
        let dx = (x - at.0)
            .max(left - preview.left)
            .min(right - preview.right);
        Some((screen, space, dx))
    }

    /// The dragged preview, else one dropped to reorder and not yet in the snapshot.
    fn moved_preview(&self) -> Option<(usize, usize, i32)> {
        self.dragged_preview().or(self.dropped.map(|d| d.0))
    }

    /// The card under the pointer, by screen; none during a drag.
    pub fn hovered_card(&self) -> Option<(usize, isize)> {
        match self.hover {
            Some(Target::Card { screen, hwnd }) if !self.dragging() => Some((screen, hwnd)),
            _ => None,
        }
    }

    /// The snapshot's view of a window.
    pub fn window(&self, hwnd: isize) -> Option<&WindowView> {
        let spaces = self.snapshot.screens.iter().flat_map(|s| &s.spaces);
        let mut windows = spaces.flat_map(|s| &s.windows);
        windows.find(|w| w.hwnd == hwnd)
    }

    /// The windows seen on the screen while it shows `space` (none: the shown one), front to back, each at its frame.
    pub fn seen_on(&self, screen: usize, space: Option<usize>) -> Vec<(isize, Rect)> {
        let view = self.snapshot.screens.get(screen);
        let space = view.and_then(|v| v.spaces.get(space.unwrap_or(v.shown)));
        space.map(|s| s.seen.clone()).unwrap_or_default()
    }

    /// From how far to the side `space`'s windows come in as Mission Control closes, the shown ones going the other way: a Mac slides to the space clicked in the bar. 0: no other space.
    pub fn slides_from(&self, screen: usize, space: Option<usize>) -> i32 {
        let view = self.snapshot.screens.get(screen);
        let (Some(view), Some(space)) = (view, space) else {
            return 0;
        };
        let width = view.monitor.right - view.monitor.left;
        match space.cmp(&view.shown) {
            _ if self.mode != Mode::Mission => 0,
            Ordering::Less => -width,
            Ordering::Equal => 0,
            Ordering::Greater => width,
        }
    }

    /// What the screen's cards window shows over its resting cards, and which of those hide.
    pub fn stack(&self, screen: usize) -> Stack {
        let Some(layout) = self.layouts.get(screen) else {
            return Stack::default();
        };
        let preview = self.moved_preview().filter(|d| d.0 == screen);
        let (mut minis, mut top) = (Vec::new(), Vec::new());
        for (j, list) in layout.minis.iter().enumerate() {
            match preview {
                Some((_, space, dx)) if space == j => top.extend(list.iter().map(|m| Mini {
                    at: shifted(m.at, dx),
                    ..*m
                })),
                _ => minis.extend_from_slice(list),
            }
        }
        let mine = |h: &isize| layout.cards.iter().any(|c| c.0 == *h);
        let enlarged = self.enlarged().filter(|e| mine(&e.0));
        let dragged = self.dragged();
        let hidden = [enlarged.map(|e| e.0), dragged.map(|d| d.0), self.leaving];
        let hidden = hidden.into_iter().flatten().filter(mine).collect();
        let here = self.pointer_screen() == Some(screen);
        let dragged = dragged.filter(|_| here);
        Stack {
            hidden,
            minis,
            top,
            lifted: enlarged.into_iter().chain(dragged).collect(),
        }
    }

    /// The `(screen, space)` previews whose close button shows.
    pub fn close_buttons(&self) -> &[(usize, usize)] {
        &self.closes
    }

    /// The screen's shown close buttons, each a `CLOSE_DIP` box on its preview's top-left corner.
    pub fn buttons(&self, screen: usize) -> Vec<Button> {
        let (Some(layout), Some(view)) =
            (self.layouts.get(screen), self.snapshot.screens.get(screen))
        else {
            return Vec::new();
        };
        let Some(bar) = &layout.bar else {
            return Vec::new();
        };
        let mine = self.closes.iter().filter(|c| c.0 == screen);
        mine.filter_map(|&(_, j)| {
            let space = view.spaces.get(j)?;
            Some(Button {
                space: j,
                id: space.id,
                exit: space.kind != Kind::Normal,
                at: close_rect(*bar.previews.get(j)?, layout.scale),
            })
        })
        .collect()
    }

    pub fn selected(&self) -> Option<isize> {
        self.selected
    }

    /// Each screen's shown space and all its spaces: once it changes, a screen reader hears [`spoken`](Overview::spoken) again.
    pub fn view(&self) -> Vec<(usize, Vec<SpaceId>)> {
        let screens = self.snapshot.screens.iter();
        screens
            .map(|s| (s.shown, s.spaces.iter().map(|x| x.id).collect()))
            .collect()
    }

    /// A window as a screen reader says it: its title, else its app.
    pub fn name(&self, hwnd: isize) -> &str {
        self.window(hwnd)
            .map_or("", |w| if w.title.is_empty() { &w.app } else { &w.title })
    }

    /// What is on every screen, for a screen reader.
    pub fn spoken(&self) -> String {
        let names = |of: &[(isize, Rect)]| {
            let names: Vec<&str> = of.iter().map(|w| self.name(w.0)).collect();
            names.join(", ")
        };
        let mut said = vec![match self.mode {
            Mode::Mission => "Mission Control".to_owned(),
            Mode::AppWindows => "App Exposé".to_owned(),
        }];
        let screens = self.layouts.iter().zip(&self.snapshot.screens);
        for (i, (layout, view)) in screens.enumerate() {
            if self.layouts.len() > 1 {
                said.push(format!("Screen {}", i + 1));
            }
            if layout.bar.is_some() {
                let spaces = arrange::space_labels(&view.spaces);
                if let Some(shown) = spaces.get(view.shown) {
                    said.push(format!("{shown} is shown"));
                }
                said.push(format!("Spaces: {}", spaces.join(", ")));
            }
            said.push(if layout.cards.is_empty() {
                "No windows".to_owned()
            } else {
                format!("Windows: {}", names(&layout.cards))
            });
            if !layout.tiles.is_empty() {
                said.push(format!("Minimized: {}", names(&layout.tiles)));
            }
        }
        said.join(". ")
    }

    pub fn expanded(&self, screen: usize) -> bool {
        self.expanded.get(screen).copied().unwrap_or(false)
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The screen's bar as its log line says it; none in App windows.
    pub fn bar_line(&self, screen: usize) -> Option<BarLine> {
        let bar = self.layouts.get(screen)?.bar.as_ref()?;
        let view = self.snapshot.screens.get(screen)?;
        Some(BarLine {
            expanded: self.expanded(screen),
            shown: view.shown,
            labels: arrange::logged_labels(&view.spaces),
            ids: view.spaces.iter().map(|s| s.id).collect(),
            previews: bar.previews.clone(),
            plus: bar.plus,
            windows: view
                .spaces
                .iter()
                .map(|s| s.windows.iter().map(|w| w.hwnd).collect())
                .collect(),
        })
    }

    /// What the screen's chrome draws: the labels, the shown one marked; expanded, the "+" and the shown preview's border; the hovered card's ring and title.
    pub fn scene(&self, screen: usize) -> Scene {
        let (Some(layout), Some(view)) =
            (self.layouts.get(screen), self.snapshot.screens.get(screen))
        else {
            return Scene::default();
        };
        let mut scene = Scene::default();
        if let Some(bar) = &layout.bar {
            // A dragged preview's label and border go with it.
            let dragged = self.moved_preview().filter(|d| d.0 == screen);
            let dx = |j: usize| dragged.filter(|d| d.1 == j).map_or(0, |d| d.2);
            let names = arrange::space_labels(&view.spaces);
            let labels = bar.labels.iter().zip(names).enumerate();
            scene.labels = labels
                .map(|(i, (&at, name))| (shifted(at, dx(i)), name, i == view.shown))
                .collect();
            scene.plus = bar.plus;
            let border = bar.previews.get(view.shown).copied();
            let border = border.map(|b| shifted(b, dx(view.shown)));
            scene.border = border.filter(|_| self.expanded(screen));
            let buttons = self.buttons(screen);
            scene.close = buttons.iter().map(|b| (b.at, b.exit)).collect();
        }
        // The hovered card, wherever it is; else the arrows' pick.
        let ringed = match self.hovered_card() {
            Some((s, hwnd)) => (s == screen).then_some(hwnd),
            None => self.selected.filter(|_| !self.dragging()),
        };
        let shown = ringed.and_then(|hwnd| match self.enlarged() {
            Some((h, at)) if h == hwnd => Some((hwnd, at)),
            _ => Some((hwnd, self.card(screen, hwnd)?)),
        });
        if let Some((hwnd, at)) = shown {
            scene.ring = Some(at);
            let title = self.window(hwnd).map(|w| w.title.clone());
            let title = title.filter(|t| !t.is_empty());
            scene.title = title.map(|t| (title_band(at, layout.covered, layout.scale), t));
        }
        scene.tiles = layout
            .tiles
            .iter()
            .map(|&(hwnd, at)| {
                let w = self.window(hwnd);
                let title = w.map(|w| w.title.as_str()).filter(|t| !t.is_empty());
                let name = title.or(w.map(|w| w.app.as_str())).unwrap_or_default();
                (at, name.to_owned())
            })
            .collect();
        scene
    }

    fn point(&mut self, x: i32, y: i32) {
        self.pointer = Some((x, y));
        self.settle();
    }

    /// A card or a preview follows the pointer.
    pub fn dragging(&self) -> bool {
        matches!(self.press, Press::Card { .. } | Press::Preview { .. })
    }

    /// The screen the pointer is on, else the nearest.
    fn pointer_screen(&self) -> Option<usize> {
        let (x, y) = self.pointer?;
        let off = |v: i32, lo: i32, hi: i32| i64::from((lo - v).max(v - (hi - 1)).max(0));
        let distance = |r: Rect| {
            let (dx, dy) = (off(x, r.left, r.right), off(y, r.top, r.bottom));
            dx * dx + dy * dy
        };
        let screens = self.layouts.iter().enumerate();
        screens
            .min_by_key(|(_, l)| distance(l.covered))
            .map(|(i, _)| i)
    }

    fn card(&self, screen: usize, hwnd: isize) -> Option<Rect> {
        let cards = &self.layouts.get(screen)?.cards;
        cards.iter().find(|c| c.0 == hwnd).map(|c| c.1)
    }

    fn space(&self, screen: usize, space: usize) -> Option<&SpaceView> {
        self.snapshot.screens.get(screen)?.spaces.get(space)
    }

    fn shown(&self, screen: usize) -> Option<usize> {
        self.snapshot.screens.get(screen).map(|s| s.shown)
    }

    /// A desktop a window may move to; a full-screen space would be Split View, which is dropped.
    fn normal(&self, screen: usize, space: usize) -> bool {
        self.space(screen, space)
            .is_some_and(|s| s.kind == Kind::Normal)
    }

    /// The window of the full-screen space its screen shows.
    fn full_screen_window(&self, screen: usize, hwnd: isize) -> bool {
        let space = self
            .shown(screen)
            .and_then(|space| self.space(screen, space));
        space.is_some_and(|s| s.kind == Kind::FullScreen(hwnd))
    }

    /// The id of the space a press on a preview or its close button, or a preview drag, is about.
    fn pressed_space(&self) -> Option<SpaceId> {
        let (screen, space) = match self.press {
            Press::Down {
                on: Some(Target::Preview { screen, space } | Target::CloseButton { screen, space }),
                ..
            }
            | Press::Preview { screen, space, .. } => (screen, space),
            _ => return None,
        };
        self.space(screen, space).map(|s| s.id)
    }

    /// Bars, hover and close buttons brought in line with the pointer and the press.
    fn settle(&mut self) {
        for i in 0..self.layouts.len() {
            let want = self.wants_bar(i);
            if want != self.expanded[i] {
                self.expanded[i] = want;
                self.layouts[i] = lay_out(self.mode, &self.snapshot.screens[i], want);
            }
        }
        self.hover = self.under_pointer();
        let resting = match self.hover {
            Some(Target::Preview { screen, space } | Target::CloseButton { screen, space }) => {
                self.space(screen, space).map(|s| (screen, s.id))
            }
            _ => None,
        };
        if resting != self.rest.map(|r| (r.screen, r.id)) {
            self.rest = resting.map(|(screen, id)| Rest {
                screen,
                id,
                since: None,
            });
        }
        self.closes = self.wanted_closes();
        self.hover = self.under_pointer();
    }

    fn under_pointer(&self) -> Option<Target> {
        let (x, y) = self.pointer?;
        hit(&self.layouts, &self.closes, x, y)
    }

    /// Out while the pointer is on it or a drag holds it; a card dragged near the top opens it.
    fn wants_bar(&self, i: usize) -> bool {
        let l = &self.layouts[i];
        let (Some(bar), Some((x, y))) = (&l.bar, self.pointer) else {
            return false;
        };
        let near_top = matches!(self.press, Press::Card { .. })
            && contains(l.covered, x, y)
            && y < l.covered.top + 2 * dip(STRIP_DIP, l.scale);
        contains(bar.strip, x, y) || near_top || (self.expanded[i] && self.dragging())
    }

    /// `Alt` shows every eligible button, a rest of `CLOSE_AFTER_MS` one; a drag shows none.
    fn wanted_closes(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        if self.dragging() {
            return out;
        }
        let rested = self
            .rest
            .filter(|r| {
                r.since
                    .is_some_and(|t| self.now.saturating_sub(t) >= CLOSE_AFTER_MS)
            })
            .map(|r| (r.screen, r.id));
        for (i, screen) in self.snapshot.screens.iter().enumerate() {
            if !self.expanded(i) {
                continue;
            }
            let desktops = screen.spaces.iter().filter(|s| s.kind == Kind::Normal);
            let desktops = desktops.count();
            for (j, space) in screen.spaces.iter().enumerate() {
                // Not the screen's last desktop; a full-screen space always gets its exit button.
                let eligible = space.kind != Kind::Normal || desktops > 1;
                let eligible = eligible && !self.spent.contains(&(i, space.id));
                if eligible && (self.alt || rested == Some((i, space.id))) {
                    out.push((i, j));
                }
            }
        }
        out
    }

    fn drag_from(&mut self, x: i32, y: i32) {
        let Press::Down { at, on } = self.press else {
            return;
        };
        if (x - at.0).abs() <= DRAG_PX && (y - at.1).abs() <= DRAG_PX {
            return;
        }
        // Past the drag distance a press no longer clicks.
        self.press = match on {
            // A full-screen window leaves its space only by leaving full screen.
            Some(Target::Card { screen, hwnd })
                if self.mode == Mode::Mission && !self.full_screen_window(screen, hwnd) =>
            {
                // A drag ends Quick Look.
                self.enlarged = None;
                let grab = self.card(screen, hwnd);
                grab.map_or(Press::Up, |grab| Press::Card {
                    screen,
                    hwnd,
                    at,
                    grab,
                })
            }
            Some(Target::Preview { screen, space }) => Press::Preview { screen, space, at },
            _ => Press::Up,
        };
    }

    fn release(&mut self, x: i32, y: i32) -> Vec<Ask> {
        // A drop over a close button lands on its preview.
        let on = hit(&self.layouts, &[], x, y);
        let preview = self.dragged_preview();
        match std::mem::replace(&mut self.press, Press::Up) {
            Press::Up => Vec::new(),
            Press::Down { on: pressed, .. } => {
                let asks = pressed.map(|t| self.click(t)).unwrap_or_default();
                if let Some(Target::CloseButton { screen, space }) = pressed {
                    self.spent
                        .extend(self.space(screen, space).map(|s| (screen, s.id)));
                    self.rest = None;
                }
                asks
            }
            Press::Card { screen, hwnd, .. } => {
                let asks = self.drop_card(screen, hwnd, on);
                if !asks.is_empty() {
                    self.leaving = Some(hwnd);
                }
                asks
            }
            Press::Preview { screen, space, .. } => match on {
                Some(Target::Preview {
                    screen: s,
                    space: to,
                }) if s == screen && to != space => {
                    self.dropped = preview.map(|p| (p, self.now));
                    vec![Ask::Reorder {
                        screen,
                        from: space,
                        to,
                    }]
                }
                _ => Vec::new(),
            },
        }
    }

    fn click(&self, target: Target) -> Vec<Ask> {
        match target {
            Target::Card { screen, hwnd } => self.activate(screen, hwnd),
            Target::Preview { screen, space } => {
                // A desktop whose removal was just asked does not open.
                let view = self.space(screen, space);
                let opens = view.is_some_and(|s| !self.spent.contains(&(screen, s.id)));
                let asks = opens.then_some([Ask::Show { screen, space }, Ask::Close]);
                asks.into_iter().flatten().collect()
            }
            Target::CloseButton { screen, space } if self.closes.contains(&(screen, space)) => {
                match self.space(screen, space).map(|s| &s.kind) {
                    Some(Kind::Normal) => vec![Ask::RemoveSpace { screen, space }],
                    Some(&Kind::FullScreen(hwnd)) => vec![Ask::LeaveFullScreen { hwnd }],
                    None => Vec::new(),
                }
            }
            Target::Plus { screen } => {
                let bar = self.layouts.get(screen).and_then(|l| l.bar.as_ref());
                let plus = bar.is_some_and(|b| b.plus.is_some());
                let ask = Ask::NewSpace { screen, with: None };
                plus.then_some(ask).into_iter().collect()
            }
            Target::Wallpaper { .. } => vec![Ask::Close],
            Target::Tile { hwnd, .. } => vec![Ask::Restore { hwnd }, Ask::Close],
            Target::Strip { .. } | Target::CloseButton { .. } => Vec::new(),
        }
    }

    /// Activates a laid-out window and closes; a window that is gone only closes.
    fn activate(&self, screen: usize, hwnd: isize) -> Vec<Ask> {
        let view = self.snapshot.screens.get(screen);
        let view = view.filter(|_| self.card(screen, hwnd).is_some());
        let space = view.and_then(|v| match self.mode {
            Mode::Mission => Some(v.shown),
            Mode::AppWindows => v
                .spaces
                .iter()
                .position(|s| s.windows.iter().any(|w| w.hwnd == hwnd)),
        });
        let activate = space.map(|space| Ask::Activate {
            hwnd,
            screen,
            space,
        });
        activate.into_iter().chain([Ask::Close]).collect()
    }

    fn drop_card(&self, from: usize, hwnd: isize, on: Option<Target>) -> Vec<Ask> {
        let ask = match on {
            Some(Target::Preview { screen, space }) => {
                let home = screen == from && self.shown(from) == Some(space);
                (self.normal(screen, space) && !home).then_some(Ask::MoveWindow {
                    hwnd,
                    screen,
                    space,
                })
            }
            Some(Target::Plus { screen }) => Some(Ask::NewSpace {
                screen,
                with: Some(hwnd),
            }),
            Some(Target::Wallpaper { screen } | Target::Card { screen, .. }) if screen != from => {
                let space = self
                    .shown(screen)
                    .filter(|&space| self.normal(screen, space));
                space.map(|space| Ask::MoveWindow {
                    hwnd,
                    screen,
                    space,
                })
            }
            _ => None,
        };
        ask.into_iter().collect()
    }

    fn key(&mut self, key: Key) -> Vec<Ask> {
        match key {
            Key::Esc if self.dragging() => self.press = Press::Up,
            Key::Esc => return vec![Ask::Close],
            Key::Alt(down) => self.alt = down,
            // Quick Look waits for the drop.
            Key::Space if self.dragging() => {}
            Key::Space => {
                let hovered = match self.hover {
                    Some(Target::Card { hwnd, .. }) => Some(hwnd),
                    _ => None,
                };
                self.enlarged = match self.enlarged {
                    Some(_) => None,
                    None => hovered.or(self.selected),
                };
            }
            _ if self.mode == Mode::Mission => {}
            Key::Return => {
                let screen = |h| {
                    self.layouts
                        .iter()
                        .position(|l| l.cards.iter().any(|c| c.0 == h))
                };
                let found = self.selected.and_then(|h| Some((screen(h)?, h)));
                return found.map(|(s, h)| self.activate(s, h)).unwrap_or_default();
            }
            Key::Tab | Key::BackTab => {
                return vec![Ask::NextApp {
                    back: key == Key::BackTab,
                }];
            }
            Key::Left | Key::Right | Key::Up | Key::Down => self.select(key),
        }
        Vec::new()
    }

    /// The first arrow picks the frontmost window; later ones the nearest that way, if any.
    fn select(&mut self, arrow: Key) {
        let cards: Vec<(isize, Rect)> = self
            .layouts
            .iter()
            .flat_map(|l| l.cards.iter().copied())
            .collect();
        self.selected = match cards.iter().find(|c| Some(c.0) == self.selected) {
            Some(&(_, from)) => nearest(from, arrow, &cards).or(self.selected),
            None => cards.first().map(|c| c.0),
        };
    }

    fn reload(&mut self, snapshot: Snapshot) {
        let pressed = self.pressed_space();
        self.spent.clear();
        self.leaving = None;
        let order = |s: &Snapshot, screen: usize| {
            let view = s.screens.get(screen);
            view.map(|v| v.spaces.iter().map(|s| s.id).collect::<Vec<_>>())
        };
        // Only the reorder's own snapshot takes the dropped preview into its new slot.
        if let Some(((screen, _, _), _)) = self.dropped
            && order(&self.snapshot, screen) != order(&snapshot, screen)
        {
            self.dropped = None;
        }
        self.expanded.resize(snapshot.screens.len(), false);
        self.snapshot = snapshot;
        let screens = self.snapshot.screens.iter().zip(&self.expanded);
        self.layouts = screens.map(|(s, &e)| lay_out(self.mode, s, e)).collect();
        let laid_out = |h: isize| {
            self.layouts
                .iter()
                .any(|l| l.cards.iter().any(|c| c.0 == h))
        };
        self.selected = self.selected.filter(|&h| laid_out(h));
        self.enlarged = self.enlarged.filter(|&h| laid_out(h));
        // A press on a space that moved, or is gone, does not act on whatever took its place.
        let gone = match self.press {
            Press::Card { screen, hwnd, .. } => self.card(screen, hwnd).is_none(),
            _ => self.pressed_space() != pressed,
        };
        if gone {
            self.press = Press::Up;
        }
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

fn contains(a: Rect, x: i32, y: i32) -> bool {
    x >= a.left && x < a.right && y >= a.top && y < a.bottom
}

fn dip(v: i32, scale: f32) -> i32 {
    (v as f32 * scale).round() as i32
}

pub fn shifted(a: Rect, dx: i32) -> Rect {
    Rect {
        left: a.left + dx,
        right: a.right + dx,
        ..a
    }
}

/// The row a hovered card's title pill is centred in: the card's width, `PILL_DIP` high just under it, inside `work`.
pub fn title_band(card: Rect, work: Rect, scale: f32) -> Rect {
    let height = dip(PILL_DIP, scale);
    let top = (card.bottom + dip(PILL_GAP_DIP, scale)).min(work.bottom - height);
    Rect {
        left: card.left.max(work.left),
        top,
        right: card.right.min(work.right),
        bottom: top + height,
    }
}

/// One screen's layout: the bar (Mission only), the cards below it, the minis when expanded.
fn lay_out(mode: Mode, screen: &ScreenView, expanded: bool) -> ScreenLayout {
    let (work, scale) = (screen.work, screen.scale);
    let bar = (mode == Mode::Mission)
        .then(|| arrange::bar(work, screen.monitor, screen.spaces.len(), expanded, scale));
    let area = area_below(screen, bar.as_ref());
    let spaces: &[SpaceView] = match mode {
        Mode::Mission => screen
            .spaces
            .get(screen.shown)
            .map(std::slice::from_ref)
            .unwrap_or_default(),
        Mode::AppWindows => &screen.spaces,
    };
    let (minimized, windows): (Vec<&WindowView>, Vec<&WindowView>) = spaces
        .iter()
        .flat_map(|s| &s.windows)
        .partition(|w| w.minimized);
    // App windows tiles its minimized ones along the bottom; Mission Control leaves them out.
    let minimized = if mode == Mode::AppWindows {
        minimized
    } else {
        Vec::new()
    };
    let (area, tiles) = arrange::tiles(area, minimized.len(), scale);
    let frames: Vec<Rect> = windows.iter().map(|w| w.frame).collect();
    let spots = spread(area, &frames, dip(GAP_DIP, scale));
    let cards = windows.iter().map(|w| w.hwnd).zip(spots).collect();
    let previews = bar
        .iter()
        .flat_map(|b| b.previews.iter().zip(&screen.spaces));
    let minis = previews.map(|(&preview, space)| match expanded {
        true => minis(space, screen.monitor, preview),
        false => Vec::new(),
    });
    ScreenLayout {
        minis: minis.collect(),
        bar,
        area,
        cards,
        tiles: minimized.iter().map(|w| w.hwnd).zip(tiles).collect(),
        covered: screen.covered(),
        scale,
    }
}

/// A preview's thumbnails, back to front: the desktop, then each window cut to the monitor; a full-screen space only its window, filling it.
pub fn minis(space: &SpaceView, monitor: Rect, preview: Rect) -> Vec<Mini> {
    let id = space.id;
    if let Kind::FullScreen(hwnd) = space.kind {
        let of = Source::Window(hwnd);
        return vec![Mini {
            space: id,
            of,
            from: monitor,
            at: preview,
        }];
    }
    let desktop = Mini {
        space: id,
        of: Source::Desktop,
        from: monitor,
        at: preview,
    };
    let windows = space.windows.iter().rev().filter(|w| !w.minimized);
    let windows = windows.filter_map(|w| {
        let from = intersect(w.frame, monitor)?;
        let at = intersect(mini(from, monitor, preview), preview)?;
        let of = Source::Window(w.hwnd);
        Some(Mini {
            space: id,
            of,
            from,
            at,
        })
    });
    std::iter::once(desktop).chain(windows).collect()
}

/// Where `a` and `b` overlap; none if they do not.
fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Where the cards go: below the bar, or below the work area's top when there is none.
fn area_below(screen: &ScreenView, bar: Option<&Bar>) -> Rect {
    let top = bar.map_or(screen.work.top, |b| b.bottom);
    windows_area(screen.work, top, screen.scale)
}

/// Quick Look: the frame's size (fit to `area`, aspect kept), centred on `card`, inside `area`.
fn quick_look(frame: Rect, card: Rect, area: Rect) -> Rect {
    let fit = |have: i32, room: i32| f64::from(room) / f64::from(have.max(1));
    let k = fit(width(frame), width(area))
        .min(fit(height(frame), height(area)))
        .min(1.0);
    let size = |v: i32| (f64::from(v) * k).round() as i32;
    let (w, h) = (size(width(frame)), size(height(frame)));
    let (cx, cy) = centre(card);
    let left = (cx - w / 2).min(area.right - w).max(area.left);
    let top = (cy - h / 2).min(area.bottom - h).max(area.top);
    Rect {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

/// A preview's close button: a `CLOSE_DIP` square centred on the preview's top-left corner.
pub fn close_rect(preview: Rect, scale: f32) -> Rect {
    let size = dip(CLOSE_DIP, scale);
    let (left, top) = (preview.left - size / 2, preview.top - size / 2);
    Rect {
        left,
        top,
        right: left + size,
        bottom: top + size,
    }
}

/// What is at `(x, y)`: a listed close button wins over its preview; wallpaper fills the rest.
pub fn hit(
    layouts: &[ScreenLayout],
    close_buttons: &[(usize, usize)],
    x: i32,
    y: i32,
) -> Option<Target> {
    let (screen, l) = layouts
        .iter()
        .enumerate()
        .find(|(_, l)| contains(l.covered, x, y))?;
    let on = |a: &Rect| contains(*a, x, y);
    if let Some(bar) = &l.bar {
        let button = close_buttons.iter().find(|&&(s, space)| {
            s == screen
                && bar
                    .previews
                    .get(space)
                    .is_some_and(|&p| on(&close_rect(p, l.scale)))
        });
        if let Some(&(_, space)) = button {
            return Some(Target::CloseButton { screen, space });
        }
        if bar.plus.as_ref().is_some_and(on) {
            return Some(Target::Plus { screen });
        }
        let preview = bar
            .previews
            .iter()
            .zip(&bar.labels)
            .position(|(p, n)| on(p) || on(n));
        if let Some(space) = preview {
            return Some(Target::Preview { screen, space });
        }
        if on(&bar.strip) {
            return Some(Target::Strip { screen });
        }
    }
    let under = |list: &[(isize, Rect)]| list.iter().find(|c| on(&c.1)).map(|c| c.0);
    if let Some(hwnd) = under(&l.tiles) {
        return Some(Target::Tile { screen, hwnd });
    }
    if let Some(hwnd) = under(&l.cards) {
        return Some(Target::Card { screen, hwnd });
    }
    Some(Target::Wallpaper { screen })
}

/// Where a thumbnail flying from `from` to `to` shows `elapsed_ms` in, on `motion::ease`; `to` from `ANIM_MS` on.
pub fn frame_at(from: Rect, to: Rect, elapsed_ms: u32) -> Rect {
    if elapsed_ms >= ANIM_MS {
        return to;
    }
    lerp_rect(from, to, ease(f64::from(elapsed_ms) / f64::from(ANIM_MS)))
}

/// A level (an opacity, the bar's drop) as a rect with `v` on every edge, so it moves as rects do.
pub fn level(v: i32) -> Rect {
    Rect {
        left: v,
        top: v,
        right: v,
        bottom: v,
    }
}

/// What a cards window moves: a window's card (resting or lifted), a bar preview's thumbnail, and two levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Card(isize),
    Mini(SpaceId, Source),
    /// The opacity of the shown space's windows that have no card ([`level`]).
    Rest,
    /// How far below its place the bar is drawn, negative while above it ([`level`]).
    Bar,
}

/// A part on its way from `from` to `to`, since `since` (ms on the caller's clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Path {
    from: Rect,
    to: Rect,
    since: u32,
}

impl Path {
    fn at(self, now: u32) -> Rect {
        frame_at(self.from, self.to, now.saturating_sub(self.since))
    }
}

/// One screen's parts on their way, each on its own clock; a new target starts from where the part shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Motion {
    paths: Vec<(Part, Path)>,
    /// No animation: every change lands at once.
    instant: bool,
}

impl Motion {
    pub fn new(instant: bool) -> Motion {
        Motion {
            paths: Vec::new(),
            instant,
        }
    }

    pub fn set_instant(&mut self, instant: bool) {
        self.instant = instant;
    }

    /// Every change lands at once.
    pub fn instant(&self) -> bool {
        self.instant
    }

    /// Where `part` shows at `now`; none if it never had a target.
    pub fn at(&self, part: Part, now: u32) -> Option<Rect> {
        let path = self.paths.iter().find(|p| p.0 == part)?;
        Some(path.1.at(now))
    }

    /// `part` heads for `to` from where it shows, else from `start`; true if that is a change the eye would see (in one frame when instant).
    pub fn aim(&mut self, part: Part, to: Rect, start: Rect, now: u32) -> bool {
        let instant = self.instant;
        let path = |from: Rect| Path {
            from: if instant { to } else { from },
            to,
            since: now,
        };
        match self.paths.iter_mut().find(|p| p.0 == part) {
            Some((_, old)) if old.to == to => false,
            Some((_, old)) => {
                let here = old.at(now);
                *old = path(here);
                here != to
            }
            None => {
                self.paths.push((part, path(start)));
                start != to
            }
        }
    }

    /// `part` is at `to` at once, as a dragged card follows the pointer.
    pub fn snap(&mut self, part: Part, to: Rect, now: u32) {
        let path = Path {
            from: to,
            to,
            since: now,
        };
        match self.paths.iter_mut().find(|p| p.0 == part) {
            Some((_, old)) => *old = path,
            None => self.paths.push((part, path)),
        }
    }

    /// Every path plays again from its start at `now`: the open's, aimed before its windows could show a frame.
    pub fn restart(&mut self, now: u32) {
        for (_, path) in &mut self.paths {
            path.since = now;
        }
    }

    /// Some part has not reached its target.
    pub fn moving(&self, now: u32) -> bool {
        self.any_moving(now, |_| true)
    }

    /// Some part that is `one` has not reached its target.
    pub fn any_moving(&self, now: u32, one: impl Fn(Part) -> bool) -> bool {
        let on_way = |p: &Path| p.from != p.to && now.saturating_sub(p.since) < ANIM_MS;
        self.paths.iter().any(|(part, p)| one(*part) && on_way(p))
    }
}

/// What an animation logs once it ends: `frames hwnd=<0x…> at=<rect;rect;…>`, its first card's window and where it drew it.
pub fn frames_text(hwnd: isize, rects: &[Rect]) -> String {
    let rects: Vec<String> = rects.iter().map(|&r| rect_text(r)).collect();
    format!("frames hwnd={hwnd:#x} at={}", rects.join(";"))
}

/// `l,t,r,b`, as every log line gives a rect.
pub fn rect_text(r: Rect) -> String {
    format!("{},{},{},{}", r.left, r.top, r.right, r.bottom)
}

/// What a screen logs before its cards' lines each time they change: `cards screen=<device> n=<count>`.
pub fn cards_text(device: &str, n: usize) -> String {
    format!("cards screen={device} n={n}")
}

/// What an open, or a switch in the same windows, logs: `open mode=<mission|app-windows> [app=<exe file name>] by=<by> screens=<n>`.
pub fn open_text(mode: Mode, app: Option<&str>, by: &str, screens: usize) -> String {
    let word = match mode {
        Mode::Mission => "mission",
        Mode::AppWindows => "app-windows",
    };
    let app = app.map_or_else(String::new, |a| format!(" app={a}"));
    format!("open mode={word}{app} by={by} screens={screens}")
}

/// A lowercased exe path's file name.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// What a minimized window's tile logs: `tile screen=<device> hwnd=<0x…> at=<rect>`.
pub fn tile_text(device: &str, hwnd: isize, at: Rect) -> String {
    format!("tile screen={device} hwnd={hwnd:#x} at={}", rect_text(at))
}

/// What an arrow key's pick logs: `select hwnd=<0x…>`.
pub fn select_text(hwnd: isize) -> String {
    format!("select hwnd={hwnd:#x}")
}

/// What a laid-out card logs: `card screen=<device> hwnd=<0x…> at=<rect>`.
pub fn card_text(device: &str, hwnd: isize, at: Rect) -> String {
    format!("card screen={device} hwnd={hwnd:#x} at={}", rect_text(at))
}

/// What the pointer coming onto a card logs: `hover hwnd=<0x…>`.
pub fn hover_text(hwnd: isize) -> String {
    format!("hover hwnd={hwnd:#x}")
}

/// What Quick Look logs: `enlarge hwnd=<0x…> at=<rect>`.
pub fn enlarge_text(hwnd: isize, at: Rect) -> String {
    format!("enlarge hwnd={hwnd:#x} at={}", rect_text(at))
}

/// What a bar logs: `bar screen=<device> expanded=<bool> shown=<i> labels=<a|b> ids=<id|id> previews=<rect;rect> plus=<rect|none> windows=<0x…,0x…|…>`.
pub fn bar_text(device: &str, bar: &BarLine) -> String {
    let previews: Vec<String> = bar.previews.iter().map(|&r| rect_text(r)).collect();
    let ids: Vec<String> = bar.ids.iter().map(|id| id.0.to_string()).collect();
    let plus = bar.plus.map_or_else(|| "none".to_owned(), rect_text);
    let windows: Vec<String> = bar
        .windows
        .iter()
        .map(|space| {
            let hwnds: Vec<String> = space.iter().map(|h| format!("{h:#x}")).collect();
            hwnds.join(",")
        })
        .collect();
    format!(
        "bar screen={device} expanded={} shown={} labels={} ids={} previews={} plus={plus} windows={}",
        bar.expanded,
        bar.shown,
        bar.labels.join("|"),
        ids.join("|"),
        previews.join(";"),
        windows.join("|"),
    )
}

/// What an ask logs: `ask <word> <field>=<value> …`; screens by device, spaces by index.
pub fn ask_text(ask: &Ask, of: &Snapshot) -> String {
    format!("ask {}", ask_words(ask, of))
}

/// The screen whose shown space a clicked preview changes; none for the space already shown.
pub fn shown_changed(asks: &[Ask], snapshot: &Snapshot) -> Option<String> {
    asks.iter().find_map(|a| match *a {
        Ask::Show { screen, space } => snapshot
            .screens
            .get(screen)
            .filter(|s| s.shown != space)
            .map(|s| s.device.clone()),
        _ => None,
    })
}

/// The space a click goes to: `(screen, space)`.
pub fn goes_to(asks: &[Ask]) -> Option<(usize, usize)> {
    asks.iter().find_map(|a| match *a {
        Ask::Show { screen, space } | Ask::Activate { screen, space, .. } => Some((screen, space)),
        _ => None,
    })
}

/// What the overview's tick reads of a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub exists: bool,
    pub visible: bool,
    pub minimized: bool,
}

/// A window of the snapshot, on any space, closed, hid, or was minimized or restored since: a fresh snapshot is wanted.
pub fn windows_changed(snapshot: &Snapshot, look: impl Fn(isize) -> Look) -> bool {
    let spaces = snapshot.screens.iter().flat_map(|s| &s.spaces);
    spaces.flat_map(|s| &s.windows).any(|w| {
        let now = look(w.hwnd);
        !now.exists || !now.visible || now.minimized != w.minimized
    })
}

/// What a stale ask logs: `ask dropped: stale <word> <field>=<value> … generation=<n> newest=<m>`; its snapshot, if still kept, names its screen.
pub fn dropped_text(ask: &Ask, of: Option<&Snapshot>, generation: u64, newest: u64) -> String {
    let none = Snapshot {
        generation,
        screens: Vec::new(),
    };
    let words = ask_words(ask, of.unwrap_or(&none));
    format!("ask dropped: stale {words} generation={generation} newest={newest}")
}

/// Snapshots kept for the asks still on their way back.
const KEPT: usize = 8;

/// The snapshots sent to the overview, by generation: an ask's indices mean that snapshot's spaces and nothing later.
#[derive(Debug, Default)]
pub struct Sent {
    kept: VecDeque<Snapshot>,
}

/// Why an ask is not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// A newer snapshot went out after the one it was made on: what it pointed at may have moved.
    Stale { newest: u64 },
    /// Its generation was never sent.
    Unknown,
}

impl Sent {
    pub const fn new() -> Self {
        Self {
            kept: VecDeque::new(),
        }
    }

    pub fn push(&mut self, snapshot: Snapshot) {
        self.kept.push_back(snapshot);
        while self.kept.len() > KEPT {
            self.kept.pop_front();
        }
    }

    /// The generation of the last snapshot sent; 0 before any.
    pub fn newest(&self) -> u64 {
        self.kept.back().map_or(0, |s| s.generation)
    }

    /// The snapshot of `generation`, while kept.
    pub fn get(&self, generation: u64) -> Option<&Snapshot> {
        self.kept.iter().find(|s| s.generation == generation)
    }

    /// What an ask made on `generation` resolves through: that snapshot, only while it is the newest.
    pub fn resolve(&self, generation: u64) -> Result<&Snapshot, Dropped> {
        let newest = self.newest();
        if generation > newest || self.kept.is_empty() {
            return Err(Dropped::Unknown);
        }
        if generation < newest {
            return Err(Dropped::Stale { newest });
        }
        self.get(generation).ok_or(Dropped::Unknown)
    }
}

/// What a refused ask logs: `ask failed: <word> <field>=<value> …: <error>`.
pub fn failed_text(ask: &Ask, of: &Snapshot, error: &str) -> String {
    format!("ask failed: {}: {error}", ask_words(ask, of))
}

/// What a close button logs as it appears: `close-button screen=<device> space=<i> kind=<close|exit>`.
pub fn button_text(device: &str, button: &Button) -> String {
    let kind = if button.exit { "exit" } else { "close" };
    format!(
        "close-button screen={device} space={} kind={kind}",
        button.space
    )
}

/// What `spaces` is asked for `ask`, in order; indices are `of`'s.
pub fn calls(ask: &Ask, of: &Snapshot) -> Result<Vec<Call>, String> {
    let view = |i: usize| of.screens.get(i).ok_or_else(|| format!("no screen {i}"));
    let screen = |i: usize| view(i).map(|v| ScreenId(v.device.clone()));
    let space = |i: usize, j: usize| {
        let found = view(i)?.spaces.get(j).map(|s| s.id);
        found.ok_or_else(|| format!("no space {j} on screen {i}"))
    };
    let call = match *ask {
        Ask::Show {
            screen: i,
            space: j,
        }
        | Ask::Activate {
            screen: i,
            space: j,
            ..
        } => Call::Show {
            screen: screen(i)?,
            space: space(i, j)?,
        },
        Ask::MoveWindow {
            hwnd,
            screen: i,
            space: j,
        } => Call::MoveWindow {
            hwnd,
            screen: screen(i)?,
            space: space(i, j)?,
        },
        Ask::NewSpace { screen: i, with } => Call::NewSpace {
            screen: screen(i)?,
            with,
        },
        Ask::RemoveSpace {
            screen: i,
            space: j,
        } => {
            let gone = space(i, j)?;
            // The first desktop takes its windows; Desktop 1's go to the next, which takes its slot first.
            let mut desktops = view(i)?.spaces.iter().filter(|s| s.kind == Kind::Normal);
            let to = desktops.find(|s| s.id != gone).map(|s| s.id);
            let to = to.ok_or_else(|| format!("no other desktop on screen {i}"))?;
            let id = screen(i)?;
            let first = (j == 0).then(|| Call::MoveSpace {
                screen: id.clone(),
                space: to,
                to: 0,
            });
            let remove = Call::RemoveSpace {
                screen: id,
                space: gone,
                to,
            };
            return Ok(first.into_iter().chain([remove]).collect());
        }
        Ask::Reorder {
            screen: i,
            from,
            to,
        } => Call::MoveSpace {
            screen: screen(i)?,
            space: space(i, from)?,
            to,
        },
        Ask::LeaveFullScreen { hwnd } => Call::LeaveFullScreen { hwnd },
        // App windows' own: `overview_spaces` restores, `overview` takes the next app.
        Ask::Restore { .. } | Ask::NextApp { .. } | Ask::Close => return Ok(Vec::new()),
    };
    Ok(vec![call])
}

/// The window a drop of `hwnd`'s card moves: on its own screen an owned one goes with its last owner there, as on a Mac, the rest of the family after it; `owners`: nearest first, with their screens.
pub fn drop_moves(hwnd: Hwnd, on: &ScreenId, to: &ScreenId, owners: &[(Hwnd, ScreenId)]) -> Hwnd {
    let last = owners.iter().rfind(|(_, screen)| screen == on);
    last.filter(|_| on == to).map_or(hwnd, |&(h, _)| h)
}

/// `<word> <field>=<value> …`, as [`ask_text`] and [`failed_text`] give it.
fn ask_words(ask: &Ask, of: &Snapshot) -> String {
    let device = |screen: usize| {
        of.screens
            .get(screen)
            .map_or_else(|| format!("?{screen}"), |s| s.device.clone())
    };
    match *ask {
        Ask::Show { screen, space } => format!("show screen={} space={space}", device(screen)),
        Ask::Activate {
            hwnd,
            screen,
            space,
        } => format!(
            "activate hwnd={hwnd:#x} screen={} space={space}",
            device(screen)
        ),
        Ask::Restore { hwnd } => format!("restore hwnd={hwnd:#x}"),
        Ask::MoveWindow {
            hwnd,
            screen,
            space,
        } => format!(
            "move hwnd={hwnd:#x} screen={} space={space}",
            device(screen)
        ),
        Ask::NewSpace { screen, with } => {
            let with = with.map_or_else(|| "none".to_owned(), |h| format!("{h:#x}"));
            format!("new-space screen={} with={with}", device(screen))
        }
        Ask::RemoveSpace { screen, space } => {
            format!("remove-space screen={} space={space}", device(screen))
        }
        Ask::Reorder { screen, from, to } => {
            format!("reorder screen={} from={from} to={to}", device(screen))
        }
        Ask::LeaveFullScreen { hwnd } => format!("leave-fullscreen hwnd={hwnd:#x}"),
        Ask::NextApp { back } => format!("next-app back={back}"),
        Ask::Close => "close".to_owned(),
    }
}

/// The window whose centre is closest to `from`'s within ±45° of the arrow's direction.
pub fn nearest(from: Rect, toward: Key, among: &[(isize, Rect)]) -> Option<isize> {
    let (fx, fy) = centre(from);
    let candidates = among.iter().filter_map(|&(hwnd, r)| {
        let (cx, cy) = centre(r);
        let (dx, dy) = (i64::from(cx - fx), i64::from(cy - fy));
        let (along, across) = match toward {
            Key::Right => (dx, dy),
            Key::Left => (-dx, dy),
            Key::Down => (dy, dx),
            Key::Up => (-dy, dx),
            _ => return None,
        };
        (along > 0 && across.abs() <= along).then_some((dx * dx + dy * dy, hwnd))
    });
    candidates.min_by_key(|&(d, _)| d).map(|(_, hwnd)| hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrange::MAX_SPACES;
    use crate::arrange::tests::{full, normal};

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }
    fn window(hwnd: isize, frame: Rect) -> WindowView {
        WindowView {
            hwnd,
            frame,
            title: format!("window {hwnd}"),
            app: "App".into(),
            exe: String::new(),
            minimized: false,
        }
    }
    /// One desktop on `work`, with a 48-pixel taskbar under it.
    fn screen(device: &str, work: Rect, windows: Vec<WindowView>) -> ScreenView {
        ScreenView {
            device: device.into(),
            monitor: Rect {
                bottom: work.bottom + 48,
                ..work
            },
            work,
            scale: 1.0,
            spaces: vec![SpaceView {
                id: SpaceId(0),
                kind: Kind::Normal,
                windows,
                seen: Vec::new(),
            }],
            shown: 0,
        }
    }
    fn two_screens() -> Snapshot {
        Snapshot {
            generation: 1,
            screens: vec![
                screen(
                    r"\\.\DISPLAY1",
                    r(0, 0, 1024, 720),
                    vec![
                        window(1, r(60, 100, 460, 400)),
                        window(2, r(520, 140, 960, 480)),
                    ],
                ),
                screen(
                    r"\\.\DISPLAY2",
                    r(-1024, 0, 0, 720),
                    vec![window(3, r(-900, 120, -300, 520))],
                ),
            ],
        }
    }
    fn with_spaces(mut snap: Snapshot, screen: usize, extra: &[SpaceView]) -> Snapshot {
        snap.screens[screen].spaces.extend_from_slice(extra);
        snap
    }
    fn with_n_spaces(mut snap: Snapshot, screen: usize, n: usize) -> Snapshot {
        let spaces = &mut snap.screens[screen].spaces;
        while spaces.len() < n {
            spaces.push(normal(100 + spaces.len() as u64));
        }
        snap
    }
    fn without(mut snap: Snapshot, hwnd: isize) -> Snapshot {
        for space in snap.screens.iter_mut().flat_map(|s| &mut s.spaces) {
            space.windows.retain(|w| w.hwnd != hwnd);
        }
        snap
    }
    fn frame_of(o: &Overview, hwnd: isize) -> Rect {
        let spaces = o.snapshot().screens.iter().flat_map(|s| &s.spaces);
        let mut windows = spaces.flat_map(|s| &s.windows);
        windows.find(|w| w.hwnd == hwnd).unwrap().frame
    }
    fn screen_of(o: &Overview, hwnd: isize) -> usize {
        let holds = |s: &ScreenView| {
            s.spaces
                .iter()
                .flat_map(|s| &s.windows)
                .any(|w| w.hwnd == hwnd)
        };
        o.snapshot().screens.iter().position(holds).unwrap()
    }
    fn screen_of_target(t: Target) -> usize {
        match t {
            Target::Card { screen, .. }
            | Target::Preview { screen, .. }
            | Target::CloseButton { screen, .. }
            | Target::Plus { screen }
            | Target::Strip { screen }
            | Target::Tile { screen, .. }
            | Target::Wallpaper { screen } => screen,
        }
    }
    /// A point that `hit` reads as `t`: the centre of its rect, else the first such point in it.
    fn centre_of(o: &Overview, t: Target) -> (i32, i32) {
        let l = &o.layouts()[screen_of_target(t)];
        let bar = || l.bar.clone().unwrap();
        let find =
            |list: &[(isize, Rect)], hwnd: isize| list.iter().find(|c| c.0 == hwnd).unwrap().1;
        let rect = match t {
            Target::Card { hwnd, .. } => find(&l.cards, hwnd),
            Target::Preview { space, .. } => bar().previews[space],
            Target::CloseButton { space, .. } => close_rect(bar().previews[space], l.scale),
            Target::Plus { .. } => bar().plus.unwrap(),
            Target::Strip { .. } => bar().strip,
            Target::Tile { hwnd, .. } => find(&l.tiles, hwnd),
            Target::Wallpaper { .. } => l.area,
        };
        let hits = |&(x, y): &(i32, i32)| hit(o.layouts(), o.close_buttons(), x, y) == Some(t);
        let centre = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
        let ys = (rect.top..rect.bottom).step_by(2);
        let mut all = ys.flat_map(|y| (rect.left..rect.right).step_by(2).map(move |x| (x, y)));
        Some(centre)
            .filter(hits)
            .or_else(|| all.find(hits))
            .unwrap()
    }
    fn empty_point(o: &Overview, screen: usize) -> (i32, i32) {
        centre_of(o, Target::Wallpaper { screen })
    }
    fn hover(o: &mut Overview, t: Target) {
        let (x, y) = centre_of(o, t);
        o.step(Input::Move(x, y));
        assert_eq!(o.hover(), Some(t));
    }
    fn expand(o: &mut Overview, screen: usize) {
        hover(o, Target::Strip { screen });
        assert!(o.expanded(screen));
    }
    fn click(o: &mut Overview, t: Target) -> Vec<Ask> {
        let (x, y) = centre_of(o, t);
        let mut asks = o.step(Input::Move(x, y));
        asks.extend(o.step(Input::Press(x, y)));
        asks.extend(o.step(Input::Release(x, y)));
        asks
    }
    fn start_drag(o: &mut Overview, hwnd: isize) {
        let (x, y) = centre_of(
            o,
            Target::Card {
                screen: screen_of(o, hwnd),
                hwnd,
            },
        );
        assert!(o.step(Input::Press(x, y)).is_empty());
        assert!(o.step(Input::Move(x + DRAG_PX + 1, y)).is_empty());
        assert_eq!(o.dragged().map(|d| d.0), Some(hwnd));
    }
    /// Drags `hwnd` up to the bar of the target's screen, then onto the target, and releases.
    fn drag(snap: Snapshot, hwnd: isize, target: Target) -> Vec<Ask> {
        let mut o = Overview::open(Mode::Mission, snap);
        start_drag(&mut o, hwnd);
        let screen = screen_of_target(target);
        let work = o.layouts()[screen].covered;
        let mut asks = o.step(Input::Move(
            (work.left + work.right) / 2,
            work.top + STRIP_DIP,
        ));
        assert!(o.expanded(screen));
        let (x, y) = centre_of(&o, target);
        asks.extend(o.step(Input::Move(x, y)));
        asks.extend(o.step(Input::Release(x, y)));
        asks
    }
    fn drag_preview(o: &mut Overview, screen: usize, from: usize, to: usize) -> Vec<Ask> {
        let (x, y) = centre_of(
            o,
            Target::Preview {
                screen,
                space: from,
            },
        );
        let mut asks = o.step(Input::Move(x, y));
        asks.extend(o.step(Input::Press(x, y)));
        asks.extend(o.step(Input::Move(x + DRAG_PX + 1, y)));
        let (x, y) = centre_of(o, Target::Preview { screen, space: to });
        asks.extend(o.step(Input::Move(x, y)));
        asks.extend(o.step(Input::Release(x, y)));
        asks
    }

    #[test]
    fn press_release_on_card_activates_then_closes() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        let (x, y) = centre_of(&o, Target::Card { screen: 0, hwnd: 2 });
        assert!(o.step(Input::Press(x, y)).is_empty());
        assert_eq!(
            o.step(Input::Release(x + 2, y)),
            [
                Ask::Activate {
                    hwnd: 2,
                    screen: 0,
                    space: 0
                },
                Ask::Close
            ]
        );
    }

    #[test]
    fn wallpaper_esc_and_lost_close() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        let (x, y) = empty_point(&o, 0);
        o.step(Input::Press(x, y));
        assert_eq!(o.step(Input::Release(x, y)), [Ask::Close]);
        assert_eq!(
            Overview::open(Mode::Mission, two_screens()).step(Input::Key(Key::Esc)),
            [Ask::Close]
        );
        assert_eq!(
            Overview::open(Mode::Mission, two_screens()).step(Input::Lost),
            [Ask::Close]
        );
    }

    #[test]
    fn strip_expands_and_leaving_collapses() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        assert!(!o.expanded(0));
        let (x, y) = centre_of(&o, Target::Strip { screen: 0 });
        o.step(Input::Move(x, y));
        assert!(o.expanded(0) && !o.expanded(1));
        o.step(Input::Move(x, 600));
        assert!(!o.expanded(0));
    }

    #[test]
    fn drags_move_add_and_refuse() {
        let snap = with_spaces(two_screens(), 0, &[normal(7), full(8, 9, "Notepad")]);
        // Drop on Desktop 2's preview.
        assert_eq!(
            drag(
                snap.clone(),
                2,
                Target::Preview {
                    screen: 0,
                    space: 1
                }
            ),
            [Ask::MoveWindow {
                hwnd: 2,
                screen: 0,
                space: 1
            }]
        );
        // Drop on the other screen's windows area.
        assert_eq!(
            drag(snap.clone(), 2, Target::Wallpaper { screen: 1 }),
            [Ask::MoveWindow {
                hwnd: 2,
                screen: 1,
                space: 0
            }]
        );
        // Drop on the other screen's bar: its desktop preview, or its "+".
        let other = with_spaces(snap.clone(), 1, &[normal(20)]);
        let preview = Target::Preview {
            screen: 1,
            space: 1,
        };
        assert_eq!(
            drag(other.clone(), 2, preview),
            [Ask::MoveWindow {
                hwnd: 2,
                screen: 1,
                space: 1
            }]
        );
        assert_eq!(
            drag(other, 2, Target::Plus { screen: 1 }),
            [Ask::NewSpace {
                screen: 1,
                with: Some(2)
            }]
        );
        assert_eq!(
            drag(snap.clone(), 2, Target::Plus { screen: 0 }),
            [Ask::NewSpace {
                screen: 0,
                with: Some(2)
            }]
        );
        // Split View is dropped.
        assert!(
            drag(
                snap.clone(),
                2,
                Target::Preview {
                    screen: 0,
                    space: 2
                }
            )
            .is_empty()
        );
        // Back to its own screen's wallpaper: springs back.
        assert!(drag(snap, 2, Target::Wallpaper { screen: 0 }).is_empty());
    }

    #[test]
    fn esc_during_drag_cancels_then_closes() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        start_drag(&mut o, 2);
        assert!(o.step(Input::Key(Key::Esc)).is_empty());
        assert!(o.dragged().is_none());
        assert_eq!(o.step(Input::Key(Key::Esc)), [Ask::Close]);
    }

    #[test]
    fn close_button_after_half_a_second_not_on_last_desktop() {
        let mut o = Overview::open(Mode::Mission, with_spaces(two_screens(), 0, &[normal(7)]));
        expand(&mut o, 0);
        hover(
            &mut o,
            Target::Preview {
                screen: 0,
                space: 1,
            },
        );
        o.step(Input::Tick(1000)); // the hover timer starts here
        o.step(Input::Tick(1499));
        assert!(o.close_buttons().is_empty());
        o.step(Input::Tick(1500));
        assert_eq!(o.close_buttons(), [(0, 1)]);
        assert_eq!(
            click(
                &mut o,
                Target::CloseButton {
                    screen: 0,
                    space: 1
                }
            ),
            [Ask::RemoveSpace {
                screen: 0,
                space: 1
            }]
        );
        let mut lone = Overview::open(Mode::Mission, two_screens());
        expand(&mut lone, 0);
        hover(
            &mut lone,
            Target::Preview {
                screen: 0,
                space: 0,
            },
        );
        lone.step(Input::Tick(5000));
        assert!(lone.close_buttons().is_empty());
    }

    #[test]
    fn alt_shows_every_close_button_and_fullscreen_gets_exit() {
        let mut o = Overview::open(
            Mode::Mission,
            with_spaces(two_screens(), 0, &[normal(7), full(8, 9, "Notepad")]),
        );
        expand(&mut o, 0);
        o.step(Input::Key(Key::Alt(true)));
        assert_eq!(o.close_buttons(), [(0, 0), (0, 1), (0, 2)]);
        assert_eq!(
            click(
                &mut o,
                Target::CloseButton {
                    screen: 0,
                    space: 2
                }
            ),
            [Ask::LeaveFullScreen { hwnd: 9 }]
        );
    }

    #[test]
    fn bar_clicks_and_reorder() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        expand(&mut o, 0);
        assert_eq!(
            click(
                &mut o,
                Target::Preview {
                    screen: 0,
                    space: 1
                }
            ),
            [
                Ask::Show {
                    screen: 0,
                    space: 1
                },
                Ask::Close
            ]
        );
        let mut o = Overview::open(Mode::Mission, snap);
        expand(&mut o, 0);
        assert_eq!(
            click(&mut o, Target::Plus { screen: 0 }),
            [Ask::NewSpace {
                screen: 0,
                with: None
            }]
        );
        assert_eq!(
            drag_preview(&mut o, 0, 1, 0),
            [Ask::Reorder {
                screen: 0,
                from: 1,
                to: 0
            }]
        );
    }

    #[test]
    fn space_enlarges_and_arrows_do_nothing_in_mission() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        hover(&mut o, Target::Card { screen: 0, hwnd: 1 });
        o.step(Input::Key(Key::Space));
        let (hwnd, at) = o.enlarged().unwrap();
        assert_eq!(
            (hwnd, width(at)),
            (1, width(frame_of(&o, 1)).min(width(o.layouts()[0].area)))
        );
        o.step(Input::Key(Key::Space));
        assert!(o.enlarged().is_none());
        assert!(o.step(Input::Key(Key::Right)).is_empty());
        assert!(o.selected().is_none());
    }

    #[test]
    fn app_windows_select_and_return() {
        let mut o = Overview::open(Mode::AppWindows, two_screens());
        assert!(o.layouts()[0].bar.is_none());
        o.step(Input::Key(Key::Right));
        let first = o.selected().unwrap();
        o.step(Input::Key(Key::Right));
        assert_ne!(o.selected(), Some(first));
        let s = o.selected().unwrap();
        assert_eq!(
            o.step(Input::Key(Key::Return)),
            [
                Ask::Activate {
                    hwnd: s,
                    screen: screen_of(&o, s),
                    space: 0
                },
                Ask::Close
            ]
        );
        assert_eq!(
            Overview::open(Mode::AppWindows, two_screens()).step(Input::Key(Key::Tab)),
            [Ask::NextApp { back: false }]
        );
    }

    #[test]
    fn click_on_gone_window_only_closes() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        let (x, y) = centre_of(&o, Target::Card { screen: 0, hwnd: 2 });
        o.step(Input::Press(x, y));
        o.step(Input::Snapshot(without(two_screens(), 2)));
        assert_eq!(o.step(Input::Release(x, y)), [Ask::Close]);
        assert!(o.layouts()[0].cards.iter().all(|&(h, _)| h != 2));
    }

    #[test]
    fn plus_is_gone_at_sixteen() {
        let mut o = Overview::open(Mode::Mission, with_n_spaces(two_screens(), 0, MAX_SPACES));
        expand(&mut o, 0);
        assert!(o.layouts()[0].bar.as_ref().unwrap().plus.is_none());
    }

    #[test]
    fn last_desktop_has_no_close_button_beside_full_screen() {
        let snap = with_spaces(two_screens(), 0, &[full(8, 9, "Notepad")]);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        expand(&mut o, 0);
        o.step(Input::Key(Key::Alt(true)));
        assert_eq!(o.close_buttons(), [(0, 1)]);
        o.step(Input::Key(Key::Alt(false)));
        assert!(o.close_buttons().is_empty());
        let mut o = Overview::open(Mode::Mission, snap);
        expand(&mut o, 0);
        hover(
            &mut o,
            Target::Preview {
                screen: 0,
                space: 0,
            },
        );
        o.step(Input::Tick(0));
        o.step(Input::Tick(5000));
        assert!(o.close_buttons().is_empty());
    }

    #[test]
    fn close_button_wins_over_its_preview_and_stays_while_on_it() {
        let mut o = Overview::open(Mode::Mission, with_spaces(two_screens(), 0, &[normal(7)]));
        expand(&mut o, 0);
        let p = o.layouts()[0].bar.as_ref().unwrap().previews[1];
        let corner = (p.left + 2, p.top + 2);
        assert_eq!(
            hit(o.layouts(), &[], corner.0, corner.1),
            Some(Target::Preview {
                screen: 0,
                space: 1
            })
        );
        assert_eq!(
            hit(o.layouts(), &[(0, 1)], corner.0, corner.1),
            Some(Target::CloseButton {
                screen: 0,
                space: 1
            })
        );
        hover(
            &mut o,
            Target::Preview {
                screen: 0,
                space: 1,
            },
        );
        o.step(Input::Tick(0));
        o.step(Input::Tick(CLOSE_AFTER_MS));
        // Just outside the preview, still on the button.
        o.step(Input::Move(p.left - 2, p.top - 2));
        assert_eq!(o.close_buttons(), [(0, 1)]);
        hover(
            &mut o,
            Target::Preview {
                screen: 0,
                space: 0,
            },
        );
        assert!(o.close_buttons().is_empty());
    }

    #[test]
    fn card_drops_move_to_another_screen_never_home() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let moved = [Ask::MoveWindow {
            hwnd: 2,
            screen: 1,
            space: 0,
        }];
        assert_eq!(
            drag(snap.clone(), 2, Target::Card { screen: 1, hwnd: 3 }),
            moved
        );
        assert!(drag(snap.clone(), 2, Target::Card { screen: 0, hwnd: 1 }).is_empty());
        assert!(
            drag(
                snap,
                2,
                Target::Preview {
                    screen: 0,
                    space: 0
                }
            )
            .is_empty()
        );
    }

    fn minimized(mut snap: Snapshot, hwnd: isize) -> Snapshot {
        let spaces = snap.screens.iter_mut().flat_map(|s| &mut s.spaces);
        for w in spaces.flat_map(|s| &mut s.windows) {
            w.minimized |= w.hwnd == hwnd;
        }
        snap
    }

    #[test]
    fn app_windows_lays_minimized_windows_on_tiles_and_a_click_restores() {
        let snap = minimized(two_screens(), 1);
        let mut o = Overview::open(Mode::AppWindows, snap.clone());
        let (area, tiles) = arrange::tiles(area_below(&snap.screens[0], None), 1, 1.0);
        let l = &o.layouts()[0];
        assert_eq!(l.cards.iter().map(|c| c.0).collect::<Vec<_>>(), [2]);
        assert_eq!(l.tiles, [(1, tiles[0])]);
        assert_eq!(l.area, area);
        assert!(l.cards.iter().all(|c| c.1.bottom <= area.bottom));
        assert!(o.layouts()[1].tiles.is_empty());
        assert_eq!(o.scene(0).tiles, [(tiles[0], "window 1".to_owned())]);
        // A tile is no card: arrows never pick it.
        o.step(Input::Key(Key::Down));
        assert_eq!(o.selected(), Some(2));
        assert_eq!(
            click(&mut o, Target::Tile { screen: 0, hwnd: 1 }),
            [Ask::Restore { hwnd: 1 }, Ask::Close]
        );
        // A title-less window's tile shows its app.
        let mut untitled = minimized(two_screens(), 1);
        untitled.screens[0].spaces[0].windows[0].title = String::new();
        let o = Overview::open(Mode::AppWindows, untitled);
        assert_eq!(o.scene(0).tiles[0].1, "App");
        // Mission Control leaves them out, as before.
        let m = Overview::open(Mode::Mission, minimized(two_screens(), 1));
        assert!(m.layouts()[0].tiles.is_empty() && m.scene(0).tiles.is_empty());
    }

    #[test]
    fn a_selected_card_is_ringed_while_none_is_hovered() {
        let mut o = Overview::open(Mode::AppWindows, two_screens());
        o.step(Input::Key(Key::Right));
        assert_eq!(o.selected(), Some(1));
        let (card, work) = (o.layouts()[0].cards[0].1, o.layouts()[0].covered);
        let scene = o.scene(0);
        assert_eq!(scene.ring, Some(card));
        let band = title_band(card, work, 1.0);
        assert_eq!(scene.title, Some((band, "window 1".to_owned())));
        // A hovered card wins, on whichever screen it is.
        hover(&mut o, Target::Card { screen: 1, hwnd: 3 });
        assert!(o.scene(0).ring.is_none());
        assert_eq!(o.scene(1).ring, Some(o.layouts()[1].cards[0].1));
        assert_eq!(o.mode(), Mode::AppWindows);
    }

    #[test]
    fn open_tile_and_select_lines() {
        assert_eq!(
            open_text(Mode::Mission, None, "keys", 2),
            "open mode=mission by=keys screens=2"
        );
        assert_eq!(
            open_text(Mode::AppWindows, Some("e2e-other.exe"), "next-app", 1),
            "open mode=app-windows app=e2e-other.exe by=next-app screens=1"
        );
        assert_eq!(
            file_name(r"c:\ws\m10-overview\e2e-other.exe"),
            "e2e-other.exe"
        );
        assert_eq!(file_name("notepad.exe"), "notepad.exe");
        assert_eq!(
            tile_text(r"\\.\DISPLAY1", 0xabc, r(1, 2, 3, 4)),
            r"tile screen=\\.\DISPLAY1 hwnd=0xabc at=1,2,3,4"
        );
        assert_eq!(select_text(0xabc), "select hwnd=0xabc");
    }

    #[test]
    fn app_windows_cards_do_not_drag() {
        let mut o = Overview::open(Mode::AppWindows, two_screens());
        let (x, y) = centre_of(&o, Target::Card { screen: 0, hwnd: 2 });
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + 200, y));
        assert!(o.dragged().is_none());
        assert!(o.step(Input::Release(x + 200, y)).is_empty());
    }

    #[test]
    fn a_preview_dropped_off_its_screens_previews_does_nothing() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        for elsewhere in [
            Target::Wallpaper { screen: 0 },
            Target::Preview {
                screen: 1,
                space: 0,
            },
        ] {
            let mut o = Overview::open(Mode::Mission, snap.clone());
            expand(&mut o, 0);
            let (x, y) = centre_of(
                &o,
                Target::Preview {
                    screen: 0,
                    space: 1,
                },
            );
            o.step(Input::Press(x, y));
            o.step(Input::Move(x, y + DRAG_PX + 1));
            let (x, y) = centre_of(&o, elsewhere);
            o.step(Input::Move(x, y));
            assert!(o.step(Input::Release(x, y)).is_empty(), "{elsewhere:?}");
        }
    }

    #[test]
    fn a_drag_holds_the_bar_till_release_and_shows_no_close_buttons() {
        let mut o = Overview::open(Mode::Mission, with_spaces(two_screens(), 0, &[normal(7)]));
        o.step(Input::Key(Key::Alt(true)));
        start_drag(&mut o, 2);
        o.step(Input::Move(512, STRIP_DIP));
        assert!(o.expanded(0) && o.close_buttons().is_empty());
        let (x, y) = empty_point(&o, 0);
        o.step(Input::Move(x, y));
        assert!(o.expanded(0));
        o.step(Input::Release(x, y));
        assert!(!o.expanded(0));
    }

    #[test]
    fn snapshot_drops_a_gone_drag_selection_and_quick_look() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        start_drag(&mut o, 2);
        o.step(Input::Snapshot(without(two_screens(), 2)));
        assert!(o.dragged().is_none());
        let (x, y) = empty_point(&o, 1);
        assert!(o.step(Input::Release(x, y)).is_empty());
        let mut o = Overview::open(Mode::AppWindows, two_screens());
        assert!(o.step(Input::Tick(10)).is_empty());
        o.step(Input::Key(Key::Down));
        assert_eq!(o.selected(), Some(1));
        o.step(Input::Snapshot(without(two_screens(), 1)));
        assert!(o.selected().is_none());
        assert!(o.step(Input::Key(Key::Return)).is_empty());
        hover(&mut o, Target::Card { screen: 0, hwnd: 2 });
        o.step(Input::Key(Key::Space));
        o.step(Input::Snapshot(without(two_screens(), 2)));
        assert!(o.enlarged().is_none());
        assert_ne!(o.hover(), Some(Target::Card { screen: 0, hwnd: 2 }));
        o.step(Input::Snapshot(two_screens()));
        hover(&mut o, Target::Card { screen: 0, hwnd: 2 });
        o.step(Input::Key(Key::Space));
        assert_eq!(o.enlarged().map(|e| e.0), Some(2));
    }

    #[test]
    fn a_move_within_the_drag_distance_still_clicks() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        let (x, y) = centre_of(&o, Target::Card { screen: 0, hwnd: 1 });
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + DRAG_PX, y - DRAG_PX));
        assert!(o.dragged().is_none());
        let activated = [
            Ask::Activate {
                hwnd: 1,
                screen: 0,
                space: 0,
            },
            Ask::Close,
        ];
        assert_eq!(o.step(Input::Release(x + DRAG_PX, y - DRAG_PX)), activated);
    }

    #[test]
    fn hit_reads_labels_as_previews_and_the_margins_as_wallpaper() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        expand(&mut o, 0);
        let l = &o.layouts()[0];
        let label = l.bar.as_ref().unwrap().labels[0];
        let (x, y) = (
            (label.left + label.right) / 2,
            (label.top + label.bottom) / 2,
        );
        assert_eq!(
            hit(o.layouts(), &[], x, y),
            Some(Target::Preview {
                screen: 0,
                space: 0
            })
        );
        let corner = (l.covered.left + 1, l.covered.bottom - 1);
        assert_eq!(
            hit(o.layouts(), &[], corner.0, corner.1),
            Some(Target::Wallpaper { screen: 0 })
        );
        assert_eq!(hit(o.layouts(), &[], 0, 2000), None);
    }

    #[test]
    fn a_full_screen_space_is_covered_whole() {
        let snap = with_spaces(two_screens(), 0, &[full(7, 70, "App")]);
        let (work, monitor) = (snap.screens[0].work, snap.screens[0].monitor);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        let taskbar = (work.left + 5, monitor.bottom - 1);
        assert_eq!(o.layouts()[0].covered, work);
        assert_eq!(hit(o.layouts(), &[], taskbar.0, taskbar.1), None);
        let bar = o.layouts()[0].bar.clone();
        // Another space shown behind the open overview: it covers more, and the bar stays put.
        let mut full_shown = snap.clone();
        full_shown.screens[0].shown = 1;
        o.step(Input::Snapshot(full_shown));
        assert_eq!(o.layouts()[0].covered, monitor);
        assert_eq!(o.layouts()[0].bar, bar);
        assert_eq!(
            hit(o.layouts(), &[], taskbar.0, taskbar.1),
            Some(Target::Wallpaper { screen: 0 })
        );
        assert_eq!(o.layouts()[1].covered, snap.screens[1].work);
        o.step(Input::Snapshot(snap));
        assert_eq!(o.layouts()[0].covered, work);
    }

    #[test]
    fn a_double_click_on_a_close_button_removes_once() {
        for alt in [false, true] {
            let snap = with_spaces(two_screens(), 0, &[normal(7), normal(8)]);
            let mut o = Overview::open(Mode::Mission, snap.clone());
            expand(&mut o, 0);
            o.step(Input::Key(Key::Alt(alt)));
            hover(
                &mut o,
                Target::Preview {
                    screen: 0,
                    space: 1,
                },
            );
            o.step(Input::Tick(0));
            o.step(Input::Tick(CLOSE_AFTER_MS));
            let (x, y) = centre_of(
                &o,
                Target::CloseButton {
                    screen: 0,
                    space: 1,
                },
            );
            let mut asks = Vec::new();
            for _ in 0..2 {
                asks.extend(o.step(Input::Press(x, y)));
                asks.extend(o.step(Input::Release(x, y)));
            }
            assert_eq!(
                asks,
                [Ask::RemoveSpace {
                    screen: 0,
                    space: 1
                }],
                "alt={alt}"
            );
            // The removal failed: the button needs a new rest.
            o.step(Input::Snapshot(snap));
            assert_eq!(o.close_buttons().contains(&(0, 1)), alt);
        }
    }

    #[test]
    fn a_desktop_sliding_under_the_pointer_rests_anew_and_drops_the_press() {
        let mut o = Overview::open(
            Mode::Mission,
            with_spaces(two_screens(), 0, &[normal(7), normal(8)]),
        );
        expand(&mut o, 0);
        let shifted = with_spaces(two_screens(), 0, &[normal(8)]);
        let mut after = Overview::open(Mode::Mission, shifted.clone());
        expand(&mut after, 0);
        let second = |o: &Overview| o.layouts()[0].bar.as_ref().unwrap().previews[1];
        let (a, b) = (second(&o), second(&after));
        // A point on Desktop 2 that Desktop 3 covers once Desktop 2 is gone.
        let (x, y) = (
            (a.left.max(b.left) + a.right.min(b.right)) / 2,
            (a.top + a.bottom) / 2,
        );
        o.step(Input::Move(x, y));
        o.step(Input::Tick(0));
        o.step(Input::Tick(CLOSE_AFTER_MS));
        assert_eq!(o.close_buttons(), [(0, 1)]);
        o.step(Input::Press(x, y));
        o.step(Input::Snapshot(shifted));
        assert!(o.step(Input::Release(x, y)).is_empty());
        assert_eq!(
            o.hover(),
            Some(Target::Preview {
                screen: 0,
                space: 1
            })
        );
        assert!(o.close_buttons().is_empty());
        o.step(Input::Tick(600));
        o.step(Input::Tick(600 + CLOSE_AFTER_MS - 1));
        assert!(o.close_buttons().is_empty());
        o.step(Input::Tick(600 + CLOSE_AFTER_MS));
        assert_eq!(o.close_buttons(), [(0, 1)]);
    }

    #[test]
    fn a_full_screen_space_takes_no_drop_and_its_window_does_not_drag() {
        let mut snap = with_spaces(two_screens(), 1, &[full(8, 9, "Notepad")]);
        snap.screens[1].shown = 1;
        assert!(drag(snap.clone(), 2, Target::Wallpaper { screen: 1 }).is_empty());
        assert!(drag(snap.clone(), 2, Target::Card { screen: 1, hwnd: 9 }).is_empty());
        let mut o = Overview::open(Mode::Mission, snap.clone());
        let (x, y) = centre_of(&o, Target::Card { screen: 1, hwnd: 9 });
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + DRAG_PX + 1, y));
        assert!(o.dragged().is_none());
        expand(&mut o, 1);
        let (x, y) = centre_of(
            &o,
            Target::Preview {
                screen: 1,
                space: 0,
            },
        );
        o.step(Input::Move(x, y));
        assert!(o.step(Input::Release(x, y)).is_empty());
        let mut o = Overview::open(Mode::Mission, snap);
        let activated = [
            Ask::Activate {
                hwnd: 9,
                screen: 1,
                space: 1,
            },
            Ask::Close,
        ];
        assert_eq!(
            click(&mut o, Target::Card { screen: 1, hwnd: 9 }),
            activated
        );
    }

    #[test]
    fn a_guest_of_a_full_screen_space_drags_out_of_it() {
        let mut space = full(8, 9, "Notepad");
        space.windows.push(window(10, r(-700, 200, -400, 400)));
        let mut snap = with_spaces(two_screens(), 1, &[space]);
        snap.screens[1].shown = 1;
        let desktop = Target::Preview {
            screen: 1,
            space: 0,
        };
        let to_desktop = Ask::MoveWindow {
            hwnd: 10,
            screen: 1,
            space: 0,
        };
        assert_eq!(drag(snap.clone(), 10, desktop), [to_desktop]);
        let other_screen = Ask::MoveWindow {
            hwnd: 10,
            screen: 0,
            space: 0,
        };
        let wallpaper = Target::Wallpaper { screen: 0 };
        assert_eq!(drag(snap.clone(), 10, wallpaper), [other_screen]);
        let with = Ask::NewSpace {
            screen: 1,
            with: Some(10),
        };
        assert_eq!(drag(snap.clone(), 10, Target::Plus { screen: 1 }), [with]);
        // Its own space: a full-screen preview takes no drop (R18), so no move.
        let home = Target::Preview {
            screen: 1,
            space: 1,
        };
        assert!(drag(snap, 10, home).is_empty());
    }

    #[test]
    fn minis_stack_the_desktop_then_windows_back_to_front() {
        let monitor = r(0, 0, 1024, 768);
        let preview = r(100, 10, 228, 106);
        let mut minimized = window(4, r(0, 0, 100, 100));
        minimized.minimized = true;
        let space = SpaceView {
            id: SpaceId(0),
            kind: Kind::Normal,
            windows: vec![
                window(1, r(0, 0, 512, 384)),
                window(2, r(512, 384, 1024, 768)),
                // Half on the screen to the left.
                window(3, r(-200, 100, 200, 300)),
                minimized,
            ],
            seen: Vec::new(),
        };
        let got = minis(&space, monitor, preview);
        let of: Vec<Source> = got.iter().map(|m| m.of).collect();
        let windows = [3, 2, 1].map(Source::Window);
        assert_eq!(of[0], Source::Desktop);
        assert_eq!(of[1..], windows);
        assert_eq!((got[0].from, got[0].at), (monitor, preview));
        assert_eq!(
            (got[3].from, got[3].at),
            (r(0, 0, 512, 384), r(100, 10, 164, 58))
        );
        // Cut to its monitor, so it stays inside its preview.
        assert_eq!(got[1].from, r(0, 100, 200, 300));
        let inside = |a: Rect| {
            a.left >= preview.left
                && a.top >= preview.top
                && a.right <= preview.right
                && a.bottom <= preview.bottom
        };
        assert!(got.iter().all(|m| inside(m.at)), "{got:?}");
        let whole = Mini {
            space: SpaceId(8),
            of: Source::Window(9),
            from: monitor,
            at: preview,
        };
        assert_eq!(minis(&full(8, 9, "Notepad"), monitor, preview), [whole]);
    }

    #[test]
    fn only_the_expanded_bar_has_minis() {
        let mut o = Overview::open(Mode::Mission, with_spaces(two_screens(), 0, &[normal(7)]));
        assert!(o.layouts()[0].minis.iter().all(Vec::is_empty));
        expand(&mut o, 0);
        let l = &o.layouts()[0];
        let previews = &l.bar.as_ref().unwrap().previews;
        let of = |i: usize| l.minis[i].iter().map(|m| m.of).collect::<Vec<_>>();
        assert_eq!(l.minis.len(), 2);
        assert_eq!(
            of(0),
            [Source::Desktop, Source::Window(2), Source::Window(1)]
        );
        assert_eq!(of(1), [Source::Desktop]);
        assert_eq!(l.minis[1][0].at, previews[1]);
        assert!(o.layouts()[1].minis.iter().all(Vec::is_empty));
    }

    #[test]
    fn the_log_never_holds_a_title() {
        // A Store app's frame with no program in it yet goes by its title on screen.
        let mut unnamed = full(8, 9, "Letter to Ann");
        unnamed.windows[0].exe = String::new();
        let o = Overview::open(Mode::Mission, with_spaces(two_screens(), 1, &[unnamed]));
        assert_eq!(o.scene(1).labels[1].1, "Letter to Ann");
        assert_eq!(o.bar_line(1).unwrap().labels, ["Desktop", "unnamed"]);
    }

    #[test]
    fn bar_line_and_scene_follow_the_bar() {
        let mut snap = with_spaces(two_screens(), 1, &[full(8, 9, "Notepad")]);
        snap.screens[1].shown = 1;
        let mut o = Overview::open(Mode::Mission, snap);
        let line = o.bar_line(1).unwrap();
        let bar = o.layouts()[1].bar.clone().unwrap();
        assert_eq!((line.expanded, line.shown, line.plus), (false, 1, None));
        assert_eq!(line.labels, ["Desktop", "Notepad"]);
        assert_eq!(line.ids, [SpaceId(0), SpaceId(8)]);
        assert_eq!(line.previews, bar.labels);
        // Which windows each space holds, a hidden space's too.
        assert_eq!(line.windows, [vec![3], vec![9]]);
        let scene = o.scene(1);
        let names = [("Desktop", false), ("Notepad", true)];
        let want: Vec<(Rect, String, bool)> = bar
            .labels
            .iter()
            .zip(names)
            .map(|(&at, (name, shown))| (at, name.to_owned(), shown))
            .collect();
        assert_eq!(scene.labels, want);
        assert_eq!((scene.plus, scene.border), (None, None));
        expand(&mut o, 1);
        let line = o.bar_line(1).unwrap();
        let bar = o.layouts()[1].bar.clone().unwrap();
        assert!(line.expanded && line.plus.is_some());
        assert_eq!(line.previews, bar.previews);
        let scene = o.scene(1);
        assert_eq!(scene.plus, bar.plus);
        assert_eq!(scene.border, Some(bar.previews[1]));
        assert_eq!(scene.labels[1], (bar.labels[1], "Notepad".to_owned(), true));
        assert!(!o.bar_line(0).unwrap().expanded);
        let apps = Overview::open(Mode::AppWindows, two_screens());
        assert_eq!(apps.bar_line(0), None);
        assert_eq!(apps.scene(0), Scene::default());
    }

    #[test]
    fn a_screen_reader_hears_the_spaces_and_the_windows() {
        let mut snap = with_spaces(two_screens(), 1, &[full(8, 9, "Notepad")]);
        snap.screens[0].spaces[0].windows[0].title = String::new();
        let o = Overview::open(Mode::Mission, snap.clone());
        let said = o.spoken();
        let first = o.layouts()[0].cards.iter().map(|c| o.name(c.0));
        let first: Vec<&str> = first.collect();
        assert!(first.contains(&"App"), "{first:?}");
        assert_eq!(
            said,
            format!(
                "Mission Control. Screen 1. Desktop is shown. Spaces: Desktop. Windows: {}. \
                 Screen 2. Desktop is shown. Spaces: Desktop, Notepad. Windows: window 3",
                first.join(", ")
            )
        );
        // A space shown, or added, is news.
        let mut other = snap.clone();
        other.screens[1].shown = 1;
        assert_ne!(o.view(), Overview::open(Mode::Mission, other).view());
        let more = with_spaces(snap.clone(), 0, &[normal(7)]);
        assert_ne!(o.view(), Overview::open(Mode::Mission, more).view());
        // One screen needs no number, App Exposé has no spaces.
        snap.screens.truncate(1);
        snap.screens[0].spaces[0].windows.truncate(1);
        let apps = Overview::open(Mode::AppWindows, snap.clone());
        assert_eq!(apps.spoken(), "App Exposé. Windows: App");
        snap.screens[0].spaces[0].windows[0].minimized = true;
        let apps = Overview::open(Mode::AppWindows, snap);
        assert_eq!(apps.spoken(), "App Exposé. No windows. Minimized: App");
    }

    #[test]
    fn shown_close_buttons_sit_on_their_previews_and_are_drawn() {
        let snap = with_spaces(two_screens(), 0, &[normal(7), full(8, 9, "Notepad")]);
        let mut o = Overview::open(Mode::Mission, snap);
        assert!(o.buttons(0).is_empty());
        expand(&mut o, 0);
        assert!(o.buttons(0).is_empty() && o.scene(0).close.is_empty());
        o.step(Input::Key(Key::Alt(true)));
        let previews = o.layouts()[0].bar.clone().unwrap().previews;
        let want: Vec<Button> = [(0, 0, false), (1, 7, false), (2, 8, true)]
            .into_iter()
            .map(|(space, id, exit)| Button {
                space,
                id: SpaceId(id),
                exit,
                at: close_rect(previews[space], 1.0),
            })
            .collect();
        assert_eq!(o.buttons(0), want);
        let drawn: Vec<(Rect, bool)> = want.iter().map(|b| (b.at, b.exit)).collect();
        assert_eq!(o.scene(0).close, drawn);
        assert!(o.buttons(1).is_empty() && o.scene(1).close.is_empty());
        let box18 = want[0].at;
        assert_eq!((width(box18), height(box18)), (CLOSE_DIP, CLOSE_DIP));
        assert_eq!(centre(box18), (previews[0].left, previews[0].top));
        o.step(Input::Key(Key::Alt(false)));
        assert!(o.buttons(0).is_empty() && o.scene(0).close.is_empty());
    }

    #[test]
    fn close_button_and_failure_texts() {
        let snap = two_screens();
        let button = |exit| Button {
            space: 2,
            id: SpaceId(8),
            exit,
            at: r(0, 0, 18, 18),
        };
        assert_eq!(
            button_text(r"\\.\DISPLAY2", &button(false)),
            r"close-button screen=\\.\DISPLAY2 space=2 kind=close"
        );
        assert_eq!(
            button_text(r"\\.\DISPLAY1", &button(true)),
            r"close-button screen=\\.\DISPLAY1 space=2 kind=exit"
        );
        let ask = Ask::RemoveSpace {
            screen: 0,
            space: 0,
        };
        assert_eq!(
            failed_text(&ask, &snap, "FirstSpace"),
            r"ask failed: remove-space screen=\\.\DISPLAY1 space=0: FirstSpace"
        );
    }

    fn d1() -> ScreenId {
        ScreenId(r"\\.\DISPLAY1".into())
    }

    #[test]
    fn an_owned_windows_card_moves_its_owner_on_the_same_screen() {
        let (one, two) = (ScreenId("1".to_owned()), ScreenId("2".to_owned()));
        let on = |h: Hwnd, s: &ScreenId| (h, s.clone());
        assert_eq!(drop_moves(3, &one, &one, &[]), 3, "no owner");
        // 3 owned by 2, 2 by 1.
        let family = [on(2, &one), on(1, &one)];
        assert_eq!(drop_moves(3, &one, &one, &family), 1);
        assert_eq!(drop_moves(3, &one, &two, &family), 3, "to another screen");
        // An owner on the other screen does not come along.
        assert_eq!(drop_moves(3, &one, &one, &[on(2, &one), on(1, &two)]), 2);
        assert_eq!(drop_moves(3, &one, &one, &[on(1, &two)]), 3);
    }

    #[test]
    fn asks_become_spaces_calls() {
        let snap = with_spaces(two_screens(), 0, &[normal(7), full(8, 9, "Notepad")]);
        let one = |ask: Ask| calls(&ask, &snap);
        let show = Ok(vec![Call::Show {
            screen: d1(),
            space: SpaceId(7),
        }]);
        assert_eq!(
            one(Ask::Show {
                screen: 0,
                space: 1
            }),
            show
        );
        assert_eq!(
            one(Ask::Activate {
                hwnd: 1,
                screen: 0,
                space: 1
            }),
            show
        );
        assert_eq!(
            one(Ask::NewSpace {
                screen: 1,
                with: Some(3)
            }),
            Ok(vec![Call::NewSpace {
                screen: ScreenId(r"\\.\DISPLAY2".into()),
                with: Some(3)
            }])
        );
        assert_eq!(
            one(Ask::MoveWindow {
                hwnd: 2,
                screen: 0,
                space: 1
            }),
            Ok(vec![Call::MoveWindow {
                hwnd: 2,
                screen: d1(),
                space: SpaceId(7)
            }])
        );
        assert_eq!(
            one(Ask::Reorder {
                screen: 0,
                from: 1,
                to: 0
            }),
            Ok(vec![Call::MoveSpace {
                screen: d1(),
                space: SpaceId(7),
                to: 0
            }])
        );
        assert_eq!(
            one(Ask::LeaveFullScreen { hwnd: 9 }),
            Ok(vec![Call::LeaveFullScreen { hwnd: 9 }])
        );
        for ask in [
            Ask::Close,
            Ask::Restore { hwnd: 1 },
            Ask::NextApp { back: false },
        ] {
            assert_eq!(one(ask), Ok(Vec::new()));
        }
        assert!(
            one(Ask::Show {
                screen: 0,
                space: 3
            })
            .is_err()
        );
        assert!(
            one(Ask::Reorder {
                screen: 4,
                from: 1,
                to: 0
            })
            .is_err()
        );
    }

    #[test]
    fn a_desktop_goes_to_the_first_and_desktop_1_to_the_next_which_takes_its_slot() {
        // Desktop 1, a full-screen space, Desktop 2, Desktop 3.
        let snap = with_spaces(
            two_screens(),
            0,
            &[full(8, 9, "Notepad"), normal(7), normal(6)],
        );
        let remove = |space| calls(&Ask::RemoveSpace { screen: 0, space }, &snap);
        assert_eq!(
            remove(3),
            Ok(vec![Call::RemoveSpace {
                screen: d1(),
                space: SpaceId(6),
                to: SpaceId(0)
            }])
        );
        assert_eq!(
            remove(0),
            Ok(vec![
                Call::MoveSpace {
                    screen: d1(),
                    space: SpaceId(7),
                    to: 0
                },
                Call::RemoveSpace {
                    screen: d1(),
                    space: SpaceId(0),
                    to: SpaceId(7)
                }
            ])
        );
        let lone = with_spaces(two_screens(), 0, &[full(8, 9, "Notepad")]);
        assert!(
            calls(
                &Ask::RemoveSpace {
                    screen: 0,
                    space: 0
                },
                &lone
            )
            .is_err()
        );
    }

    #[test]
    fn layout_takes_the_calls_for_desktop_1_and_a_reorder_to_the_front() {
        use crate::layout::Layout;
        let screen = d1();
        let mut l = Layout::new(std::slice::from_ref(&screen));
        let ids = |l: &Layout| -> Vec<SpaceId> {
            let strip = l.strip(&d1()).unwrap();
            strip.spaces.iter().map(|x| x.id).collect()
        };
        let first = ids(&l)[0];
        l.add_window(1, &screen);
        let second = l.new_space(&screen).unwrap();
        l.move_window(1, &screen, second).unwrap();
        l.add_window(2, &screen);
        // What the overview sees: Desktop 1 with window 2, Desktop 2 with window 1.
        let view = |l: &Layout| {
            let mut snap = two_screens();
            let strip = l.strip(&d1()).unwrap();
            snap.screens[0].spaces = strip.spaces.iter().map(|x| normal(x.id.0)).collect();
            snap
        };
        let run = |l: &mut Layout, ask: Ask| {
            for call in calls(&ask, &view(l)).unwrap() {
                match call {
                    Call::MoveSpace { screen, space, to } => {
                        l.move_space(&screen, space, to).unwrap();
                    }
                    Call::RemoveSpace { screen, space, to } => {
                        l.remove_space(&screen, space, to).unwrap();
                    }
                    other => panic!("not a list change: {other:?}"),
                }
            }
        };
        let reorder = Ask::Reorder {
            screen: 0,
            from: 1,
            to: 0,
        };
        run(&mut l, reorder);
        assert_eq!(ids(&l), [second, first]);
        run(&mut l, reorder);
        assert_eq!(ids(&l), [first, second]);
        run(
            &mut l,
            Ask::RemoveSpace {
                screen: 0,
                space: 0,
            },
        );
        assert_eq!(ids(&l), [second]);
        assert_eq!(l.space_of(2), Some((d1(), second)));
        assert_eq!(l.space_of(1), Some((d1(), second)));
    }

    #[test]
    fn bar_texts() {
        let expanded = BarLine {
            expanded: true,
            shown: 1,
            labels: vec!["Desktop".into(), "Notepad".into()],
            ids: vec![SpaceId(3), SpaceId(8)],
            previews: vec![r(-900, 12, -785, 98), r(-761, 12, -646, 98)],
            plus: Some(r(-64, 35, -24, 75)),
            windows: vec![vec![0x1a, 0x2b], vec![0x3c]],
        };
        assert_eq!(
            bar_text(r"\\.\DISPLAY2", &expanded),
            r"bar screen=\\.\DISPLAY2 expanded=true shown=1 labels=Desktop|Notepad ids=3|8 previews=-900,12,-785,98;-761,12,-646,98 plus=-64,35,-24,75 windows=0x1a,0x2b|0x3c"
        );
        let collapsed = BarLine {
            expanded: false,
            shown: 0,
            labels: vec!["Desktop".into()],
            ids: vec![SpaceId(0)],
            previews: vec![r(464, 5, 560, 27), r(570, 5, 666, 27)],
            plus: None,
            windows: vec![vec![], vec![0x4d]],
        };
        assert_eq!(
            bar_text(r"\\.\DISPLAY1", &collapsed),
            r"bar screen=\\.\DISPLAY1 expanded=false shown=0 labels=Desktop ids=0 previews=464,5,560,27;570,5,666,27 plus=none windows=|0x4d"
        );
    }

    #[test]
    fn nearest_looks_within_45_degrees() {
        let at = |x: i32, y: i32| r(x - 10, y - 10, x + 10, y + 10);
        let among = [
            (1, at(100, 0)),
            (2, at(50, 60)),
            (3, at(0, -200)),
            (4, at(-30, 20)),
            (5, at(300, 10)),
        ];
        assert_eq!(nearest(at(0, 0), Key::Right, &among), Some(1));
        assert_eq!(nearest(at(0, 0), Key::Down, &among), Some(2));
        assert_eq!(nearest(at(0, 0), Key::Up, &among), Some(3));
        assert_eq!(nearest(at(0, 0), Key::Left, &among), Some(4));
        assert_eq!(nearest(at(0, 0), Key::Tab, &among), None);
        assert_eq!(nearest(at(300, 10), Key::Right, &among), None);
    }

    #[test]
    fn log_texts() {
        let snap = two_screens();
        assert_eq!(rect_text(r(-1024, 0, -10, 700)), "-1024,0,-10,700");
        assert_eq!(
            card_text(r"\\.\DISPLAY2", 0x1a2b, r(-900, 120, -300, 520)),
            r"card screen=\\.\DISPLAY2 hwnd=0x1a2b at=-900,120,-300,520"
        );
        let cases = [
            (
                Ask::Show {
                    screen: 1,
                    space: 0,
                },
                r"ask show screen=\\.\DISPLAY2 space=0",
            ),
            (
                Ask::Activate {
                    hwnd: 0x10,
                    screen: 0,
                    space: 1,
                },
                r"ask activate hwnd=0x10 screen=\\.\DISPLAY1 space=1",
            ),
            (Ask::Restore { hwnd: 0xabc }, "ask restore hwnd=0xabc"),
            (
                Ask::MoveWindow {
                    hwnd: 3,
                    screen: 0,
                    space: 2,
                },
                r"ask move hwnd=0x3 screen=\\.\DISPLAY1 space=2",
            ),
            (
                Ask::NewSpace {
                    screen: 0,
                    with: None,
                },
                r"ask new-space screen=\\.\DISPLAY1 with=none",
            ),
            (
                Ask::NewSpace {
                    screen: 1,
                    with: Some(0x2f),
                },
                r"ask new-space screen=\\.\DISPLAY2 with=0x2f",
            ),
            (
                Ask::RemoveSpace {
                    screen: 0,
                    space: 1,
                },
                r"ask remove-space screen=\\.\DISPLAY1 space=1",
            ),
            (
                Ask::Reorder {
                    screen: 1,
                    from: 2,
                    to: 1,
                },
                r"ask reorder screen=\\.\DISPLAY2 from=2 to=1",
            ),
            (
                Ask::LeaveFullScreen { hwnd: 0x44 },
                "ask leave-fullscreen hwnd=0x44",
            ),
            (Ask::NextApp { back: true }, "ask next-app back=true"),
            (Ask::Close, "ask close"),
            (
                Ask::Show {
                    screen: 7,
                    space: 0,
                },
                "ask show screen=?7 space=0",
            ),
        ];
        for (ask, want) in cases {
            assert_eq!(ask_text(&ask, &snap), want);
        }
    }

    #[test]
    fn hover_rings_and_titles_the_card_but_not_during_a_drag() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        hover(&mut o, Target::Card { screen: 0, hwnd: 1 });
        assert_eq!(o.hovered_card(), Some((0, 1)));
        let card = o.layouts()[0].cards[0].1;
        let scene = o.scene(0);
        assert_eq!(scene.ring, Some(card));
        let band = title_band(card, o.layouts()[0].covered, 1.0);
        assert_eq!(scene.title, Some((band, "window 1".to_owned())));
        assert!(o.scene(1).ring.is_none() && o.scene(1).title.is_none());
        start_drag(&mut o, 1);
        assert_eq!(o.hovered_card(), None);
        assert!(o.scene(0).ring.is_none() && o.scene(0).title.is_none());
        // App windows rings its cards too.
        let mut apps = Overview::open(Mode::AppWindows, two_screens());
        hover(&mut apps, Target::Card { screen: 1, hwnd: 3 });
        assert_eq!(apps.scene(1).ring, Some(apps.layouts()[1].cards[0].1));
    }

    #[test]
    fn a_window_without_a_title_gets_no_pill() {
        let mut snap = two_screens();
        snap.screens[0].spaces[0].windows[0].title = String::new();
        let mut o = Overview::open(Mode::Mission, snap);
        hover(&mut o, Target::Card { screen: 0, hwnd: 1 });
        let scene = o.scene(0);
        assert!(scene.ring.is_some() && scene.title.is_none());
    }

    #[test]
    fn title_band_sits_under_the_card_inside_the_work_area() {
        let work = r(0, 0, 1000, 700);
        assert_eq!(
            title_band(r(100, 100, 400, 300), work, 1.0),
            r(100, 310, 400, 334)
        );
        assert_eq!(
            title_band(r(100, 100, 400, 300), work, 1.5),
            r(100, 315, 400, 351)
        );
        // Low on the screen it rises to stay inside; it never leaves the sides.
        assert_eq!(
            title_band(r(-20, 500, 1100, 690), work, 1.0),
            r(0, 676, 1000, 700)
        );
    }

    #[test]
    fn a_dragged_card_lifts_on_the_pointers_screen_and_hides_at_home() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        assert_eq!(o.stack(0), Stack::default());
        start_drag(&mut o, 2);
        let (_, moved) = o.dragged().unwrap();
        let home = o.stack(0);
        assert_eq!((home.hidden, home.lifted), (vec![2], vec![(2, moved)]));
        assert_eq!(o.stack(1), Stack::default());
        // Onto the other screen: lifted there instead, still hidden at home.
        o.step(Input::Move(-500, 400));
        let (_, there) = o.dragged().unwrap();
        let (home, other) = (o.stack(0), o.stack(1));
        assert_eq!((home.hidden, home.lifted), (vec![2], vec![]));
        assert_eq!((other.hidden, other.lifted), (vec![], vec![(2, there)]));
        // Below every work area (the taskbar): the nearest screen keeps it.
        o.step(Input::Move(300, 760));
        assert_eq!(o.stack(0).lifted.len(), 1);
        assert!(o.stack(1).lifted.is_empty());
        o.step(Input::Key(Key::Esc));
        assert_eq!(
            (o.stack(0), o.stack(1)),
            (Stack::default(), Stack::default())
        );
    }

    #[test]
    fn a_card_dropped_away_stays_hidden_till_the_next_snapshot() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        start_drag(&mut o, 2);
        o.step(Input::Move(512, STRIP_DIP));
        let (x, y) = centre_of(
            &o,
            Target::Preview {
                screen: 0,
                space: 1,
            },
        );
        o.step(Input::Move(x, y));
        assert_eq!(o.step(Input::Release(x, y)).len(), 1);
        let stack = o.stack(0);
        assert_eq!((stack.hidden, stack.lifted), (vec![2], vec![]));
        o.step(Input::Snapshot(snap.clone()));
        assert!(o.stack(0).hidden.is_empty());
        // Dropped where nothing takes it: back at once.
        let mut o = Overview::open(Mode::Mission, snap);
        start_drag(&mut o, 2);
        let (x, y) = empty_point(&o, 0);
        o.step(Input::Move(x, y));
        assert!(o.step(Input::Release(x, y)).is_empty());
        let stack = o.stack(0);
        assert!(stack.hidden.is_empty() && stack.lifted.is_empty());
    }

    #[test]
    fn an_enlarged_card_lifts_and_its_ring_follows_it() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        hover(&mut o, Target::Card { screen: 0, hwnd: 1 });
        o.step(Input::Key(Key::Space));
        let (_, at) = o.enlarged().unwrap();
        let stack = o.stack(0);
        assert_eq!((stack.hidden, stack.lifted), (vec![1], vec![(1, at)]));
        assert_eq!(o.scene(0).ring, Some(at));
        assert_eq!(o.stack(1), Stack::default());
        // A drag ends Quick Look, so the window is lifted once.
        start_drag(&mut o, 2);
        assert!(o.enlarged().is_none());
        assert_eq!(o.stack(0).lifted.len(), 1);
    }

    #[test]
    fn space_during_a_drag_enlarges_nothing() {
        let mut o = Overview::open(Mode::Mission, two_screens());
        start_drag(&mut o, 2);
        assert!(o.step(Input::Key(Key::Space)).is_empty());
        assert!(o.enlarged().is_none());
        assert_eq!(o.stack(0).lifted.len(), 1);
        o.step(Input::Key(Key::Esc));
        assert!(o.enlarged().is_none());
        // A preview drag too.
        let mut o = Overview::open(Mode::Mission, with_n_spaces(two_screens(), 0, 2));
        expand(&mut o, 0);
        hover(&mut o, Target::Card { screen: 0, hwnd: 1 });
        let (x, y) = centre_of(
            &o,
            Target::Preview {
                screen: 0,
                space: 0,
            },
        );
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + 30, y));
        o.step(Input::Key(Key::Space));
        assert!(o.enlarged().is_none());
    }

    #[test]
    fn a_dragged_preview_follows_sideways_within_the_row() {
        let mut o = Overview::open(Mode::Mission, with_n_spaces(two_screens(), 0, 3));
        expand(&mut o, 0);
        let rest = o.stack(0);
        let minis = o.layouts()[0].minis.clone();
        let previews = o.layouts()[0].bar.clone().unwrap().previews;
        let all: Vec<Mini> = minis.iter().flatten().copied().collect();
        assert_eq!((rest.minis, rest.top.len()), (all, 0));
        let (x, y) = centre_of(
            &o,
            Target::Preview {
                screen: 0,
                space: 1,
            },
        );
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + 30, y));
        assert_eq!(o.dragged_preview(), Some((0, 1, 30)));
        let moved = o.stack(0);
        let want: Vec<Mini> = minis[1]
            .iter()
            .map(|m| Mini {
                at: shifted(m.at, 30),
                ..*m
            })
            .collect();
        let others: Vec<Mini> = [&minis[0], &minis[2]]
            .into_iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!((moved.top, moved.minis), (want, others));
        let scene = o.scene(0);
        let bar = o.layouts()[0].bar.clone().unwrap();
        assert_eq!(scene.labels[1].0, shifted(bar.labels[1], 30));
        assert_eq!(scene.labels[0].0, bar.labels[0]);
        // Kept within the row of previews, either way.
        o.step(Input::Move(x + 5000, y));
        assert_eq!(
            o.dragged_preview().map(|d| d.2),
            Some(previews[2].right - previews[1].right)
        );
        o.step(Input::Move(x - 5000, y));
        assert_eq!(
            o.dragged_preview().map(|d| d.2),
            Some(previews[0].left - previews[1].left)
        );
        // The shown preview's border goes with it.
        let mut o = Overview::open(Mode::Mission, with_n_spaces(two_screens(), 0, 2));
        expand(&mut o, 0);
        let (x, y) = centre_of(
            &o,
            Target::Preview {
                screen: 0,
                space: 0,
            },
        );
        o.step(Input::Press(x, y));
        o.step(Input::Move(x + 20, y));
        let border = o.layouts()[0].bar.clone().unwrap().previews[0];
        assert_eq!(o.scene(0).border, Some(shifted(border, 20)));
        o.step(Input::Key(Key::Esc));
        assert_eq!(o.dragged_preview(), None);
        assert!(o.stack(0).top.is_empty());
    }

    #[test]
    fn hover_cards_and_enlarge_texts() {
        assert_eq!(
            cards_text(r"\\.\DISPLAY1", 0),
            r"cards screen=\\.\DISPLAY1 n=0"
        );
        assert_eq!(hover_text(0x2a), "hover hwnd=0x2a");
        assert_eq!(
            enlarge_text(0x2a, r(10, 20, 630, 500)),
            "enlarge hwnd=0x2a at=10,20,630,500"
        );
    }

    #[test]
    fn frame_at_starts_at_from_and_lands_on_to() {
        let (a, b) = (r(100, 200, 500, 500), r(20, 40, 220, 190));
        assert_eq!(frame_at(a, b, 0), a);
        assert_eq!(frame_at(a, b, ANIM_MS), b);
        assert_eq!(frame_at(a, b, ANIM_MS + 50), b);
        let frames: Vec<Rect> = (0..=ANIM_MS)
            .step_by(10)
            .map(|t| frame_at(a, b, t))
            .collect();
        assert!(crate::motion::monotonic(&frames, a, b), "{frames:?}");
    }

    #[test]
    fn motion_flies_a_part_from_its_start_and_lands() {
        let (from, to) = (r(0, 0, 400, 300), r(100, 100, 300, 250));
        let card = Part::Card(1);
        let mut m = Motion::new(false);
        assert!(m.aim(card, to, from, 1000));
        assert_eq!(m.at(card, 1000), Some(from));
        assert!(m.moving(1000 + ANIM_MS - 1));
        assert_eq!(m.at(card, 1000 + ANIM_MS), Some(to));
        assert!(!m.moving(1000 + ANIM_MS));
        // There already: no motion, none restarted.
        assert!(!m.aim(card, to, from, 2000));
        assert!(!m.moving(2000));
        assert_eq!(m.at(Part::Card(2), 2000), None);
        // A part new and already in place does not move either.
        assert!(!m.aim(Part::Card(3), to, to, 2000));
    }

    #[test]
    fn motion_retargets_from_where_a_part_shows() {
        let (a, b, c) = (
            r(0, 0, 400, 300),
            r(500, 400, 700, 550),
            r(0, 400, 200, 550),
        );
        let card = Part::Card(1);
        let mut m = Motion::new(false);
        assert!(m.aim(card, b, a, 0));
        let mid = m.at(card, 120).unwrap();
        assert!(mid != a && mid != b, "{mid:?}");
        // Still heading there: not restarted from the old ends.
        assert!(!m.aim(card, b, a, 120));
        assert_eq!(m.at(card, ANIM_MS), Some(b));
        let mut m = Motion::new(false);
        m.aim(card, b, a, 0);
        let mid = m.at(card, 120).unwrap();
        assert!(m.aim(card, c, a, 120));
        assert_eq!(m.at(card, 120), Some(mid));
        assert!(m.moving(120 + ANIM_MS - 1));
        assert_eq!(m.at(card, 120 + ANIM_MS), Some(c));
        assert!(!m.moving(120 + ANIM_MS));
    }

    #[test]
    fn a_restart_plays_every_path_again_from_its_start() {
        let (a, b) = (r(0, 0, 400, 300), r(500, 400, 700, 550));
        let card = Part::Card(1);
        let mut m = Motion::new(false);
        m.aim(card, b, a, 4);
        m.aim(Part::Rest, level(255), level(0), 4);
        // Shown and focused only 500 ms on: nobody has seen the open's animation yet.
        m.restart(500);
        assert_eq!(m.at(card, 500), Some(a));
        assert_eq!(m.at(Part::Rest, 500), Some(level(0)));
        let mid = m.at(card, 500 + ANIM_MS / 2).unwrap();
        assert!(mid != a && mid != b, "{mid:?}");
        assert!(m.moving(500 + ANIM_MS - 1));
        assert_eq!(m.at(card, 500 + ANIM_MS), Some(b));
        assert!(!m.moving(500 + ANIM_MS));
        let mut instant = Motion::new(true);
        instant.aim(card, b, a, 4);
        instant.restart(500);
        assert_eq!(instant.at(card, 500), Some(b));
        assert!(!instant.moving(500));
    }

    #[test]
    fn instant_motion_lands_in_one_frame_and_a_snap_never_moves() {
        let (from, to) = (r(0, 0, 400, 300), r(100, 100, 300, 250));
        let mut m = Motion::new(true);
        assert!(m.aim(Part::Card(1), to, from, 0));
        assert_eq!(m.at(Part::Card(1), 0), Some(to));
        assert!(!m.moving(0));
        let mut m = Motion::new(false);
        m.aim(Part::Card(1), to, from, 0);
        m.snap(Part::Card(1), from, 50);
        assert_eq!(m.at(Part::Card(1), 50), Some(from));
        assert!(!m.moving(50));
        // An opacity is a level.
        assert!(m.aim(Part::Rest, level(255), level(0), 0));
        assert_eq!(m.at(Part::Rest, 0), Some(level(0)));
        assert_eq!(m.at(Part::Rest, ANIM_MS), Some(level(255)));
        // Turned instant mid-flight: the next aim lands at once.
        m.set_instant(true);
        assert!(m.aim(Part::Rest, level(0), level(255), 100));
        assert_eq!(m.at(Part::Rest, 100), Some(level(0)));
    }

    #[test]
    fn a_ring_waits_for_its_card_and_not_for_a_preview() {
        let (a, b) = (r(0, 0, 400, 300), r(500, 400, 700, 550));
        let card = |p| matches!(p, Part::Card(_));
        let mut m = Motion::new(false);
        m.aim(Part::Mini(SpaceId(1), Source::Desktop), b, a, 0);
        assert!(m.moving(10) && !m.any_moving(10, card));
        m.aim(Part::Card(1), b, a, 0);
        assert!(m.any_moving(10, card));
        assert!(!m.any_moving(ANIM_MS, card));
    }

    #[test]
    fn a_screen_shows_the_shown_spaces_windows_or_the_asked_ones() {
        let frame = r(10, 10, 210, 110);
        let mut full = full(9, 9, "App");
        full.seen = vec![(9, frame)];
        let mut snap = with_spaces(two_screens(), 0, &[full]);
        let shown = snap.screens[0].shown;
        snap.screens[0].spaces[shown].seen = vec![(7, frame), (6, frame)];
        let o = Overview::open(Mode::Mission, snap);
        assert_eq!(o.seen_on(0, None), [(7, frame), (6, frame)]);
        assert_eq!(o.seen_on(0, Some(1)), [(9, frame)]);
        assert_eq!(o.seen_on(0, Some(5)), []);
        assert_eq!(o.seen_on(5, None), []);
    }

    #[test]
    fn a_space_clicked_in_the_bar_slides_in_from_its_side() {
        let mut snap = with_n_spaces(two_screens(), 0, 3);
        snap.screens[0].shown = 1;
        let o = Overview::open(Mode::Mission, snap.clone());
        // Right of the shown one, left of it, the shown one, none.
        assert_eq!(o.slides_from(0, Some(2)), 1024);
        assert_eq!(o.slides_from(0, Some(0)), -1024);
        assert_eq!(o.slides_from(0, Some(1)), 0);
        assert_eq!(o.slides_from(0, None), 0);
        // The other screen shows what it showed.
        assert_eq!(o.slides_from(1, None), 0);
        assert_eq!(o.slides_from(9, Some(2)), 0);
        // App windows shows every space's cards at once: nothing to slide past.
        let app = Overview::open(Mode::AppWindows, snap);
        assert_eq!(app.slides_from(0, Some(2)), 0);
        // Side by side all the way: what goes and what comes stay one screen apart.
        let (card, home) = (r(100, 100, 300, 200), r(60, 80, 460, 380));
        let mut m = Motion::new(false);
        m.aim(Part::Card(1), shifted(card, -1024), card, 0);
        m.aim(Part::Card(2), home, shifted(home, 1024), 0);
        for t in (0..=ANIM_MS).step_by(20) {
            let (goes, comes) = (
                m.at(Part::Card(1), t).unwrap(),
                m.at(Part::Card(2), t).unwrap(),
            );
            assert_eq!(
                comes.left - home.left - (goes.left - card.left),
                1024,
                "{t}"
            );
            assert_eq!((goes.top, comes.top), (card.top, home.top));
        }
    }

    #[test]
    fn a_click_goes_to_the_space_it_shows() {
        let show = Ask::Show {
            screen: 1,
            space: 2,
        };
        assert_eq!(goes_to(&[show, Ask::Close]), Some((1, 2)));
        let activate = Ask::Activate {
            hwnd: 5,
            screen: 0,
            space: 1,
        };
        assert_eq!(goes_to(&[activate, Ask::Close]), Some((0, 1)));
        assert_eq!(goes_to(&[Ask::Close]), None);
    }

    #[test]
    fn frames_text_lists_each_rect() {
        assert_eq!(
            frames_text(0x2a, &[r(1, 2, 3, 4), r(5, 6, 7, 8)]),
            "frames hwnd=0x2a at=1,2,3,4;5,6,7,8"
        );
    }

    #[test]
    fn a_dropped_preview_stays_where_it_was_dropped_till_the_snapshot() {
        let snap = with_n_spaces(two_screens(), 0, 3);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        expand(&mut o, 0);
        let bar = o.layouts()[0].bar.clone().unwrap();
        let first = Target::Preview {
            screen: 0,
            space: 0,
        };
        let last = Target::Preview {
            screen: 0,
            space: 2,
        };
        let dx = centre_of(&o, last).0 - centre_of(&o, first).0;
        assert_eq!(
            drag_preview(&mut o, 0, 0, 2),
            [Ask::Reorder {
                screen: 0,
                from: 0,
                to: 2
            }]
        );
        let top = o.stack(0).top;
        let want: Vec<Mini> = o.layouts()[0].minis[0]
            .iter()
            .map(|m| Mini {
                at: shifted(m.at, dx),
                ..*m
            })
            .collect();
        assert_eq!(top, want);
        assert!(top.iter().all(|m| m.space == SpaceId(0)), "{top:?}");
        assert_eq!(o.scene(0).labels[0].0, shifted(bar.labels[0], dx));
        // A snapshot from before the reorder leaves it where it was let go.
        o.step(Input::Snapshot(snap.clone()));
        assert_eq!(o.stack(0).top, want);
        let mut moved = snap.clone();
        let spaces = &mut moved.screens[0].spaces;
        let first = spaces.remove(0);
        spaces.insert(2, first);
        o.step(Input::Snapshot(moved));
        assert!(o.stack(0).top.is_empty());
        assert_eq!(o.scene(0).labels[0].0, bar.labels[0]);
    }

    #[test]
    fn a_dropped_preview_whose_reorder_never_shows_goes_back() {
        let snap = with_n_spaces(two_screens(), 0, 3);
        let mut o = Overview::open(Mode::Mission, snap.clone());
        expand(&mut o, 0);
        o.step(Input::Tick(100));
        assert_eq!(drag_preview(&mut o, 0, 0, 2).len(), 1);
        assert!(!o.stack(0).top.is_empty());
        o.step(Input::Snapshot(snap));
        o.step(Input::Tick(100 + DROP_WAIT_MS - 1));
        assert!(!o.stack(0).top.is_empty());
        o.step(Input::Tick(100 + DROP_WAIT_MS));
        assert!(o.stack(0).top.is_empty());
    }

    #[test]
    fn keys_read_as_the_overview_reads_them() {
        assert_eq!(key_of(0x1B, false, false, false), Some(Key::Esc));
        assert_eq!(key_of(0x1B, false, true, false), None);
        assert_eq!(key_of(0x1B, true, false, false), None);
        assert_eq!(key_of(0x25, false, true, false), Some(Key::Left));
        assert_eq!(key_of(0x09, false, false, true), Some(Key::BackTab));
        assert_eq!(key_of(0x09, false, false, false), Some(Key::Tab));
        // Alt from the hook (left, right) and from a window, down once and up.
        for alt in [0x12, 0xA4, 0xA5] {
            assert_eq!(key_of(alt, false, false, false), Some(Key::Alt(true)));
            assert_eq!(key_of(alt, false, true, false), None);
            assert_eq!(key_of(alt, true, true, false), Some(Key::Alt(false)));
        }
        assert_eq!(key_of(0x41, false, false, false), None);
    }

    fn generation(generation: u64) -> Snapshot {
        Snapshot {
            generation,
            ..two_screens()
        }
    }

    #[test]
    fn an_ask_resolves_through_the_newest_snapshot_only() {
        let mut sent = Sent::new();
        assert_eq!(sent.resolve(1).err(), Some(Dropped::Unknown));
        sent.push(generation(1));
        sent.push(generation(2));
        assert_eq!(sent.newest(), 2);
        assert_eq!(sent.resolve(2).map(|s| s.generation), Ok(2));
        // A snapshot went out after the one the ask was made on: what it meant may have moved.
        assert_eq!(sent.resolve(1).err(), Some(Dropped::Stale { newest: 2 }));
        for g in 3..=20 {
            sent.push(generation(g));
        }
        assert_eq!(sent.resolve(1).err(), Some(Dropped::Stale { newest: 20 }));
        // Kept a while, for the line that says what was dropped.
        assert_eq!(sent.get(19).map(|s| s.generation), Some(19));
        assert!(sent.get(1).is_none());
        // Never sent.
        assert_eq!(sent.resolve(21).err(), Some(Dropped::Unknown));
    }

    #[test]
    fn a_stale_ask_says_what_it_was() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let ask = Ask::Show {
            screen: 0,
            space: 1,
        };
        assert_eq!(
            dropped_text(&ask, Some(&snap), 3, 5),
            r"ask dropped: stale show screen=\\.\DISPLAY1 space=1 generation=3 newest=5"
        );
        assert_eq!(
            dropped_text(&ask, None, 3, 12),
            "ask dropped: stale show screen=?0 space=1 generation=3 newest=12"
        );
    }

    #[test]
    fn a_hidden_spaces_window_that_changed_wants_a_fresh_snapshot() {
        let mut snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let mut hidden = window(8, r(0, 0, 100, 100));
        hidden.minimized = true;
        snap.screens[0].spaces[1].windows = vec![window(5, r(0, 0, 100, 100)), hidden];
        let same = |h: isize| Look {
            exists: true,
            visible: true,
            minimized: h == 8,
        };
        assert!(!windows_changed(&snap, same));
        // Closed on a space not shown.
        let gone = |h: isize| Look {
            exists: h != 5,
            ..same(h)
        };
        assert!(windows_changed(&snap, gone));
        // Hidden by its app.
        let hid = |h: isize| Look {
            visible: h != 5,
            ..same(h)
        };
        assert!(windows_changed(&snap, hid));
        // A minimized one restored.
        let restored = |h: isize| Look {
            minimized: false,
            ..same(h)
        };
        assert!(windows_changed(&snap, restored));
    }

    #[test]
    fn only_a_preview_that_changes_the_shown_space_moves_the_foreground_there() {
        let snap = with_spaces(two_screens(), 0, &[normal(7)]);
        let show = |screen, space| [Ask::Show { screen, space }, Ask::Close];
        assert_eq!(
            shown_changed(&show(0, 1), &snap).as_deref(),
            Some(r"\\.\DISPLAY1")
        );
        // The space already shown: the foreground (the desktop, say) stays.
        assert_eq!(shown_changed(&show(0, 0), &snap), None);
        assert_eq!(shown_changed(&show(1, 0), &snap), None);
        assert_eq!(shown_changed(&[Ask::Close], &snap), None);
    }
}
