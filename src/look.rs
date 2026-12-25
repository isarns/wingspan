//! What the tray icon and its flyout say and show; no Windows calls, so tested anywhere.

use crate::settings::Animation;

// The menu's commands (`WM_COMMAND`'s `wParam`); the flyout runs them too, the driver posts them.
pub const CMD_ENABLED: u16 = 100;
pub const CMD_ANIM_MAC: u16 = 101;
pub const CMD_ANIM_SLIDE: u16 = 102;
pub const CMD_ANIM_OFF: u16 = 103;
pub const CMD_START_AT_LOGIN: u16 = 104;
pub const CMD_CHECK_UPDATES_AUTO: u16 = 105;
pub const CMD_EDIT_EXCLUDED: u16 = 106;
pub const CMD_OPEN_LOG: u16 = 107;
pub const CMD_QUIT: u16 = 108;
pub const CMD_CHECK_NOW: u16 = 109;
/// `Update to vX.Y.Z…`: does something only while a version is offered.
pub const CMD_UPDATE: u16 = 110;
pub const CMD_SHOW_ALL: u16 = 111;
/// Opens [`DOCS`] (the flyout only).
pub const CMD_OPEN_DOCS: u16 = 112;
/// Plus n: toggles the n-th (from 0) `Excluded apps` app (see `settings::excluded_menu`).
pub const CMD_EXCLUDE_FIRST: u16 = 200;

/// The website's docs.
pub const DOCS: &str = "https://isarns.github.io/wingspan/docs/";

/// The pause switch, by the same name in the flyout and the menu.
pub const ENABLED: &str = "Enabled";

/// What the tooltip says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Running,
    /// `Enabled` is unticked.
    Paused,
    /// The desktop API is unreachable: wingspan is idle (PRD section 4).
    Unavailable,
}

impl TrayState {
    pub fn tooltip(self) -> &'static str {
        match self {
            TrayState::Running => "wingspan",
            TrayState::Paused => "wingspan (paused)",
            TrayState::Unavailable => "wingspan: virtual desktops unavailable, see log",
        }
    }
}

/// The icon's picture, one of the exe's icon resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// The logo.
    Working,
    Paused,
    Problem,
    Update,
}

impl Picture {
    /// Its icon resource id (`assets/wingspan.rc`).
    pub fn resource(self) -> u16 {
        match self {
            Picture::Working => 1,
            Picture::Paused => 2,
            Picture::Problem => 3,
            Picture::Update => 4,
        }
    }

    /// For the log: `tray: icon <word>`.
    pub fn word(self) -> &'static str {
        match self {
            Picture::Working => "working",
            Picture::Paused => "paused",
            Picture::Problem => "problem",
            Picture::Update => "update",
        }
    }
}

/// A problem shows first, then a pause, then an update on offer.
pub fn picture(state: TrayState, update_offered: bool) -> Picture {
    match state {
        TrayState::Unavailable => Picture::Problem,
        TrayState::Paused => Picture::Paused,
        TrayState::Running if update_offered => Picture::Update,
        TrayState::Running => Picture::Working,
    }
}

/// A rectangle in device-independent pixels at 100 % scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// The start-at-login switch; `Changing` while the change runs in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    On,
    Off,
    Changing,
}

/// What the flyout shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub version: String,
    /// The offered version, and whether it is being installed (the button is greyed).
    pub offer: Option<(String, bool)>,
    /// Desktops unavailable: a warning line under the header.
    pub problem: bool,
    pub enabled: bool,
    pub animation: Animation,
    /// How many apps are excluded.
    pub excluded: usize,
    pub login: Login,
    pub check_for_updates: bool,
}

/// Something in the flyout that a click or a key acts on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Update,
    Enabled,
    Animation(Animation),
    Excluded,
    StartAtLogin,
    CheckForUpdates,
    ShowAll,
    /// The settings file.
    Settings,
    Docs,
    CheckNow,
    OpenLog,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub target: Target,
    pub area: Area,
}

const WIDTH: f32 = 300.0;
/// The header band at the top: logo, name, version and the Update button.
pub const HEADER: f32 = 58.0;
/// The footer band at the bottom, under a 1 px line: two rows of three buttons ([`FOOTER_ROWS`]).
pub const FOOTER: f32 = 72.0;
const FOOTER_ROWS: [[Target; 3]; 2] = [
    [Target::ShowAll, Target::Settings, Target::Docs],
    [Target::CheckNow, Target::OpenLog, Target::Quit],
];
/// Left edge and width; the first has room for **Show all windows**.
const FOOTER_COLUMNS: [(f32, f32); 3] = [(8.0, 112.0), (124.0, 80.0), (208.0, 84.0)];
const FOOTER_BUTTON: f32 = 28.0;
const INSET: f32 = 12.0;
const GAP: f32 = 6.0;
const ROW: f32 = 40.0;
/// A row with a caption line under its label.
const TALL_ROW: f32 = 52.0;
const PROBLEM: f32 = 32.0;
const PICKER: f32 = 72.0;
const SEGMENT_TOP: f32 = 36.0;
const SEGMENT_H: f32 = 26.0;
/// The header's text column, right of the 28 px logo.
const TEXT_X: f32 = 54.0;
/// Room for **wingspan** in 14 px semibold.
const NAME_W: f32 = 68.0;
/// The Update button never covers the name.
const UPDATE_MIN_X: f32 = TEXT_X + NAME_W + 4.0;
const UPDATE_RIGHT: f32 = WIDTH - 16.0;

/// The Update button's text.
pub fn update_label(version: &str) -> String {
    format!("Update to {version}")
}

/// What a footer button says; `None` for every other part.
pub fn footer_label(target: Target) -> Option<&'static str> {
    match target {
        Target::ShowAll => Some("Show all windows"),
        Target::Settings => Some("Settings"),
        Target::Docs => Some("Docs"),
        Target::CheckNow => Some("Check now"),
        Target::OpenLog => Some("Open log"),
        Target::Quit => Some("Quit"),
        _ => None,
    }
}

/// The Excluded apps row's caption.
pub fn apps_caption(count: usize) -> String {
    if count == 1 {
        "1 app".to_owned()
    } else {
        format!("{count} apps")
    }
}

/// Where the header draws its logo and its two lines of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub logo: Area,
    pub name: Area,
    /// Ends before the Update button; longer text is cut.
    pub version: Area,
}

pub fn header(panel: &Panel) -> Header {
    let (_, spots) = layout(panel);
    let right = spots
        .iter()
        .find(|s| s.target == Target::Update)
        .map_or(UPDATE_RIGHT, |s| s.area.x - 8.0);
    Header {
        logo: Area {
            x: 16.0,
            y: 15.0,
            w: 28.0,
            h: 28.0,
        },
        name: Area {
            x: TEXT_X,
            y: 12.0,
            w: NAME_W,
            h: 19.0,
        },
        version: Area {
            x: TEXT_X,
            y: 31.0,
            w: (right - TEXT_X).max(0.0),
            h: 15.0,
        },
    }
}

fn row(y: f32, h: f32) -> Area {
    Area {
        x: INSET,
        y,
        w: WIDTH - 2.0 * INSET,
        h,
    }
}

fn body_top(panel: &Panel) -> f32 {
    if panel.problem {
        HEADER + PROBLEM + GAP
    } else {
        HEADER
    }
}

/// The whole panel and its targets, top to bottom; the Update button first when offered.
pub fn layout(panel: &Panel) -> (Area, Vec<Spot>) {
    let mut spots = Vec::with_capacity(14);
    let mut add = |target, area| spots.push(Spot { target, area });
    if let Some((version, _)) = &panel.offer {
        // Text width estimated at 5.5 px a character of 11 px Segoe UI, plus padding.
        let w = (20.0 + 5.5 * update_label(version).chars().count() as f32)
            .ceil()
            .min(UPDATE_RIGHT - UPDATE_MIN_X);
        let x = UPDATE_RIGHT - w;
        add(
            Target::Update,
            Area {
                x,
                y: 19.0,
                w,
                h: 24.0,
            },
        );
    }
    let mut y = body_top(panel);
    add(Target::Enabled, row(y, TALL_ROW));
    y += TALL_ROW + GAP;
    let w = (WIDTH - 4.0 * INSET) / 3.0;
    for (i, animation) in [Animation::Mac, Animation::Slide, Animation::Off]
        .into_iter()
        .enumerate()
    {
        let x = 2.0 * INSET + i as f32 * w;
        let segment = Area {
            x,
            y: y + SEGMENT_TOP,
            w,
            h: SEGMENT_H,
        };
        add(Target::Animation(animation), segment);
    }
    y += PICKER + GAP;
    for (target, h) in [
        (Target::Excluded, TALL_ROW),
        (Target::StartAtLogin, ROW),
        (Target::CheckForUpdates, ROW),
    ] {
        add(target, row(y, h));
        y += h + GAP;
    }
    let footer = y - GAP + 10.0;
    let mut y = footer + 6.0;
    for buttons in FOOTER_ROWS {
        for (target, (x, w)) in buttons.into_iter().zip(FOOTER_COLUMNS) {
            let h = FOOTER_BUTTON;
            add(target, Area { x, y, w, h });
        }
        y += FOOTER_BUTTON + 4.0;
    }
    let whole = Area {
        x: 0.0,
        y: 0.0,
        w: WIDTH,
        h: footer + FOOTER,
    };
    (whole, spots)
}

/// The warning line's box, when there is a problem.
pub fn problem_line(panel: &Panel) -> Option<Area> {
    panel.problem.then(|| row(HEADER, PROBLEM))
}

/// The Animation row's card, which holds its label and the three segments.
pub fn picker(panel: &Panel) -> Area {
    row(body_top(panel) + TALL_ROW + GAP, PICKER)
}

pub fn hit(spots: &[Spot], x: f32, y: f32) -> Option<Target> {
    spots
        .iter()
        .find(|s| s.area.contains(x, y))
        .map(|s| s.target)
}

/// Keyboard focus order; the picker is one stop and a greyed Update button none.
pub fn stops(panel: &Panel) -> Vec<Target> {
    let update = matches!(panel.offer, Some((_, false))).then_some(Target::Update);
    update
        .into_iter()
        .chain([
            Target::Enabled,
            Target::Animation(panel.animation),
            Target::Excluded,
            Target::StartAtLogin,
            Target::CheckForUpdates,
        ])
        .chain(FOOTER_ROWS.into_iter().flatten())
        .collect()
}

/// What a click or a key on a part of the flyout does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Runs the menu's command; the flyout stays open.
    Stay(u16),
    /// Closes the flyout, then runs the menu's command.
    Close(u16),
    /// Opens the Excluded apps popup.
    Popup,
    Nothing,
}

/// Switches and the picker stay open, the footer and Update close; a greyed or picked part does nothing.
pub fn action(panel: &Panel, target: Target) -> Action {
    match target {
        Target::Enabled => Action::Stay(CMD_ENABLED),
        Target::Animation(picked) if picked == panel.animation => Action::Nothing,
        Target::Animation(Animation::Mac) => Action::Stay(CMD_ANIM_MAC),
        Target::Animation(Animation::Slide) => Action::Stay(CMD_ANIM_SLIDE),
        Target::Animation(Animation::Off) => Action::Stay(CMD_ANIM_OFF),
        Target::Excluded => Action::Popup,
        Target::StartAtLogin if panel.login == Login::Changing => Action::Nothing,
        Target::StartAtLogin => Action::Stay(CMD_START_AT_LOGIN),
        Target::CheckForUpdates => Action::Stay(CMD_CHECK_UPDATES_AUTO),
        Target::Update if matches!(panel.offer, Some((_, false))) => Action::Close(CMD_UPDATE),
        Target::Update => Action::Nothing,
        Target::ShowAll => Action::Close(CMD_SHOW_ALL),
        Target::Settings => Action::Close(CMD_EDIT_EXCLUDED),
        Target::Docs => Action::Close(CMD_OPEN_DOCS),
        Target::CheckNow => Action::Close(CMD_CHECK_NOW),
        Target::OpenLog => Action::Close(CMD_OPEN_LOG),
        Target::Quit => Action::Close(CMD_QUIT),
    }
}

/// Where `focus` is among `stops` now; the picker is the picker whatever it shows, a gone stop the first.
pub fn focus_index(stops: &[Target], focus: Target) -> usize {
    stops
        .iter()
        .position(|&stop| {
            stop == focus || matches!((stop, focus), (Target::Animation(_), Target::Animation(_)))
        })
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Tab,
    BackTab,
    Left,
    Right,
    /// Space or Enter.
    Activate,
    Escape,
}

/// What a key press does: move the focus to a stop, act, close the flyout, or nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Focus(usize),
    Act(Target),
    Close,
    Nothing,
}

/// `ring`: the focus is already shown; until then a key only shows it.
pub fn on_key(stops: &[Target], focus: usize, ring: bool, key: Key, animation: Animation) -> Step {
    let n = stops.len();
    let focus = focus.min(n.saturating_sub(1));
    let target = stops.get(focus).copied();
    match key {
        Key::Escape => Step::Close,
        _ if n == 0 || !ring => Step::Nothing,
        Key::Tab => Step::Focus((focus + 1) % n),
        Key::BackTab => Step::Focus((focus + n - 1) % n),
        Key::Activate => match target {
            Some(Target::Animation(_)) | None => Step::Nothing,
            Some(target) => Step::Act(target),
        },
        Key::Left | Key::Right => {
            let next = match (animation, key == Key::Right) {
                (Animation::Mac, true) => Some(Animation::Slide),
                (Animation::Slide, true) => Some(Animation::Off),
                (Animation::Slide, false) => Some(Animation::Mac),
                (Animation::Off, false) => Some(Animation::Slide),
                _ => None,
            };
            match (target, next) {
                (Some(Target::Animation(_)), Some(next)) => Step::Act(Target::Animation(next)),
                _ => Step::Nothing,
            }
        }
    }
}

/// Top-left corner for a flyout of `size`: above the icon (or the click), inside `work`.
pub fn place(size: (f32, f32), icon: Option<Area>, click: (f32, f32), work: Area) -> (f32, f32) {
    const MARGIN: f32 = 8.0;
    let (right, top) = icon.map_or(click, |icon| (icon.x + icon.w, icon.y));
    let x = (right - size.0)
        .min(work.x + work.w - MARGIN - size.0)
        .max(work.x + MARGIN);
    let y = (top - MARGIN - size.1)
        .min(work.y + work.h - MARGIN - size.1)
        .max(work.y + MARGIN);
    (x, y)
}

/// Flyout colours as 0xRRGGBB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub panel: u32,
    pub border: u32,
    pub row: u32,
    pub text: u32,
    pub secondary: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub switch_off: u32,
    pub problem_fill: u32,
    pub problem_text: u32,
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            panel: 0x2C2C2C,
            border: 0x3F3F3F,
            row: 0x323232,
            text: 0xFFFFFF,
            secondary: 0xABABAB,
            accent: 0x4CA2F0,
            on_accent: 0x04111F,
            switch_off: 0x9A9A9A,
            problem_fill: 0x433519,
            problem_text: 0xFFD966,
        }
    } else {
        Palette {
            panel: 0xF9F9F9,
            border: 0xE3E3E3,
            row: 0xFBFBFB,
            text: 0x1B1B1B,
            secondary: 0x6B6B6B,
            accent: 0x0F6CBD,
            on_accent: 0xFFFFFF,
            switch_off: 0x8A8A8A,
            problem_fill: 0xFFF4CE,
            problem_text: 0x5C3B00,
        }
    }
}

/// High Contrast keeps the menu, which Windows draws in its own colours.
pub fn left_click_opens_flyout(high_contrast: bool) -> bool {
    !high_contrast
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Animation::{Mac, Off, Slide};
    use Target::*;

    fn panel() -> Panel {
        Panel {
            version: "0.1.0".into(),
            offer: None,
            problem: false,
            enabled: true,
            animation: Off,
            excluded: 2,
            login: Login::Off,
            check_for_updates: true,
        }
    }

    #[test]
    fn layout_has_rows_in_order() {
        let (_, spots) = layout(&panel());
        let t: Vec<_> = spots.iter().map(|s| s.target).collect();
        assert_eq!(
            t,
            [
                Enabled,
                Animation(Mac),
                Animation(Slide),
                Animation(Off),
                Excluded,
                StartAtLogin,
                CheckForUpdates,
                ShowAll,
                Settings,
                Docs,
                CheckNow,
                OpenLog,
                Quit
            ]
        );
    }

    #[test]
    fn offer_adds_update_first_and_problem_pushes_rows_down() {
        let (a, plain) = layout(&panel());
        let (b, more) = layout(&Panel {
            offer: Some(("0.1.1".into(), false)),
            problem: true,
            ..panel()
        });
        assert_eq!(more[0].target, Update);
        assert!(b.h > a.h && more[1].area.y > plain[0].area.y);
    }

    #[test]
    fn hit_finds_targets_and_misses_gaps() {
        let (_, s) = layout(&panel());
        let on = s[0].area;
        assert_eq!(hit(&s, on.x + on.w / 2.0, on.y + on.h / 2.0), Some(Enabled));
        assert_eq!(hit(&s, -1.0, -1.0), None);
    }

    #[test]
    fn keys_move_and_act() {
        let stops = [
            Enabled,
            Animation(Off),
            Excluded,
            StartAtLogin,
            CheckForUpdates,
            CheckNow,
            OpenLog,
            Quit,
        ];
        assert_eq!(
            on_key(&stops, 0, true, Key::Activate, Off),
            Step::Act(Enabled)
        );
        assert_eq!(on_key(&stops, 0, true, Key::Tab, Off), Step::Focus(1));
        assert_eq!(on_key(&stops, 7, true, Key::Tab, Off), Step::Focus(0));
        assert_eq!(on_key(&stops, 0, true, Key::BackTab, Off), Step::Focus(7));
        assert_eq!(
            on_key(&stops, 1, true, Key::Left, Off),
            Step::Act(Animation(Slide))
        );
        assert_eq!(on_key(&stops, 1, true, Key::Right, Off), Step::Nothing);
        assert_eq!(on_key(&stops, 3, true, Key::Escape, Off), Step::Close);
    }

    #[test]
    fn place_stays_on_screen() {
        let work = Area {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1032.0,
        };
        let icon = Area {
            x: 1800.0,
            y: 1040.0,
            w: 24.0,
            h: 24.0,
        };
        let (x, y) = place((300.0, 420.0), Some(icon), (0.0, 0.0), work);
        assert_eq!((x + 300.0, y + 420.0), (1824.0, 1032.0 - 8.0));
        let (x, _) = place(
            (300.0, 420.0),
            Some(Area { x: 1910.0, ..icon }),
            (0.0, 0.0),
            work,
        );
        assert_eq!(x + 300.0, 1920.0 - 8.0);
        let (x, y) = place((300.0, 420.0), None, (100.0, 1050.0), work);
        assert!(x >= 8.0 && y + 420.0 <= 1024.0);
    }

    #[test]
    fn palettes_have_the_chosen_colours() {
        assert_eq!(
            (palette(false).panel, palette(false).accent),
            (0xF9F9F9, 0x0F6CBD)
        );
        assert_eq!(
            (
                palette(true).panel,
                palette(true).accent,
                palette(true).on_accent
            ),
            (0x2C2C2C, 0x4CA2F0, 0x04111F)
        );
    }

    /// WCAG 2 contrast ratio of two 0xRRGGBB colours.
    fn contrast(a: u32, b: u32) -> f64 {
        let luminance = |c: u32| {
            let channel = |shift: u32| {
                let v = f64::from((c >> shift) & 0xFF) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn palettes_are_readable() {
        assert_eq!(
            (palette(false).secondary, palette(true).secondary),
            (0x6B6B6B, 0xABABAB)
        );
        for dark in [false, true] {
            let p = palette(dark);
            for (fg, bg, least) in [
                (p.text, p.panel, 4.5),
                (p.text, p.row, 4.5),
                (p.secondary, p.panel, 4.5),
                (p.secondary, p.row, 4.5),
                (p.on_accent, p.accent, 4.5),
                (p.problem_text, p.problem_fill, 4.5),
                (p.switch_off, p.panel, 3.0),
                (p.switch_off, p.row, 3.0),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= least,
                    "dark={dark} {fg:06X} on {bg:06X}: {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn high_contrast_opens_the_menu() {
        assert!(left_click_opens_flyout(false));
        assert!(!left_click_opens_flyout(true));
    }

    #[test]
    fn stops_follow_focus_order_and_skip_a_greyed_update() {
        let rest = [
            Enabled,
            Animation(Slide),
            Excluded,
            StartAtLogin,
            CheckForUpdates,
            ShowAll,
            Settings,
            Docs,
            CheckNow,
            OpenLog,
            Quit,
        ];
        let p = Panel {
            animation: Slide,
            ..panel()
        };
        assert_eq!(stops(&p), rest);
        let offered = Panel {
            offer: Some(("0.1.1".into(), false)),
            ..p.clone()
        };
        assert_eq!(stops(&offered)[0], Update);
        assert_eq!(stops(&offered)[1..], rest);
        let updating = Panel {
            offer: Some(("0.1.1".into(), true)),
            ..p
        };
        assert_eq!(stops(&updating), rest);
    }

    #[test]
    fn the_first_key_only_shows_the_focus() {
        let stops = [Update, Enabled, Animation(Mac), Quit];
        for key in [Key::Activate, Key::Tab, Key::BackTab, Key::Left, Key::Right] {
            for focus in 0..stops.len() {
                assert_eq!(on_key(&stops, focus, false, key, Mac), Step::Nothing);
            }
        }
        assert_eq!(
            on_key(&stops, 0, true, Key::Activate, Mac),
            Step::Act(Update)
        );
        assert_eq!(on_key(&stops, 0, false, Key::Escape, Mac), Step::Close);
    }

    #[test]
    fn keys_stop_at_the_picker_ends_and_survive_odd_input() {
        let stops = [Enabled, Animation(Mac), Quit];
        assert_eq!(
            on_key(&stops, 1, true, Key::Right, Mac),
            Step::Act(Animation(Slide))
        );
        assert_eq!(on_key(&stops, 1, true, Key::Left, Mac), Step::Nothing);
        assert_eq!(
            on_key(&stops, 1, true, Key::Right, Slide),
            Step::Act(Animation(Off))
        );
        assert_eq!(on_key(&stops, 1, true, Key::Activate, Mac), Step::Nothing);
        assert_eq!(on_key(&stops, 0, true, Key::Left, Mac), Step::Nothing);
        assert_eq!(on_key(&stops, 99, true, Key::Tab, Mac), Step::Focus(0));
        assert_eq!(
            on_key(&stops, 99, true, Key::Activate, Mac),
            Step::Act(Quit)
        );
        assert_eq!(on_key(&[], 0, true, Key::Tab, Mac), Step::Nothing);
        assert_eq!(on_key(&[], 0, true, Key::Activate, Mac), Step::Nothing);
        assert_eq!(on_key(&[], 0, true, Key::Escape, Mac), Step::Close);
    }

    #[test]
    fn spots_and_drawn_parts_fit_the_panel_without_overlap() {
        let inside = |outer: Area, a: Area| {
            a.x >= outer.x
                && a.y >= outer.y
                && a.x + a.w <= outer.x + outer.w
                && a.y + a.h <= outer.y + outer.h
        };
        let overlap = |a: Area, b: Area| {
            a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
        };
        let offered = Panel {
            offer: Some(("0.1.0-rc.10".into(), true)),
            problem: true,
            ..panel()
        };
        for p in [panel(), offered] {
            let (whole, spots) = layout(&p);
            assert_eq!(whole.w, 300.0);
            for (i, s) in spots.iter().enumerate() {
                assert!(inside(whole, s.area), "{s:?}");
                assert!(spots[i + 1..].iter().all(|o| !overlap(s.area, o.area)));
                assert_eq!(hit(&spots, s.area.x, s.area.y), Some(s.target));
            }
            let card = picker(&p);
            assert!(inside(whole, card));
            for s in &spots {
                assert_eq!(matches!(s.target, Animation(_)), inside(card, s.area));
            }
            let on = spots.iter().find(|s| s.target == Enabled).map(|s| s.area.y);
            match problem_line(&p) {
                Some(line) => {
                    assert!(p.problem && line.y >= HEADER && Some(line.y + line.h) < on);
                    assert!(spots.iter().all(|s| !overlap(line, s.area)));
                }
                None => assert!(!p.problem),
            }
            let header = Area { h: HEADER, ..whole };
            let footer = Area {
                y: whole.h - FOOTER,
                h: FOOTER,
                ..whole
            };
            assert!(!overlap(card, header) && !overlap(card, footer));
            for s in &spots {
                assert_eq!(s.target == Update, inside(header, s.area), "{s:?}");
                let foot = footer_label(s.target).is_some();
                assert_eq!(foot, inside(footer, s.area), "{s:?}");
            }
        }
    }

    #[test]
    fn footer_buttons_are_a_grid_with_room_for_their_labels() {
        let (whole, spots) = layout(&panel());
        let foot: Vec<_> = spots
            .iter()
            .filter_map(|s| footer_label(s.target).map(|label| (label, s.area)))
            .collect();
        assert_eq!(
            foot.iter().map(|&(label, _)| label).collect::<Vec<_>>(),
            [
                "Show all windows",
                "Settings",
                "Docs",
                "Check now",
                "Open log",
                "Quit"
            ]
        );
        for &(label, a) in &foot {
            // 12 px Segoe UI: 6 px a character on average, and 6 px on each side.
            let needs = 6.0 * label.chars().count() as f32 + 12.0;
            assert!(a.w >= needs, "{label}: {} px, needs {needs}", a.w);
        }
        let (top, bottom) = foot.split_at(3);
        for ((_, a), (_, b)) in top.iter().zip(bottom) {
            assert_eq!((a.x, a.w, a.h), (b.x, b.w, b.h), "a column");
            assert!(b.y >= a.y + a.h);
        }
        for row in [top, bottom] {
            assert!(row.iter().all(|(_, a)| a.y == row[0].1.y), "a row");
        }
        let (first, last) = (foot[0].1, foot[5].1);
        assert_eq!(first.x, whole.w - (last.x + last.w), "even margins");
        assert_eq!(
            first.y - (whole.h - FOOTER),
            whole.h - (last.y + last.h),
            "even above and below"
        );
    }

    #[test]
    fn hit_misses_the_gap_between_rows() {
        let p = panel();
        let (_, s) = layout(&p);
        let on = s[0].area;
        let card = picker(&p);
        let gap_y = (on.y + on.h + card.y) / 2.0;
        assert!(on.y + on.h < gap_y && gap_y < card.y);
        assert_eq!(hit(&s, on.x + on.w / 2.0, gap_y), None);
        // Inside the card, above the segments: its label, which does nothing.
        assert_eq!(hit(&s, card.x + 20.0, card.y + 10.0), None);
    }

    #[test]
    fn a_long_offer_keeps_the_update_button_on_the_panel_and_off_the_name() {
        let (whole, s) = layout(&Panel {
            offer: Some(("1.0.0-a-very-long-prerelease-name.123456789".into(), false)),
            ..panel()
        });
        let update = s[0];
        assert_eq!(update.target, Update);
        let h = header(&Panel {
            offer: Some(("1.0.0-a-very-long-prerelease-name.123456789".into(), false)),
            ..panel()
        });
        assert!(update.area.x >= h.name.x + h.name.w, "{update:?} {h:?}");
        assert!(update.area.w > 0.0 && update.area.x + update.area.w <= whole.w - 16.0);
    }

    #[test]
    fn header_cuts_the_version_before_the_update_button() {
        let plain = header(&panel());
        let offered = Panel {
            offer: Some(("0.1.1".into(), false)),
            ..panel()
        };
        let (_, s) = layout(&offered);
        let cut = header(&offered);
        assert_eq!(plain.logo, cut.logo);
        assert!(plain.version.w > cut.version.w);
        assert!(cut.version.x + cut.version.w <= s[0].area.x);
        assert!(cut.name.x >= plain.logo.x + plain.logo.w);
        assert!(plain.version.y >= plain.name.y + plain.name.h);
        assert!(plain.version.y + plain.version.h <= HEADER);
    }

    #[test]
    fn focus_is_found_again_by_target() {
        let offered = Panel {
            offer: Some(("0.1.1".into(), false)),
            ..panel()
        };
        let with = stops(&offered);
        let without = stops(&panel());
        assert_eq!(focus_index(&with, Excluded), 3);
        assert_eq!(focus_index(&without, Excluded), 2);
        // The picker moved on: still the picker.
        assert_eq!(focus_index(&without, Animation(Mac)), 1);
        // The Update button went: the first stop.
        assert_eq!(focus_index(&without, Update), 0);
        assert_eq!(focus_index(&[], Quit), 0);
    }

    #[test]
    fn actions_run_the_menus_commands() {
        let p = panel();
        assert_eq!(action(&p, Enabled), Action::Stay(CMD_ENABLED));
        assert_eq!(action(&p, Animation(Mac)), Action::Stay(CMD_ANIM_MAC));
        assert_eq!(action(&p, Animation(Slide)), Action::Stay(CMD_ANIM_SLIDE));
        assert_eq!(
            action(&p, Animation(Off)),
            Action::Nothing,
            "already picked"
        );
        let mac = Panel {
            animation: Mac,
            ..panel()
        };
        assert_eq!(action(&mac, Animation(Off)), Action::Stay(CMD_ANIM_OFF));
        assert_eq!(action(&mac, Animation(Mac)), Action::Nothing);
        assert_eq!(action(&p, Excluded), Action::Popup);
        assert_eq!(action(&p, StartAtLogin), Action::Stay(CMD_START_AT_LOGIN));
        let pending = Panel {
            login: Login::Changing,
            ..panel()
        };
        assert_eq!(action(&pending, StartAtLogin), Action::Nothing);
        assert_eq!(
            action(&p, CheckForUpdates),
            Action::Stay(CMD_CHECK_UPDATES_AUTO)
        );
        assert_eq!(action(&p, ShowAll), Action::Close(CMD_SHOW_ALL));
        assert_eq!(action(&p, Settings), Action::Close(CMD_EDIT_EXCLUDED));
        assert_eq!(action(&p, Docs), Action::Close(CMD_OPEN_DOCS));
        assert_eq!(action(&p, CheckNow), Action::Close(CMD_CHECK_NOW));
        assert_eq!(action(&p, OpenLog), Action::Close(CMD_OPEN_LOG));
        assert_eq!(action(&p, Quit), Action::Close(CMD_QUIT));
        assert_eq!(action(&p, Update), Action::Nothing, "nothing offered");
        let offered = Panel {
            offer: Some(("0.1.1".into(), false)),
            ..panel()
        };
        assert_eq!(action(&offered, Update), Action::Close(CMD_UPDATE));
        let updating = Panel {
            offer: Some(("0.1.1".into(), true)),
            ..panel()
        };
        assert_eq!(action(&updating, Update), Action::Nothing);
    }

    #[test]
    fn apps_caption_counts() {
        assert_eq!(apps_caption(0), "0 apps");
        assert_eq!(apps_caption(1), "1 app");
        assert_eq!(apps_caption(12), "12 apps");
    }

    #[test]
    fn picture_follows_priority() {
        use TrayState::*;
        assert_eq!(picture(Unavailable, true), Picture::Problem);
        assert_eq!(picture(Unavailable, false), Picture::Problem);
        assert_eq!(picture(Paused, true), Picture::Paused);
        assert_eq!(picture(Paused, false), Picture::Paused);
        assert_eq!(picture(Running, true), Picture::Update);
        assert_eq!(picture(Running, false), Picture::Working);
        assert_eq!(
            [
                Picture::Working,
                Picture::Paused,
                Picture::Problem,
                Picture::Update
            ]
            .map(Picture::resource),
            [1, 2, 3, 4]
        );
    }
}
