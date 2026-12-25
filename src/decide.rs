//! The core decision for one top-level window; pure, no Windows imports (PRD section 8).

use std::time::{Duration, Instant};

/// Everything [`decide`] needs to know about one top-level window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub enabled: bool,
    /// On the exclusion list, or its program runs above wingspan (see [`above`]).
    pub excluded: bool,
    /// The window is full screen on its own space: tracked from rule 1 until rule 2, 3 or 6.
    pub tracked: bool,
    /// The window was destroyed or hidden.
    pub gone: bool,
    /// Tracked: its frame covers its full-screen space's monitor ([`covers`]).
    pub covering: bool,
    /// Tracked: its monitor is no longer its full-screen space's.
    pub moved_screen: bool,
    /// Tracked: entered less than [`FILL_SETTLE`] ago, with no press on it since ([`just_filled`]).
    pub just_entered: bool,
    /// Tracked, just entered and not yet seen covering its monitor: its app may still be busy.
    pub landing: bool,
    /// Last maximized state ([`was_maximized_after`]), so a re-shown window is no maximize by hand.
    pub was_maximized: bool,
    pub maximized: bool,
    pub minimized: bool,
    /// Covers its whole monitor with no title bar (see [`is_fullscreen`]).
    pub fullscreen: bool,
    pub foreground: bool,
    /// First seen less than [`OPEN_GRACE`] ago: the app restoring its own maximize.
    pub opening: bool,
    /// What maximized it ([`trigger_for`]).
    pub trigger: Trigger,
    /// wingspan filled it less than [`FILL_SETTLE`] ago, with no press on it since ([`just_filled`]).
    pub just_filled: bool,
}

/// What a maximize asks for: full screen on its own space (the button, `Win+Up`, an app) or a Fill gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    FullScreen,
    Fill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Rule 1 (Maximize): full screen on a space of its own, shown, tracked.
    Enter,
    /// Fill: make it a normal window covering its monitor's work area; it stays on its space.
    Fill,
    /// Rules 2 and 3: back to the space it came from, its own space removed, untracked.
    Leave,
    /// Rule 6 (Reality disagrees): its space is gone or it was moved off it; just stop tracking.
    Forget,
    Nothing,
}

/// First match wins; pausing or excluding stops only Enter and Fill: tracked windows follow 2 to 6.
pub fn decide(facts: Facts) -> Action {
    let Facts {
        enabled,
        excluded,
        tracked,
        gone,
        covering,
        moved_screen,
        just_entered,
        landing,
        was_maximized,
        maximized,
        minimized,
        fullscreen,
        foreground,
        opening,
        trigger,
        just_filled,
    } = facts;

    if !tracked {
        // Full screen by itself is [`own_step`]'s, even when Windows also reports it maximized.
        let base = enabled
            && !excluded
            && !gone
            && maximized
            && !minimized
            && !fullscreen
            && !was_maximized;
        return if !base {
            Action::Nothing
        } else if opening && !just_filled {
            // Switches nothing, so even in the background.
            Action::Fill
        } else if foreground && trigger == Trigger::Fill {
            Action::Fill
        } else if foreground && !just_filled {
            Action::Enter
        } else {
            Action::Nothing
        };
    }
    if gone {
        Action::Leave
    } else if minimized || (fullscreen && (maximized || !moved_screen)) {
        // Captionless, it fills any screen it is on: sent to another, it is not on its space's screen.
        Action::Nothing
    } else if maximized {
        // Soon after the enter with no press, the app fights it; seen maximized before, it is no new maximize.
        if just_entered || was_maximized {
            Action::Nothing
        } else {
            Action::Leave
        }
    } else if moved_screen || (!covering && !landing) {
        Action::Forget
    } else {
        Action::Nothing
    }
}

/// Kept or set while fullscreen: a captionless background maximize must not later pass as by hand. Not `on_cover`, wingspan's, where an app that never had a title bar looks so until its maximize moves it.
pub fn was_maximized_after(
    before: bool,
    maximized: bool,
    minimized: bool,
    fullscreen: bool,
    on_cover: bool,
) -> bool {
    if minimized {
        before
    } else if fullscreen {
        before || (maximized && !on_cover)
    } else {
        maximized
    }
}

/// A rectangle on screen, in pixels; `right` and `bottom` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// What Windows adds to a `WINDOWPLACEMENT` rect on this screen: its own bars at top and left.
pub fn workspace_offset(monitor: Bounds, work: Bounds) -> (i32, i32) {
    (work.left - monitor.left, work.top - monitor.top)
}

/// The pointer on the bottom row counts for the taskbar's reveal; under Mission Control only to keep one already `up`.
pub fn bottom_edge_counts(at_edge: bool, up: bool, overview: bool) -> bool {
    at_edge && (up || !overview)
}

/// Every edge of `frame` at or beyond `monitor`'s, within a pixel: "still full screen" (oversize allowed).
pub fn covers(frame: Bounds, monitor: Bounds) -> bool {
    frame.left <= monitor.left + 1
        && frame.top <= monitor.top + 1
        && frame.right >= monitor.right - 1
        && frame.bottom >= monitor.bottom - 1
}

/// Every edge of `frame` within a few pixels of `monitor`'s: a cover placed with guessed borders, not a drag.
pub fn near_miss(frame: Bounds, monitor: Bounds) -> bool {
    const PX: i32 = 3;
    (frame.left - monitor.left).abs() <= PX
        && (frame.top - monitor.top).abs() <= PX
        && (frame.right - monitor.right).abs() <= PX
        && (frame.bottom - monitor.bottom).abs() <= PX
}

/// The rect Windows gives a maximized window: the work area, with borders of at most 32 px around it.
pub fn at_maximized_rect(frame: Bounds, work: Bounds) -> bool {
    const PX: i32 = 32;
    covers(frame, work)
        && work.left - frame.left <= PX
        && work.top - frame.top <= PX
        && frame.right - work.right <= PX
        && frame.bottom - work.bottom <= PX
}

/// When windows are to be looked at again: one timer serves them all, so none may put off another's look.
#[derive(Debug, Default)]
pub struct Looks(Vec<Instant>);

impl Looks {
    pub fn ask(&mut self, at: Instant) {
        if !self.0.contains(&at) {
            self.0.push(at);
        }
    }

    /// Those due are done with.
    pub fn done(&mut self, now: Instant) {
        self.0.retain(|&at| at > now);
    }

    pub fn next(&self) -> Option<Instant> {
        self.0.iter().min().copied()
    }
}

/// Never seen covering its monitor, `since` its cover was placed. Not for long: a window without a caption never counts as `settled`.
pub fn still_landing(settled: bool, since: Duration) -> bool {
    !settled && since < SETTLE_CAP
}

/// A window is told its place twice as it leaves maximized or minimized: Windows Forms answers the first with its own old bounds.
pub fn told_twice(was_normal: bool, to_normal: bool) -> bool {
    !was_normal && to_normal
}

/// The classic console: it cuts every size it is asked about down to the work area, and Windows names its program's thread as its own.
pub fn is_console(class: &str) -> bool {
    class == "ConsoleWindowClass"
}

/// Corrected once after the cover: oversize (guessed borders too wide) or a near miss; a drag or resize is not.
pub fn correctable(frame: Bounds, monitor: Bounds) -> bool {
    covers(frame, monitor) || near_miss(frame, monitor)
}

/// `old`'s size at `now`'s top-left, moved into `work` where it sticks out.
pub fn at_old_size(old: Bounds, now: Bounds, work: Bounds) -> Bounds {
    let (width, height) = (old.right - old.left, old.bottom - old.top);
    let left = now.left.min(work.right - width).max(work.left);
    let top = now.top.min(work.bottom - height).max(work.top);
    Bounds {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// Windows minimizes what stood on a screen that goes, when it goes; `since`: when the window was first seen minimized.
pub const GOING: Duration = Duration::from_secs(1);

/// Minimized by its screen's going, not before it by the user; `changing`: when the screens' change was first told.
pub fn minimized_by_change(since: Option<Instant>, changing: Instant) -> bool {
    since.is_none_or(|at| at + GOING >= changing)
}

/// `frame` taken from the work area `old` to `new` by their offset and kept inside; a resizable one is cut to `new`, as a Mac constrains a frame.
pub fn carried(frame: Bounds, old: Bounds, new: Bounds, resizable: bool) -> Bounds {
    let (mut width, mut height) = (frame.right - frame.left, frame.bottom - frame.top);
    if resizable {
        width = width.min(new.right - new.left);
        height = height.min(new.bottom - new.top);
    }
    let left = frame.left + new.left - old.left;
    let top = frame.top + new.top - old.top;
    let moved = Bounds {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    at_old_size(moved, moved, new)
}

/// Moved at full size (`monitor`'s width ±2 px, its height −1 px or taller): the old size there; else `None`.
pub fn after_moved_off(
    old: Bounds,
    now: Bounds,
    monitor: Bounds,
    work_now: Bounds,
) -> Option<Bounds> {
    let size = |b: Bounds| (b.right - b.left, b.bottom - b.top);
    let ((w, h), (mw, mh)) = (size(now), size(monitor));
    // Taller and 2 px wider: a caption M11 had moved above the screen, shown again.
    (w.abs_diff(mw) <= 2 && h + 1 >= mh).then(|| at_old_size(old, now, work_now))
}

/// Full monitor rect, no `WS_CAPTION`: a window merely filling a taskbar-less monitor keeps one.
pub fn is_fullscreen(window: Bounds, monitor: Bounds, has_caption: bool) -> bool {
    window == monitor && !has_caption
}

/// Seen fullscreen before, it still is: Chromium gives up its bottom pixel row while another window there has the focus.
pub fn still_fullscreen(window: Bounds, monitor: Bounds, has_caption: bool) -> bool {
    within_a_pixel(window, monitor) && !has_caption
}

/// Fullscreen by its look, unless wingspan filled it there (R20): a Fill on a taskbar-less monitor. `captioned`, it has given its title bar up since: its app's own full screen.
pub fn seen_fullscreen(
    fullscreen: bool,
    flag: bool,
    captioned: bool,
    frame: Option<Bounds>,
    target: Option<Bounds>,
    settled: Option<Bounds>,
) -> bool {
    let filled_there =
        frame.is_some() && target.is_some_and(|target| filled_still(flag, frame, target, settled));
    fullscreen && (captioned || !filled_there)
}

/// Maximized where no taskbar takes room, a window without a title bar looks full screen: it is if it gave up the one it had (`captioned`), else that is how its app's maximize looks.
pub fn plain_maximize(maximized: bool, no_taskbar: bool, captioned: bool) -> bool {
    maximized && no_taskbar && !captioned
}

/// Whether a window had a title bar of Windows', kept from `before`: one dropped where wingspan filled it while `opening` is its app taking over its frame, not a full screen.
pub fn captioned_after(
    before: bool,
    has_caption: bool,
    opening: bool,
    filled: bool,
    maximized: bool,
) -> bool {
    has_caption || (before && !(opening && filled && !maximized))
}

/// Windows says maximized a moment before the window has grown: without a title bar, only its size then tells a full screen from a maximize. Waited for this long, as an app may be slow or refuse the size.
pub const GROW_WAIT: Duration = Duration::from_millis(150);

/// How long a window covers its screen by itself before it gets a space: one that does for a moment gets none.
pub const OWN_SETTLE: Duration = Duration::from_millis(500);

/// A window that covers its screen by itself, as [`takes_space`] weighs it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Covering {
    /// Seen smaller before: a browser's video, F11; else it opened so.
    pub turned: bool,
    /// Clicks go through it.
    pub click_through: bool,
    /// Made as see-through overlays are: layered, or always on top and drawn by the compositor.
    pub see_through: bool,
    /// The taskbar has a button for it: no owner, or `WS_EX_APPWINDOW`.
    pub button: bool,
    /// Windows' own cover: Explorer's (Task View), a screen saver, a screenshot being taken.
    pub shell: bool,
}

/// By its exe's file name: a screen saver or the screenshot tools' dimmed screen.
pub fn is_shell_cover(exe: &str) -> bool {
    let exe = exe.to_ascii_lowercase();
    exe.ends_with(".scr") || ["snippingtool.exe", "screenclippinghost.exe"].contains(&exe.as_str())
}

/// A video, a game or a slide show, no overlay; tool windows and the desktop are on no space, so never asked about.
pub fn takes_space(w: Covering) -> bool {
    !w.click_through && (w.turned || (w.button && !w.see_through && !w.shell))
}

/// What [`own_step`] needs of a window that may cover its screen by itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OwnFacts {
    /// On a space of its own for that.
    pub tracked: bool,
    /// On one of wingspan's spaces.
    pub listed: bool,
    pub gone: bool,
    pub minimized: bool,
    pub covers: bool,
    /// On another screen than when it was first seen covering one.
    pub moved_screen: bool,
    pub foreground: bool,
    /// Since when it was seen covering its screen, and whether its one try at a space is over.
    pub seen: Option<(Duration, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnStep {
    Nothing,
    /// Covering its screen from now on: looked at again after [`OWN_SETTLE`].
    Wait,
    Enter,
    /// Its own space goes, the window as it is to the one it came from.
    Leave,
    /// No longer covering: the next time is a new one.
    Drop,
}

/// A window's own full screen, as on a Mac: a space while it lasts. Shown-all or left in Mission Control, it gets none till the next time.
pub fn own_step(f: OwnFacts) -> OwnStep {
    let over = f.gone || (!f.minimized && (!f.covers || f.moved_screen));
    match f.seen {
        _ if f.tracked && over => OwnStep::Leave,
        _ if f.tracked || (f.minimized && !f.gone) => OwnStep::Nothing,
        Some(_) if f.gone || !f.covers => OwnStep::Drop,
        _ if f.gone || !f.covers || !f.listed => OwnStep::Nothing,
        None => OwnStep::Wait,
        Some(_) if f.moved_screen => OwnStep::Wait,
        Some((since, false)) if since >= OWN_SETTLE && f.foreground => OwnStep::Enter,
        Some(_) => OwnStep::Nothing,
    }
}

/// How a Fill puts a window back later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Back {
    /// The frame it had (a snapped window's too), framed again with its borders.
    Frame(Bounds),
    /// Its normal place as Windows held it (`rcNormalPosition`, workspace coordinates), verbatim.
    Placement(Bounds),
}

/// What a Fill does: fill (to its work area), remembering how to come back, or come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    Fill(Bounds, Option<Back>),
    Back(Back),
}

/// `filled`: wingspan's flag ([`filled_still`]); `before`: its frame now; `fresh`: [`back_to`].
pub fn fill_plan(
    filled: bool,
    before: Option<Bounds>,
    work: Bounds,
    fresh: Option<Back>,
    remembered: Option<Back>,
) -> Plan {
    // The frame test stays for a window its app sized to the work area itself (M7.1-R6).
    if filled || before == Some(work) {
        // Already filled: back to where it was, as a double-click does on the Mac.
        remembered.map_or(Plan::Fill(work, None), Plan::Back)
    } else {
        Plan::Fill(work, fresh.or(remembered))
    }
}

/// The filled flag survives while the frame is within a pixel of `target` or `settled`, or unknown.
pub fn filled_still(
    flag: bool,
    frame: Option<Bounds>,
    target: Bounds,
    settled: Option<Bounds>,
) -> bool {
    flag && frame.is_none_or(|frame| {
        within_a_pixel(frame, target) || settled.is_some_and(|at| within_a_pixel(frame, at))
    })
}

/// What a turn saw of a window wingspan may have filled, for [`filled_after`].
#[derive(Debug, Clone, Copy)]
pub struct FilledFacts {
    /// The filled flag as the turn found it.
    pub flag: bool,
    /// Its Fill is on its way: not yet seen normal, or its one correction not yet seen.
    pub settling: bool,
    /// Since the Fill, by the clock: settling is over at [`SETTLE_CAP`].
    pub age: Duration,
    pub maximized: bool,
    pub minimized: bool,
    pub gone: bool,
    /// Its frame now, if DWM says.
    pub frame: Option<Bounds>,
    /// What its Fill asked for; `None`: no Fill to be filled by.
    pub target: Option<Bounds>,
    /// The frame DWM reported once its Fill settled.
    pub settled: Option<Bounds>,
    /// Full screen on its own space: its cover may be its Fill's frame (no taskbar), still not filled.
    pub full_screen: bool,
}

/// The flag after a turn: kept while the Fill settles unless minimized, gone or full screen; else [`filled_still`].
pub fn filled_after(f: FilledFacts) -> bool {
    let Some(target) = f.target.filter(|_| !f.full_screen) else {
        return false;
    };
    // Settling, it is maximized still or off target before its one correction: neither counts.
    let settling = f.settling && f.age < SETTLE_CAP;
    let flag = f.flag && !f.gone && !f.minimized && (settling || !f.maximized);
    let frame = f.frame.filter(|_| !settling && !f.maximized);
    filled_still(flag, frame, target, f.settled)
}

/// A Fill settles this long at most, by the clock: a held-up wingspan sees only old event times.
pub const SETTLE_CAP: Duration = FILL_SETTLE.saturating_mul(2);

/// A Fill on its way: corrected once, then the frame it settled at is noted ([`settle_step`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Settle {
    /// Settled, or no Fill: nothing more to do.
    #[default]
    Done,
    /// Asked for, not yet seen normal.
    Landing,
    /// Seen normal once: it settles at its target or its own steps short of it, else where its time runs out.
    Corrected,
}

/// What one look at a Fill on its way comes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleStep {
    pub settle: Settle,
    /// This frame is noted as where it settled.
    pub here: bool,
    /// The one correction is to be made now.
    pub correct: bool,
}

/// Seen normal at `frame`, `settled` noted before; `over`: its time to settle is up; `late`: what brought this look came after that.
pub fn settle_step(
    settle: Settle,
    settled: Option<Bounds>,
    frame: Bounds,
    target: Bounds,
    over: bool,
    late: bool,
) -> SettleStep {
    let step = |settle, here, correct| SettleStep {
        settle,
        here,
        correct,
    };
    // Only a frame its own steps explain is where it settled, not one it was moved to.
    let uncorrected = settled.is_none_or(|at| at == target);
    let stepped = frame != target && steps_short(frame, target);
    match settle {
        Settle::Done => step(Settle::Done, false, false),
        // It had landed in time: a resize this late is no step of its Fill.
        Settle::Corrected if late => step(Settle::Done, false, false),
        _ if over => step(Settle::Done, stepped, false),
        Settle::Landing => step(Settle::Corrected, true, frame != target),
        Settle::Corrected if settled == Some(frame) => step(Settle::Corrected, false, false),
        Settle::Corrected if uncorrected => step(Settle::Done, stepped, false),
        Settle::Corrected if stepped || frame == target => step(Settle::Done, true, false),
        // Its app may take it through frames of its own before the correction lands.
        Settle::Corrected => step(Settle::Corrected, true, false),
    }
}

/// Inside `target` and at most an eighth of it short: a window that sizes itself in steps (a terminal's cells).
fn steps_short(frame: Bounds, target: Bounds) -> bool {
    let (wide, tall) = (target.right - target.left, target.bottom - target.top);
    frame.left >= target.left
        && frame.top >= target.top
        && frame.right <= target.right
        && frame.bottom <= target.bottom
        && wide - (frame.right - frame.left) <= wide / 8
        && tall - (frame.bottom - frame.top) <= tall / 8
}

/// The frame it was last seen at, unless Windows' normal place for it (`seen` then, `held` now) changed since: moved unseen.
pub fn frame_before(frame: Option<Bounds>, seen: Option<Bounds>, held: Bounds) -> Option<Bounds> {
    // Within a pixel: Windows rounds the place of a window with a scaling of its own.
    frame.filter(|_| seen.is_none_or(|seen| within_a_pixel(seen, held)))
}

/// Opened or dragged: its normal place, which Windows set from before the drag; else its frame.
pub fn back_to(
    before: Option<Bounds>,
    placement: Bounds,
    placement_frame: Bounds,
    work: Bounds,
    by_placement: bool,
) -> Option<Back> {
    let normal = (!within_a_pixel(placement_frame, work)).then_some(Back::Placement(placement));
    match before {
        Some(frame) if !by_placement => Some(Back::Frame(frame)),
        // A filled window's own place is the work area: no new place to come back to.
        _ => normal,
    }
}

/// The point `(x, y)` within `button`, give or take 2 px; nowhere without one.
pub fn on_button(x: i32, y: i32, button: Option<Bounds>) -> bool {
    button.is_some_and(|b| x >= b.left - 2 && x < b.right + 2 && y >= b.top - 2 && y < b.bottom + 2)
}

/// Every edge within a pixel: DPI rounding, so a measured frame this close to the work area is filled.
pub fn within_a_pixel(a: Bounds, b: Bounds) -> bool {
    [
        (a.left, b.left),
        (a.top, b.top),
        (a.right, b.right),
        (a.bottom, b.bottom),
    ]
    .iter()
    .all(|&(x, y)| x.abs_diff(y) <= 1)
}

/// `target` is a visible frame; a window rect adds invisible borders (`window` minus `frame`).
pub fn frame_to_window(target: Bounds, window: Bounds, frame: Bounds) -> Bounds {
    Bounds {
        left: target.left + window.left - frame.left,
        top: target.top + window.top - frame.top,
        right: target.right + window.right - frame.right,
        bottom: target.bottom + window.bottom - frame.bottom,
    }
}

/// `at` in the pixels in which its screen is `to`, not `from`: by that one screen's scale, place and size apart as Windows does it.
pub fn on_one_scale(at: Bounds, from: Bounds, to: Bounds) -> Bounds {
    let scale = |v: i32, of: i32, by: i32| {
        (f64::from(v) * f64::from(by) / f64::from(of.max(1))).round() as i32
    };
    let x = |v| scale(v, from.right - from.left, to.right - to.left);
    let y = |v| scale(v, from.bottom - from.top, to.bottom - to.top);
    let (left, top) = (
        to.left + x(at.left - from.left),
        to.top + y(at.top - from.top),
    );
    Bounds {
        left,
        top,
        right: left + x(at.right - at.left),
        bottom: top + y(at.bottom - at.top),
    }
}

/// Window rect framing `target`: borders from a `measured` (window, frame), else a standard frame's.
pub fn window_for(target: Bounds, measured: Option<(Bounds, Bounds)>, border: i32) -> Bounds {
    let (window, frame) = borders(measured, border);
    frame_to_window(target, window, frame)
}

/// The border a maximized window has once normal: Windows lets it hang over by one pixel more (8 for 7). None if the app draws the whole window (`client`: its size). `None`: its bottom is at the screen's edge, where the frame is cut off.
pub fn border_from_maximized(
    window: Bounds,
    frame: Bounds,
    client: (i32, i32),
    monitor: Bounds,
) -> Option<i32> {
    if client == (window.right - window.left, window.bottom - window.top) {
        return Some(0);
    }
    let over = window.bottom - frame.bottom;
    (frame.bottom < monitor.bottom && over >= 0).then(|| (over - 1).max(0))
}

/// A (window, frame) pair whose difference is the borders: `measured` if believable, else standard.
fn borders(measured: Option<(Bounds, Bounds)>, border: i32) -> (Bounds, Bounds) {
    // `border` on every side but the caption's.
    let standard = (
        Bounds {
            left: -border,
            top: 0,
            right: border,
            bottom: border,
        },
        Bounds {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
    );
    // A pair from two places (its normal place from before a drag, its frame after) is no border.
    measured
        .filter(|(window, frame)| {
            [
                frame.left - window.left,
                frame.top - window.top,
                window.right - frame.right,
                window.bottom - frame.bottom,
            ]
            .iter()
            .all(|edge| (0..=2 * border).contains(edge))
        })
        .unwrap_or(standard)
}

/// A window rect's frame, standard borders assumed: [`window_for`] with no measure, undone.
pub fn standard_frame(window: Bounds, border: i32) -> Bounds {
    Bounds {
        left: window.left + border,
        top: window.top,
        right: window.right - border,
        bottom: window.bottom - border,
    }
}

/// The size a Fill remembers, as a visible frame (a placement is a window rect: [`standard_frame`]).
pub fn remembered_size(back: Back, border: i32) -> (i32, i32) {
    let frame = match back {
        Back::Frame(f) => f,
        Back::Placement(p) => standard_frame(p, border),
    };
    (frame.right - frame.left, frame.bottom - frame.top)
}

/// Where a filled window goes when its title bar is dragged away (M7.1-R1): `None` = leave it.
pub fn drag_away(
    filled: Bounds,
    remembered: (i32, i32),
    pointer: (i32, i32),
    monitor: Bounds,
    work: Bounds,
) -> Option<Bounds> {
    let (fw, fh) = (filled.right - filled.left, filled.bottom - filled.top);
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    if fw <= 0 || fh <= 0 || ww <= 0 || wh <= 0 || remembered.0 <= 0 || remembered.1 <= 0 {
        return None;
    }
    if remembered.0.abs_diff(ww) <= 1 && remembered.1.abs_diff(wh) <= 1 {
        return None;
    }
    let (w, h) = (remembered.0.min(ww), remembered.1.min(wh));
    let (dx, dy) = (
        (pointer.0 - filled.left).clamp(0, fw),
        (pointer.1 - filled.top).max(0),
    );
    // Rounded to the nearest pixel, in integers.
    let in_new = (i64::from(dx) * i64::from(w) * 2 + i64::from(fw)) / (2 * i64::from(fw));
    let left =
        (pointer.0 - in_new as i32).clamp(monitor.left, (monitor.right - w).max(monitor.left));
    let top = (pointer.1 - dy.min(h - 1)).clamp(monitor.top, (monitor.bottom - h).max(monitor.top));
    Some(Bounds {
        left,
        top,
        right: left + w,
        bottom: top + h,
    })
}

/// [`remembered_size`], a placement less the window's own borders (`measured`: window, frame).
pub fn remembered_size_framed(back: Back, measured: (Bounds, Bounds), border: i32) -> (i32, i32) {
    let Back::Placement(p) = back else {
        return remembered_size(back, border);
    };
    // A custom frame has no borders: the standard guess would shrink it at every round trip.
    let (window, frame) = borders(Some(measured), border);
    let across = (frame.left - window.left) + (window.right - frame.right);
    let down = (frame.top - window.top) + (window.bottom - frame.bottom);
    (p.right - p.left - across, p.bottom - p.top - down)
}

/// A filled window the mouse hook may drag away (M7.1-R1), as the main thread last saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Armed {
    pub window: isize,
    /// Its visible frame, filled.
    pub filled: Bounds,
    /// Its window rect, read with `filled`: the two give its borders ([`window_for`]).
    pub rect: Bounds,
    /// The visible size its Fill remembers ([`remembered_size_framed`]).
    pub remembered: (i32, i32),
    /// Its standard border, for a pair [`window_for`] does not believe.
    pub border: i32,
    pub monitor: Bounds,
    pub work: Bounds,
}

/// The hook arms a window filled, not excluded, normal and shown, with a size back, while on.
pub fn arm_with(
    filled: bool,
    excluded: bool,
    maximized: bool,
    shown: bool,
    enabled: bool,
    back: Option<Back>,
) -> Option<Back> {
    back.filter(|_| filled && !excluded && !maximized && shown && enabled)
}

/// Moved past half the drag size (`SM_CXDRAG`, `SM_CYDRAG`) from the press: a drag, not a click.
pub fn past_drag_rect(press: (i32, i32), at: (i32, i32), width: i32, height: i32) -> bool {
    at.0.abs_diff(press.0) > (width / 2).unsigned_abs()
        || at.1.abs_diff(press.1) > (height / 2).unsigned_abs()
}

/// A caption press still held, not maximized, enabled (Windows moves it), its thread not yet in its move loop, however long the first move took.
pub fn may_drag_away(
    caption: Option<bool>,
    held: bool,
    zoomed: bool,
    enabled: bool,
    looping: Option<bool>,
) -> bool {
    // A loop running already (a held press) puts the full size back at its next move (C21).
    caption == Some(true) && held && !zoomed && enabled && looping == Some(false)
}

/// The frame and window rect for a drag from `press` (M7.1-R1); `None`: leave the window as it is.
pub fn drag_away_rects(
    armed: &Armed,
    rect_now: Bounds,
    press: (i32, i32),
) -> Option<(Bounds, Bounds)> {
    // Moved or sized since it was armed: no longer filled as wingspan saw it.
    if !within_a_pixel(rect_now, armed.rect) {
        return None;
    }
    let frame = drag_away(
        armed.filled,
        armed.remembered,
        press,
        armed.monitor,
        armed.work,
    )?;
    // A remembered size of at least the work area: nothing to resize.
    if within_a_pixel(frame, armed.filled) {
        return None;
    }
    let window = window_for(frame, Some((armed.rect, armed.filled)), armed.border);
    Some((frame, window))
}

/// A filled window that Windows moved at full size (a held press, a title bar of its own), let go at `pointer`: the frame and window rect of its old size there. `None`: put back or never moved, snapped, sized, or no other size to give.
pub fn let_go_rects(
    armed: &Armed,
    rect_now: Bounds,
    pointer: (i32, i32),
    work: Bounds,
) -> Option<(Bounds, Bounds)> {
    /// Its title stays under the pointer, so it may hang over an edge like any window let go there.
    const ANYWHERE: Bounds = Bounds {
        left: i32::MIN / 2,
        top: i32::MIN / 2,
        right: i32::MAX / 2,
        bottom: i32::MAX / 2,
    };
    let (dx, dy) = (
        rect_now.left - armed.rect.left,
        rect_now.top - armed.rect.top,
    );
    let moved = |b: Bounds| Bounds {
        left: b.left + dx,
        top: b.top + dy,
        right: b.right + dx,
        bottom: b.bottom + dy,
    };
    if within_a_pixel(rect_now, armed.rect) || !within_a_pixel(rect_now, moved(armed.rect)) {
        return None;
    }
    let filled = moved(armed.filled);
    let frame = drag_away(filled, armed.remembered, pointer, ANYWHERE, work)?;
    let size = |b: Bounds| (b.right - b.left, b.bottom - b.top);
    let (new, old) = (size(frame), size(filled));
    if new.0.abs_diff(old.0) <= 1 && new.1.abs_diff(old.1) <= 1 {
        return None;
    }
    let window = window_for(frame, Some((rect_now, filled)), armed.border);
    Some((frame, window))
}

/// A frame in one 64-bit message parameter: four 16-bit edges, as `MAKELPARAM` packs a point.
pub fn pack_frame(b: Bounds) -> i64 {
    let edge = |value: i32, shift: u32| {
        let cut = value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        i64::from(cut as u16) << shift
    };
    edge(b.left, 0) | edge(b.top, 16) | edge(b.right, 32) | edge(b.bottom, 48)
}

/// [`pack_frame`], undone.
pub fn unpack_frame(packed: i64) -> Bounds {
    let edge = |shift: u32| i32::from((packed >> shift) as u16 as i16);
    Bounds {
        left: edge(0),
        top: edge(16),
        right: edge(32),
        bottom: edge(48),
    }
}

/// A maximize this soon after first sight is the app restoring state ("Opens filled"): filled.
pub const OPEN_GRACE: Duration = Duration::from_millis(1000);

/// Measured between event times ([`ticks_ago`]), not handling times: events wait while animating.
pub fn opening(since_first_seen: Duration) -> bool {
    since_first_seen < OPEN_GRACE
}

/// Time since first sight if still opening at `happened`; a stamp a tick early counts as at it.
pub fn opening_at(first_seen: Instant, happened: Instant) -> Option<Duration> {
    let since = happened.saturating_duration_since(first_seen);
    opening(since).then_some(since)
}

/// A maximize this soon after wingspan filled the window is the app fighting the Fill: left alone.
pub const FILL_SETTLE: Duration = Duration::from_millis(1000);

/// A Fill gesture on a window applies to its next maximize within this long, however slow the app.
pub const GESTURE_WINDOW: Duration = Duration::from_secs(3);

/// Gestures are kept this long (one per window), so a full screen can say one came too late.
pub const GESTURE_KEPT: Duration = Duration::from_secs(60);

/// wingspan filled it less than [`FILL_SETTLE`] before `happened`, and no press on it came since.
pub fn just_filled(
    filled_at: Option<Instant>,
    pressed: Option<Instant>,
    happened: Instant,
) -> bool {
    filled_at.is_some_and(|filled| {
        happened.saturating_duration_since(filled) < FILL_SETTLE
            && pressed.is_none_or(|pressed| pressed <= filled)
    })
}

/// First seen maximized and first moved past [`OPEN_GRACE`]: maximized by hand while held up.
pub fn maximized_late(maximized: bool, first: Instant, moved_first: Option<Instant>) -> bool {
    maximized && moved_first.is_some_and(|moved| opening_at(first, moved).is_none())
}

/// First seen maximized `now`, past its grace, with no move heard of: when it was maximized is still to come.
pub fn maximize_unheard(
    maximized: bool,
    first: Instant,
    moved_first: Option<Instant>,
    now: Instant,
) -> bool {
    maximized && moved_first.is_none() && opening_at(first, now).is_none()
}

/// The earlier of two moves; unlike `Option::min`, a move wins over none.
pub fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => a.or(b),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    TitleDoubleClick,
    DragToTop,
}

/// A left-button press as the mouse hook sees it: tick time, screen point, root window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub at_ms: u32,
    pub x: i32,
    pub y: i32,
    pub window: isize,
}

/// Windows' rule: same window, in time, inside a `width` by `height` box centred on `first`.
pub fn is_double_click(
    first: Click,
    second: Click,
    limit_ms: u32,
    width: i32,
    height: i32,
) -> bool {
    let near = |a: i32, b: i32, size: i32| i64::from(a.abs_diff(b)) <= i64::from(size / 2);
    first.window == second.window
        && second.at_ms.wrapping_sub(first.at_ms) <= limit_ms
        && near(first.x, second.x, width)
        && near(first.y, second.y, height)
}

/// One gesture per window, the latest; any older than [`GESTURE_KEPT`] is dropped.
pub fn note_gesture(
    gestures: &mut Vec<(isize, Gesture, Instant)>,
    window: isize,
    gesture: Gesture,
    at: Instant,
) {
    gestures.retain(|&(on, _, noted)| {
        on != window && at.saturating_duration_since(noted) < GESTURE_KEPT
    });
    gestures.push((window, gesture, at));
}

pub fn gesture_on(
    gestures: &[(isize, Gesture, Instant)],
    window: isize,
) -> Option<(Gesture, Instant)> {
    gestures
        .iter()
        .find(|&&(on, _, _)| on == window)
        .map(|&(_, gesture, at)| (gesture, at))
}

/// Fill for a gesture at most [`GESTURE_WINDOW`] before the maximize, unless `spent` since.
pub fn trigger_for(
    gesture: Option<Instant>,
    spent: Option<Instant>,
    maximized_at: Instant,
) -> Trigger {
    match gesture {
        Some(at)
            if spent.is_none_or(|spent| at > spent)
                && maximized_at.saturating_duration_since(at) <= GESTURE_WINDOW =>
        {
            Trigger::Fill
        }
        _ => Trigger::FullScreen,
    }
}

/// For the log: how old a gesture was that came too long before the maximize to apply.
pub fn stale_gesture(
    gesture: Option<Instant>,
    spent: Option<Instant>,
    maximized_at: Instant,
) -> Option<Duration> {
    let at = gesture.filter(|&at| spent.is_none_or(|spent| at > spent))?;
    let age = maximized_at.saturating_duration_since(at);
    (age > GESTURE_WINDOW).then_some(age)
}

/// The first turn in which its maximized state changes spends a gesture: used, or dropped.
pub fn spends_gesture(was_maximized: bool, maximized: bool, minimized: bool, gone: bool) -> bool {
    gone || minimized || maximized != was_maximized
}

/// A double-click's hit-test this young may still name a gesture: a maximize waits for it, once.
pub const HIT_PENDING: Duration = Duration::from_millis(300);

/// How long that maximize waits before it is decided again ([`HIT_PENDING`]).
pub const HIT_WAIT: Duration = Duration::from_millis(30);

/// An answer later than this names no gesture: the hit-test is dropped.
pub const HIT_LIFE: Duration = Duration::from_secs(1);

/// What a double-click on a snapped window still needs ([`unsnapped`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsnapped {
    No,
    /// Its hit-test or the end of its snap is still on its way.
    Wait,
    Maximize,
}

/// Windows only ends the snap at a title bar's first double-click; a Mac fills, so wingspan asks for the maximize Windows leaves to the next. `pressed`: the second press on the snapped window, `moved` since, still `arranged`; `gesture` and `spent` as for [`trigger_for`].
pub fn unsnapped(
    pressed: Option<Instant>,
    moved: bool,
    arranged: bool,
    hit_pending: bool,
    gesture: Option<Instant>,
    spent: Option<Instant>,
    now: Instant,
) -> Unsnapped {
    // Not later: the maximize must still find the gesture ([`GESTURE_WINDOW`]).
    let recent = |at: &Instant| now.saturating_duration_since(*at) < HIT_LIFE;
    let Some(pressed) = pressed.filter(|at| moved && recent(at)) else {
        return Unsnapped::No;
    };
    if arranged || hit_pending {
        return Unsnapped::Wait;
    }
    let on_title = gesture.is_some_and(|at| at >= pressed && spent.is_none_or(|spent| at > spent));
    if on_title {
        Unsnapped::Maximize
    } else {
        Unsnapped::No
    }
}

/// One window's answer to a caption hit-test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Caption,
    Other,
    /// No answer: the send failed (a hung or gone window's ticket is dropped after [`HIT_LIFE`]).
    Missing,
}

/// The answers so far from the window under the pointer (`child`) and its root; `None`: asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hits {
    pub child: Option<Hit>,
    pub root: Option<Hit>,
}

/// Child, then root (R21): `Some(true)` caption, `Some(false)` none, `None` still waiting.
pub fn resolve(hits: Hits, same_window: bool) -> Option<bool> {
    let caption = |hit: Option<Hit>| hit == Some(Hit::Caption);
    // A root caption needs no child: after the child's no it is the answer anyway.
    if caption(hits.child) || (!same_window && caption(hits.root)) {
        Some(true)
    } else if hits.child.is_some() && (same_window || hits.root.is_some()) {
        Some(false)
    } else {
        None
    }
}

/// A press's answers (C39): `Some(true)` only on a title bar the root draws itself, `None` waiting.
pub fn press_caption(hits: Hits, same_window: bool) -> Option<bool> {
    let caption = |hit: Option<Hit>| hit == Some(Hit::Caption);
    if same_window {
        return hits.child.map(|hit| hit == Hit::Caption);
    }
    // A child caption is a title bar of its own (File Explorer): it moves as it is.
    if caption(hits.child) || hits.root.is_some_and(|hit| hit != Hit::Caption) {
        Some(false)
    } else if hits.child.is_some() && hits.root.is_some() {
        Some(true)
    } else {
        None
    }
}

/// Some hit-test asked of `window` (`open`: root, when asked) is younger than [`HIT_PENDING`].
pub fn hit_pending_on(
    open: impl IntoIterator<Item = (isize, Instant)>,
    window: isize,
    now: Instant,
) -> bool {
    open.into_iter()
        .any(|(on, asked)| on == window && now.saturating_duration_since(asked) < HIT_PENDING)
}

/// Each check: the pointer moved unseen, so set the hook again; once till it sees an event (UIPI).
pub fn hook_lost(armed: &mut bool, moved: bool, saw: bool) -> bool {
    let lost = *armed && moved && !saw;
    *armed = saw || (*armed && !lost);
    lost
}

/// After a loss: a failed re-set leaves it armed, so the next check tries again.
pub fn rearm(armed: &mut bool, lost: bool, reset_ok: bool) {
    if lost && !reset_ok {
        *armed = true;
    }
}

/// The keys hook: a raw key it never saw sets it again at once ([`hook_lost`]), but while re-sets fail only each check tries again ([`rearm`]).
pub fn missed_key_lost(armed: &mut bool, failing: bool) -> bool {
    !failing && hook_lost(armed, true, false)
}

/// One more raw key came: true if that makes more raw keys than the hook let through, then the count starts again from `passed`.
pub fn raw_key_missed(raws: &mut u32, passed: u32) -> bool {
    let next = raws.wrapping_add(1);
    let missed = (next.wrapping_sub(passed) as i32) > 0;
    *raws = if missed { passed } else { next };
    missed
}

/// Each check: every key the hook let through by the last one, `passed_then`, has had time for its raw key; one still without counts as taken by a later hook.
pub fn forget_eaten(raws: &mut u32, passed_then: u32) {
    if (passed_then.wrapping_sub(*raws) as i32) > 0 {
        *raws = passed_then;
    }
}

/// Both on the `GetTickCount` clock (ms, ~16 ms steps), which wraps every 49.7 days.
pub fn ticks_ago(now: u32, then: u32) -> Duration {
    Duration::from_millis(u64::from(now.wrapping_sub(then)))
}

/// At most this many foreground requests in a row: after a desktop switch ([`may_request_focus`]) or by the overview ([`may_ask_foreground`]).
pub const FOCUS_REQUESTS: u32 = 3;

/// Foreground requests stop this long after a desktop switch.
pub const FOCUS_BUDGET: Duration = Duration::from_millis(60);

/// Only within a span too short for a person to react, so whatever they click next keeps the focus.
pub fn may_request_focus(asked: u32, since_switch: Duration) -> bool {
    asked < FOCUS_REQUESTS && since_switch < FOCUS_BUDGET
}

/// A step of one foreground ask ([`ask_steps`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusStep {
    /// An empty input: Windows lets the last input's sender take the foreground.
    Unlock,
    /// `SetForegroundWindow`.
    Ask,
}

/// Any ask, the first (0) too, unlocks first (P34): a retry often misses [`FOCUS_BUDGET`] on a slow machine.
pub fn ask_steps(_asked: u32) -> &'static [FocusStep] {
    &[FocusStep::Unlock, FocusStep::Ask]
}

/// The overview's own foreground asks: three at most, and after the first only while the foreground is still the window it found.
pub fn may_ask_foreground(asked: u32, front: isize, found: isize) -> bool {
    asked < FOCUS_REQUESTS && (asked == 0 || front == found)
}

/// After a close: the overview's windows on its thread (`found`) that no live overview owns (`owned`), to go.
pub fn leftovers(found: &[isize], owned: &[isize]) -> Vec<isize> {
    found
        .iter()
        .copied()
        .filter(|h| !owned.contains(h))
        .collect()
}

/// How the open overview gets the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewKeys {
    /// wingspan's hook routes every key to it, and it never takes the foreground: Windows skips a program's hook while one of its windows has it.
    Route,
    /// It takes the foreground and reads its own window's keys, as the hook cannot see the window in front; why, for the log.
    Focus(&'static str),
}

/// `hook`: wingspan's keyboard hook runs, set at its last try (a lost one that cannot be set again is blind); `own`: the window in front at open is wingspan's (its hook skips it); `front`: that window runs above wingspan ([`above`]), `None` also for none in front.
pub fn overview_keys(hook: bool, own: bool, front: Option<Above>) -> OverviewKeys {
    match (hook, own, front) {
        (false, _, _) => OverviewKeys::Focus("no-hook"),
        (true, true, _) => OverviewKeys::Focus("own"),
        (true, false, Some(above)) => OverviewKeys::Focus(above.word()),
        (true, false, None) => OverviewKeys::Route,
    }
}

/// Where the foreground goes once the overview has closed and `spaces` moves it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterClose {
    Nothing,
    /// The window the user picked.
    Activate(isize),
    /// The top window of the space this screen shows (a preview was clicked).
    FocusShown(String),
    /// The top window of the shown space on the foreground's screen, if the foreground went hidden meanwhile (the space already shown picked: the desktop, say, keeps it).
    FocusFront,
}

/// `by`: the close word; `card`: the window a card close picked; `preview`: the screen whose shown space a preview close changed; `open_again`: an overview opened since.
pub fn after_close(
    by: &str,
    card: Option<isize>,
    preview: Option<&str>,
    open_again: bool,
) -> AfterClose {
    if open_again {
        return AfterClose::Nothing;
    }
    match (by, card, preview) {
        ("card", Some(hwnd), _) => AfterClose::Activate(hwnd),
        ("preview", _, Some(screen)) => AfterClose::FocusShown(screen.to_owned()),
        ("esc" | "wallpaper" | "toggle" | "preview" | "lock" | "display", _, _) => {
            AfterClose::FocusFront
        }
        _ => AfterClose::Nothing,
    }
}

/// The open overview lost the foreground to `front`: it had it, or (never had it) it left `before` with input this look or the last (`input_since`: input since the previous look, or a Windows shortcut let through within [`SHORTCUT_GRACE_MS`] before it); a move without input becomes `before`.
pub fn lost_foreground(
    ours: bool,
    had: bool,
    front: isize,
    before: &mut isize,
    pending: &mut bool,
    input_since: bool,
) -> bool {
    // A switch can land a look after its key or click, so that input counts once more.
    let input = input_since || *pending;
    *pending = input_since;
    if ours || front == 0 {
        return false;
    }
    if had {
        return true;
    }
    if front == *before {
        return false;
    }
    if input {
        return true;
    }
    *before = front;
    false
}

/// How long before a look a Windows shortcut the hook let through still counts for a window that comes to the front: its window (`Win+R`'s Run) can take a second on a busy PC.
pub const SHORTCUT_GRACE_MS: u32 = 1500;

/// The shortcut, at `at`, came after the look at `checked` or less than [`SHORTCUT_GRACE_MS`] before it; both on the `GetTickCount` clock.
pub fn shortcut_counts(at: u32, checked: u32) -> bool {
    ticks_after(at.wrapping_add(SHORTCUT_GRACE_MS), checked)
}

/// `last` comes after `since`, both on the `GetTickCount` clock, across its wrap.
pub fn ticks_after(last: u32, since: u32) -> bool {
    (last.wrapping_sub(since) as i32) > 0
}

/// Ends each desktop name wingspan gave (before M8), read when old desktops are folded in; invisible in Task View.
pub const MARKER: &str = "\u{2060}\u{200B}\u{2060}";

pub fn own_desktop_name(app: &str) -> String {
    format!("{app}{MARKER}")
}

pub fn is_own_desktop_name(name: &str) -> bool {
    name.ends_with(MARKER)
}

/// What the start does about Windows desktops besides the one on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// There is no other, or winvd does not say.
    Nothing,
    /// Asks first: they and their names do not come back.
    Ask,
    /// The user agreed: they become spaces, then go.
    Go,
}

/// `agreed`: in this run. However it was started: at sign-in, or by an update or a hand-over, whose copy may be the first to see them.
pub fn fold_step(desktops: usize, agreed: bool) -> Fold {
    match desktops {
        0 | 1 => Fold::Nothing,
        _ if agreed => Fold::Go,
        _ => Fold::Ask,
    }
}

/// wingspan's desktop and whether away from it, after a look; `current` `None`: winvd silent, nothing changes.
pub fn away_after<T: PartialEq + Copy>(
    ours: T,
    away: bool,
    current: Option<T>,
    ours_listed: bool,
) -> (T, bool) {
    match current {
        None => (ours, away),
        Some(now) if now == ours => (ours, false),
        // Removed by the user: Windows put its windows on the one shown now.
        Some(now) if !ours_listed => (now, false),
        Some(_) => (ours, true),
    }
}

const RPC_E_DISCONNECTED: u32 = 0x8001_0108;

/// Measured in the VM: `E_NOTIMPL` while Explorer restarts, then ~200 ms of `RPC_E_DISCONNECTED`.
pub fn shell_starting(code: i32) -> bool {
    const E_NOTIMPL: u32 = 0x8000_4001;
    matches!(code as u32, E_NOTIMPL | RPC_E_DISCONNECTED)
}

/// `TYPE_E_ELEMENTNOTFOUND` from the shell's view lookup: a new window's view comes late; retry.
pub fn view_late(code: i32) -> bool {
    code as u32 == 0x8002_802B
}

/// The shell's COM server went away (Explorer restarted): connect again on the next call.
pub fn shell_gone(code: i32) -> bool {
    const RPC_S_SERVER_UNAVAILABLE: u32 = 0x8007_06BA;
    const CO_E_OBJNOTCONNECTED: u32 = 0x8004_01FD;
    matches!(
        code as u32,
        RPC_E_DISCONNECTED | RPC_S_SERVER_UNAVAILABLE | CO_E_OBJNOTCONNECTED
    )
}

/// `RPC_E_CALL_CANCELED`: [`crate::explorer`] cancelled the call, or made none.
pub const NO_ANSWER: i32 = 0x8001_0002_u32 as i32;

/// Explorer did not answer in time: it may still do what the call asked.
pub fn no_answer(code: i32) -> bool {
    const RPC_S_CALL_CANCELLED: i32 = 0x8007_071A_u32 as i32;
    matches!(code, NO_ANSWER | RPC_S_CALL_CANCELLED)
}

/// How long a window shown again is looked at for an older cloak: COM promises no order between two calls.
pub const LATE_FOR: Duration = Duration::from_secs(5);

/// Since when a call Explorer did not answer at `asked` is in doubt; `None`: no longer. Its time starts once Explorer answers again.
pub fn doubt_since(asked: Instant, now: Instant, silent: bool) -> Option<Instant> {
    let since = if silent { now } else { asked };
    (now.saturating_duration_since(since) < LATE_FOR).then_some(since)
}

/// Windows with a cloak that Explorer did not answer and may still make, and since when they are shown again.
#[derive(Debug, Default, Clone)]
pub struct LateCloaks(Vec<(isize, Option<Instant>)>);

impl LateCloaks {
    pub fn unanswered(&mut self, h: isize) {
        self.gone(h);
        self.0.push((h, None));
    }

    /// Its uncloak was answered; whether an older cloak may still come. Shown once more, its time runs on.
    pub fn shown(&mut self, h: isize, now: Instant) -> bool {
        let found = self.0.iter_mut().find(|x| x.0 == h);
        found.map(|x| x.1.get_or_insert(now)).is_some()
    }

    pub fn gone(&mut self, h: isize) {
        self.0.retain(|x| x.0 != h);
    }

    pub fn windows(&self) -> impl Iterator<Item = isize> {
        self.0.iter().map(|x| x.0)
    }

    /// Those with no show answered since: on a space that shows, each is to be shown, hidden or not, for its time to start.
    pub fn unshown(&self) -> impl Iterator<Item = isize> {
        self.0.iter().filter(|x| x.1.is_none()).map(|x| x.0)
    }

    /// One is shown and still to be looked at.
    pub fn waits(&self) -> bool {
        self.0.iter().any(|x| x.1.is_some())
    }

    /// Those shown and `cloaked` by now; one whose time is over is forgotten, after this look.
    pub fn look(&mut self, now: Instant, cloaked: impl Fn(isize) -> bool) -> Vec<isize> {
        let shown = self.0.iter().filter(|x| x.1.is_some());
        let found = shown.map(|x| x.0).filter(|&h| cloaked(h)).collect();
        let over = |at: Instant| now.saturating_duration_since(at) >= LATE_FOR;
        self.0.retain(|x| !x.1.is_some_and(over));
        found
    }
}

/// The window class of a Store app's frame, which `ApplicationFrameHost.exe` owns.
pub const STORE_FRAME_CLASS: &str = "ApplicationFrameWindow";

/// The process a window shows: a Store app's frame shows its child from another process, if any.
pub fn app_process(class: &str, owner: u32, children: &[u32]) -> Option<u32> {
    if class != STORE_FRAME_CLASS {
        return Some(owner);
    }
    children.iter().copied().find(|&child| child != owner)
}

pub fn app_label(description: Option<&str>, exe_path: Option<&str>) -> String {
    if let Some(description) = description.map(str::trim).filter(|d| !d.is_empty()) {
        return description.to_owned();
    }
    let file = exe_path
        .and_then(|path| path.rsplit(['\\', '/']).next())
        .unwrap_or("");
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem).trim();
    if stem.is_empty() {
        "Window".to_owned()
    } else {
        stem.to_owned()
    }
}

/// Integrity level of a normally started program; run as administrator it is High (`0x3000`).
pub const MEDIUM: u32 = 0x2000;

/// Why a window's program runs above wingspan (see [`above`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Above {
    /// Higher integrity level than wingspan: run as administrator while wingspan is not.
    Elevated,
    /// Windows does not let wingspan look at the program's level at all.
    Denied,
}

impl Above {
    /// For the log: `reason=…`.
    pub fn word(self) -> &'static str {
        match self {
            Above::Elevated => "elevated",
            Above::Denied => "denied",
        }
    }
}

/// Left alone as if excluded (PRD section 13); an unreadable own level counts as [`MEDIUM`].
pub fn above(own: Option<u32>, other: Option<u32>) -> Option<Above> {
    match other {
        None => Some(Above::Denied),
        Some(other) if other > own.unwrap_or(MEDIUM) => Some(Above::Elevated),
        Some(_) => None,
    }
}

/// Run as administrator: above [`MEDIUM`]; an unreadable own level counts as [`MEDIUM`], as above.
pub fn elevated(own: Option<u32>) -> bool {
    own.unwrap_or(MEDIUM) > MEDIUM
}

/// An update starts the new exe at wingspan's level: only at Medium or below, and never unread.
pub fn update_allowed(own: Option<u32>) -> bool {
    own.is_some_and(|level| level <= MEDIUM)
}

/// Whether a window's title bar is the system's (with its height) or the app draws its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caption {
    System { height: i32 },
    Own,
}

/// The system caption (and any menu bar) is the client's top below the frame's, at least `min` tall.
pub fn caption_of(frame: Bounds, client: Bounds, has_caption: bool, min: i32) -> Caption {
    let height = client.top - frame.top;
    if has_caption && height >= min {
        Caption::System { height }
    } else {
        Caption::Own
    }
}

/// `client` and the scroll bars of the window's own frame, on either side and below: up to its borders, as wide on both sides and below.
pub fn with_scroll_bars(
    window: Bounds,
    client: Bounds,
    vertical: bool,
    horizontal: bool,
) -> Bounds {
    let border = (client.left - window.left).min(window.right - client.right);
    let mut inside = client;
    if vertical {
        inside.left = window.left + border;
        inside.right = window.right - border;
    }
    if horizontal {
        inside.bottom = window.bottom - border;
    }
    inside
}

/// The window rect whose client area is `monitor`.
pub fn fullscreen_window(monitor: Bounds, window: Bounds, client: Bounds) -> Bounds {
    frame_to_window(monitor, window, client)
}

pub fn meets(a: Bounds, b: Bounds) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// No other screen touches the `height` strip above or below `monitor`, so a hidden caption can't land on one.
pub fn alone_vertically(monitor: Bounds, height: i32, screens: &[Bounds]) -> bool {
    let above = Bounds {
        bottom: monitor.top,
        top: monitor.top - height,
        ..monitor
    };
    let below = Bounds {
        top: monitor.bottom,
        bottom: monitor.bottom + height,
        ..monitor
    };
    !screens
        .iter()
        .any(|&s| s != monitor && (meets(s, above) || meets(s, below)))
}

/// `b` moved down by `by` pixels.
pub fn lowered(b: Bounds, by: i32) -> Bounds {
    Bounds {
        top: b.top + by,
        bottom: b.bottom + by,
        ..b
    }
}

/// A point in one word, for an atomic: `x` high, `y` low.
pub fn pack_point(x: i32, y: i32) -> u64 {
    u64::from(x as u32) << 32 | u64::from(y as u32)
}

pub fn unpack_point(packed: u64) -> (i32, i32) {
    ((packed >> 32) as u32 as i32, packed as u32 as i32)
}

/// `b` with its bottom a pixel short when `short`: Explorer then shows that screen's taskbar (M9).
pub fn bottom_short(b: Bounds, short: bool) -> Bounds {
    Bounds {
        bottom: b.bottom - i32::from(short),
        ..b
    }
}

/// Height in pixels of the strip at a monitor's top that reveals the bar.
pub const TOP_EDGE: i32 = 2;

/// The reveal strip along the top of `monitor`.
pub fn top_edge(monitor: Bounds) -> Bounds {
    bar(monitor, TOP_EDGE)
}

/// The `height`-tall strip along the top of `monitor`, where the bar shows.
pub fn bar(monitor: Bounds, height: i32) -> Bounds {
    Bounds {
        bottom: monitor.top + height,
        ..monitor
    }
}

/// Whether the point is inside `b` (right and bottom exclusive).
pub fn contains(b: Bounds, x: i32, y: i32) -> bool {
    x >= b.left && x < b.right && y >= b.top && y < b.bottom
}

/// The frame overlaps at least 9/10 of the monitor's area; less means someone snapped or moved it.
pub fn covers_most(frame: Bounds, monitor: Bounds) -> bool {
    let w = i64::from(frame.right.min(monitor.right) - frame.left.max(monitor.left)).max(0);
    let h = i64::from(frame.bottom.min(monitor.bottom) - frame.top.max(monitor.top)).max(0);
    let area = i64::from(monitor.right - monitor.left) * i64::from(monitor.bottom - monitor.top);
    w * h * 10 >= area * 9
}

/// Someone snapped or moved it off `held`; its app's own undo, at the maximized rect there, is no such move. `now`: the monitor and work area it is on.
pub fn moved_off(frame: Bounds, held: Bounds, now: Option<(Bounds, Bounds)>) -> bool {
    let undone = now.is_some_and(|(on, work)| on == held && at_maximized_rect(frame, work));
    !undone && !covers_most(frame, held)
}

/// The widest invisible border a DWM frame leaves inside its window, at any scaling.
const FRAME_INSET: i32 = 48;

/// The visible frame of a window at `window`: DWM's, unless it is from before or after a move, then the window itself.
pub fn frame_in(window: Bounds, frame: Option<Bounds>) -> Bounds {
    let fits = |f: &Bounds| {
        [
            f.left - window.left,
            f.top - window.top,
            window.right - f.right,
            window.bottom - f.bottom,
        ]
        .iter()
        .all(|inset| (-1..=FRAME_INSET).contains(inset))
    };
    frame.filter(fits).unwrap_or(window)
}

/// A window got another scaling than it was held at, and not its held screen's: it is on its way to another screen.
pub fn changing_screen(held_dpi: u32, dpi: u32, screen_dpi: u32) -> bool {
    dpi != held_dpi && dpi != screen_dpi
}

/// How long the pointer rests at the top edge before the bar shows.
pub const REVEAL_DWELL: Duration = Duration::from_millis(300);
/// How long the pointer is away from the bar before it hides.
pub const HIDE_DELAY: Duration = Duration::from_millis(300);
/// How long the bar takes to slide in or out.
pub const SLIDE: Duration = Duration::from_millis(200);

/// Where the bar is in its show/hide cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hover {
    Hidden,
    Waiting(Instant),
    Shown,
    Leaving(Instant),
}

/// What to do to the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    Reveal,
    Conceal,
}

/// What the pointer and the window are doing right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pointer {
    pub inside: bool,
    pub pressed: bool,
    pub menu: bool,
}

/// The next hover state, and whether the bar must now show or hide.
pub fn hover(state: Hover, pointer: Pointer, now: Instant) -> (Hover, Option<Bar>) {
    let Pointer {
        inside,
        pressed,
        menu,
    } = pointer;
    match state {
        Hover::Hidden if menu => (Hover::Shown, Some(Bar::Reveal)),
        Hover::Hidden if inside => (Hover::Waiting(now), None),
        Hover::Hidden => (Hover::Hidden, None),
        Hover::Waiting(_) if menu => (Hover::Shown, Some(Bar::Reveal)),
        Hover::Waiting(_) if !inside => (Hover::Hidden, None),
        Hover::Waiting(since) if now.saturating_duration_since(since) >= REVEAL_DWELL => {
            (Hover::Shown, Some(Bar::Reveal))
        }
        Hover::Waiting(since) => (Hover::Waiting(since), None),
        Hover::Shown if inside || pressed || menu => (Hover::Shown, None),
        Hover::Shown => (Hover::Leaving(now), None),
        Hover::Leaving(_) if inside || pressed || menu => (Hover::Shown, None),
        Hover::Leaving(since) if now.saturating_duration_since(since) >= HIDE_DELAY => {
            (Hover::Hidden, Some(Bar::Conceal))
        }
        Hover::Leaving(since) => (Hover::Leaving(since), None),
    }
}

/// Pixels the slide has moved after `elapsed`: 0 to `height`, eased out.
pub fn slide_offset(height: i32, elapsed: Duration) -> i32 {
    let t = (elapsed.as_secs_f64() / SLIDE.as_secs_f64()).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    (f64::from(height) * eased).round() as i32
}

/// How long a placement gets to show before it is judged.
pub const PLACE_SETTLE: Duration = Duration::from_millis(500);
/// How many times an app that undoes a placement is asked again.
pub const FIGHT_TRIES: u32 = 3;

/// Whether a placement was asked for (and when) or has been seen to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placing {
    Asked(Instant),
    Placed,
}

/// What to do about a placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    Wait,
    Again,
    GiveUp,
}

/// Judges a placement: held, still settling, to be asked again, or given up on after `FIGHT_TRIES`.
pub fn placed(state: Placing, matches: bool, tries: u32, now: Instant) -> (Placing, Verdict) {
    if matches {
        return (Placing::Placed, Verdict::Fine);
    }
    match state {
        Placing::Asked(at) if now.saturating_duration_since(at) < PLACE_SETTLE => {
            (state, Verdict::Wait)
        }
        _ if tries < FIGHT_TRIES => (Placing::Asked(now), Verdict::Again),
        _ => (state, Verdict::GiveUp),
    }
}

/// A hidden caption wingspan has recorded, so a later run can put the window back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Concealment {
    pub hwnd: isize,
    pub pid: u32,
    pub set: Bounds,
    pub height: i32,
    pub plain: Bounds,
    pub back: Bounds,
}

/// One line per entry: 15 integers, in field order.
pub fn journal_text(entries: &[Concealment]) -> String {
    let mut text = String::new();
    for e in entries {
        let r = |b: Bounds| [b.left, b.top, b.right, b.bottom].map(i64::from);
        let mut nums = vec![i64::try_from(e.hwnd).unwrap_or_default(), i64::from(e.pid)];
        nums.extend(r(e.set));
        nums.push(i64::from(e.height));
        nums.extend(r(e.plain));
        nums.extend(r(e.back));
        let line: Vec<String> = nums.iter().map(i64::to_string).collect();
        text.push_str(&line.join(" "));
        text.push('\n');
    }
    text
}

/// The entries of a journal; a line that isn't exactly 15 fitting integers is skipped.
pub fn parse_journal(text: &str) -> Vec<Concealment> {
    text.lines().filter_map(parse_entry).collect()
}

fn parse_entry(line: &str) -> Option<Concealment> {
    let n: Vec<i64> = line
        .split_whitespace()
        .map(|w| w.parse().ok())
        .collect::<Option<_>>()?;
    let n: [i64; 15] = n.try_into().ok()?;
    let at = |i: usize| i32::try_from(n[i]).ok();
    let b = |i: usize| {
        Some(Bounds {
            left: at(i)?,
            top: at(i + 1)?,
            right: at(i + 2)?,
            bottom: at(i + 3)?,
        })
    };
    Some(Concealment {
        hwnd: isize::try_from(n[0]).ok()?,
        pid: u32::try_from(n[1]).ok()?,
        set: b(2)?,
        height: at(6)?,
        plain: b(7)?,
        back: b(11)?,
    })
}

/// Where to put a journaled window back, if it is still the same process's and still where wingspan left it.
pub fn recover_to(
    entry: &Concealment,
    pid: u32,
    window: Bounds,
    frame_top: i32,
    monitor_top: i32,
) -> Option<Bounds> {
    let left_here = within_a_pixel(window, entry.set)
        || within_a_pixel(window, lowered(entry.set, entry.height))
        || frame_top < monitor_top;
    (pid == entry.pid && left_here).then_some(entry.back)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_a_second_before_a_look_still_counts() {
        // Win+R at 1000, Run in front a second later: the look at 2000 checked since 1750.
        assert!(shortcut_counts(1000, 1750));
        assert!(shortcut_counts(1800, 1750));
        assert!(!shortcut_counts(100, 1750));
        assert!(!shortcut_counts(1750 - SHORTCUT_GRACE_MS, 1750));
        // Across the clock's wrap.
        assert!(shortcut_counts(u32::MAX - 100, 500));
    }

    const MON: Bounds = Bounds {
        left: 0,
        top: 0,
        right: 1000,
        bottom: 800,
    };
    const WORK: Bounds = Bounds {
        left: 0,
        top: 0,
        right: 1000,
        bottom: 760,
    };

    fn away(remembered: (i32, i32), pointer: (i32, i32)) -> Option<Bounds> {
        drag_away(WORK, remembered, pointer, MON, WORK)
    }

    #[test]
    fn drag_away_keeps_the_pointers_fraction_along_the_title() {
        // Middle of the title: the new window's middle is under the pointer.
        assert_eq!(away((400, 300), (500, 12)), Some(rect(300, 0, 700, 300)));
        // Quarter along: 100 px in.
        assert_eq!(away((400, 300), (250, 12)), Some(rect(150, 0, 550, 300)));
    }

    #[test]
    fn drag_away_at_the_edges_keeps_the_pointer_on_the_edge() {
        assert_eq!(away((400, 300), (0, 12)), Some(rect(0, 0, 400, 300)));
        assert_eq!(away((400, 300), (1000, 12)), Some(rect(600, 0, 1000, 300)));
    }

    #[test]
    fn drag_away_keeps_the_distance_from_the_top() {
        let got = away((400, 300), (500, 12)).unwrap();
        assert_eq!(12, 12 - got.top);
        // Never more than the new height minus one.
        let short = drag_away(rect(0, 0, 1000, 760), (400, 100), (500, 500), MON, WORK).unwrap();
        assert_eq!(short.top, 500 - 99);
    }

    #[test]
    fn drag_away_stays_inside_the_monitor() {
        // Top clamp: filled window starts above the pointer's row by a lot.
        let got = drag_away(rect(0, 0, 1000, 760), (400, 300), (500, 900), MON, WORK).unwrap();
        assert_eq!(got.bottom, 800);
        assert_eq!(got.top, 500);
        // Second monitor at negative coordinates.
        let mon2 = rect(-1024, 0, 0, 768);
        let work2 = rect(-1024, 0, 0, 728);
        let got = drag_away(work2, (400, 300), (0, 10), mon2, work2).unwrap();
        assert_eq!(got, rect(-400, 0, 0, 300));
        let got = drag_away(work2, (400, 300), (-1030, 10), mon2, work2).unwrap();
        assert_eq!(got.left, -1024);
    }

    #[test]
    fn drag_away_cuts_a_big_remembered_size_to_the_work_area() {
        let got = away((1500, 900), (500, 12)).unwrap();
        assert_eq!((got.right - got.left, got.bottom - got.top), (1000, 760));
        assert_eq!(got, rect(0, 0, 1000, 760));
        // Only one side too big: cut that side only.
        let got = away((1500, 300), (500, 12)).unwrap();
        assert_eq!((got.right - got.left, got.bottom - got.top), (1000, 300));
    }

    #[test]
    fn drag_away_does_nothing_for_a_size_that_is_already_the_work_area() {
        assert_eq!(away((1000, 760), (500, 12)), None);
        assert_eq!(away((1001, 759), (500, 12)), None);
        assert!(away((1002, 760), (500, 12)).is_some());
        assert!(away((1000, 300), (500, 12)).is_some());
    }

    #[test]
    fn drag_away_does_nothing_for_zero_sizes() {
        assert_eq!(away((0, 300), (500, 12)), None);
        assert_eq!(away((400, 0), (500, 12)), None);
        assert_eq!(
            drag_away(rect(5, 5, 5, 50), (400, 300), (5, 10), MON, WORK),
            None
        );
        assert_eq!(
            drag_away(WORK, (400, 300), (500, 12), MON, rect(0, 0, 0, 0)),
            None
        );
    }

    #[test]
    fn drag_away_survives_a_stale_pointer() {
        let got = away((400, 300), (-5000, -5000)).unwrap();
        assert_eq!(got, rect(0, 0, 400, 300));
        let got = away((400, 300), (9000, 9000)).unwrap();
        assert_eq!(got, rect(600, 500, 1000, 800));
    }

    #[test]
    fn remembered_size_is_the_frames_size() {
        let f = Back::Frame(rect(10, 20, 410, 320));
        assert_eq!(remembered_size(f, 8), (400, 300));
        // A placement is a window rect: its frame has no side/bottom borders.
        let p = Back::Placement(rect(100, 100, 516, 408));
        assert_eq!(remembered_size(p, 8), (400, 300));
    }

    #[test]
    fn remembered_size_framed_takes_the_windows_own_borders() {
        // A custom frame (Terminal, Chrome): its window rect is its frame.
        let custom = (rect(0, 0, 1024, 720), rect(0, 0, 1024, 720));
        let p = Back::Placement(rect(100, 100, 500, 400));
        assert_eq!(remembered_size_framed(p, custom, 8), (400, 300));
        // A standard frame: 7 px left, right and bottom, as measured.
        let plain = (rect(-7, 0, 1031, 727), rect(0, 0, 1024, 720));
        let p = Back::Placement(rect(100, 100, 514, 407));
        assert_eq!(remembered_size_framed(p, plain, 8), (400, 300));
        // A pair that is no border (measured at two places): the standard guess.
        let astray = (rect(-300, 0, 1031, 727), rect(0, 0, 1024, 720));
        let p = Back::Placement(rect(100, 100, 516, 408));
        assert_eq!(remembered_size_framed(p, astray, 8), (400, 300));
        // A frame is a frame, whatever the borders.
        let f = Back::Frame(rect(10, 20, 410, 320));
        assert_eq!(remembered_size_framed(f, custom, 8), (400, 300));
        assert_eq!(remembered_size_framed(f, plain, 8), (400, 300));
    }

    #[test]
    fn past_drag_rect_is_a_move_past_half_the_drag_size() {
        let press = (400, 15);
        // SM_CXDRAG = SM_CYDRAG = 4: 2 px either way is still a click.
        for (x, y) in [
            (400, 15),
            (402, 15),
            (398, 15),
            (400, 17),
            (400, 13),
            (402, 17),
        ] {
            assert!(!past_drag_rect(press, (x, y), 4, 4), "({x}, {y})");
        }
        for (x, y) in [(403, 15), (397, 15), (400, 18), (400, 12), (550, 215)] {
            assert!(past_drag_rect(press, (x, y), 4, 4), "({x}, {y})");
        }
        // Each axis by its own size.
        assert!(!past_drag_rect(press, (404, 15), 8, 2));
        assert!(past_drag_rect(press, (400, 17), 8, 2));
        // At negative coordinates (a screen left of the primary).
        assert!(!past_drag_rect((-600, 15), (-602, 15), 4, 4));
        assert!(past_drag_rect((-600, 15), (-603, 15), 4, 4));
        // Far apart, no overflow.
        assert!(past_drag_rect((i32::MIN, 0), (i32::MAX, 0), 4, 4));
    }

    #[test]
    fn may_drag_away_only_a_caption_press_before_the_move_loop() {
        let may = |caption, zoomed, enabled, looping| {
            may_drag_away(caption, true, zoomed, enabled, looping)
        };
        assert!(may(Some(true), false, true, Some(false)));
        // Not yet answered, or not the caption: unknown means nothing (C2).
        assert!(!may(None, false, true, Some(false)));
        assert!(!may(Some(false), false, true, Some(false)));
        // Maximized meanwhile: Windows' own drag gives it back.
        assert!(!may(Some(true), true, true, Some(false)));
        // Disabled by its modal dialog: Windows will not move it, so it would shrink in place.
        assert!(!may(Some(true), false, false, Some(false)));
        // A held press: the loop runs already and would undo the resize (C21).
        assert!(!may(Some(true), false, true, Some(true)));
        assert!(!may(Some(true), false, true, None));
        // Let go unseen (another desktop had the input): this move is no drag.
        assert!(!may_drag_away(Some(true), false, false, true, Some(false)));
    }

    /// A plain window filled to a 1024 × 720 work area: 7 px borders left, right and bottom.
    fn armed_plain() -> Armed {
        Armed {
            window: 0x1234,
            filled: rect(0, 0, 1024, 720),
            rect: rect(-7, 0, 1031, 727),
            remembered: (626, 413),
            border: 8,
            monitor: rect(0, 0, 1024, 768),
            work: rect(0, 0, 1024, 720),
        }
    }

    #[test]
    fn drag_away_rects_give_the_frame_and_its_window() {
        let armed = armed_plain();
        // Middle of the title: 313 px of the 626 left of the pointer.
        let (frame, window) = drag_away_rects(&armed, armed.rect, (512, 15)).unwrap();
        assert_eq!(frame, rect(199, 0, 825, 413));
        assert_eq!(window, rect(192, 0, 832, 420));
        // A custom frame: its window is its frame.
        let custom = Armed {
            rect: armed.filled,
            ..armed
        };
        let (frame, window) = drag_away_rects(&custom, custom.rect, (512, 15)).unwrap();
        assert_eq!(frame, rect(199, 0, 825, 413));
        assert_eq!(window, frame);
        // On a screen left of the primary.
        let left = Armed {
            filled: rect(-1024, 0, 0, 728),
            rect: rect(-1031, 0, 7, 735),
            monitor: rect(-1024, 0, 0, 768),
            work: rect(-1024, 0, 0, 728),
            ..armed
        };
        let (frame, window) = drag_away_rects(&left, left.rect, (-512, 15)).unwrap();
        assert_eq!(frame, rect(-825, 0, -199, 413));
        assert_eq!(window, rect(-832, 0, -192, 420));
    }

    #[test]
    fn drag_away_rects_leave_a_window_moved_since_it_was_armed() {
        let armed = armed_plain();
        let moved = Bounds {
            left: armed.rect.left + 40,
            right: armed.rect.right + 40,
            ..armed.rect
        };
        assert_eq!(drag_away_rects(&armed, moved, (512, 15)), None);
        // DPI rounding: a pixel off is the same place.
        let rounded = Bounds {
            right: armed.rect.right + 1,
            ..armed.rect
        };
        assert!(drag_away_rects(&armed, rounded, (512, 15)).is_some());
    }

    #[test]
    fn drag_away_rects_leave_a_window_with_nothing_to_resize() {
        // At least the work area on both sides: cut to it, which is where it is.
        let big = Armed {
            remembered: (1500, 900),
            ..armed_plain()
        };
        assert_eq!(drag_away_rects(&big, big.rect, (512, 15)), None);
        // Within a pixel of the work area.
        let same = Armed {
            remembered: (1023, 721),
            ..armed_plain()
        };
        assert_eq!(drag_away_rects(&same, same.rect, (512, 15)), None);
        // Too wide only: still a resize, to the work area's width.
        let wide = Armed {
            remembered: (1500, 413),
            ..armed_plain()
        };
        let (frame, _) = drag_away_rects(&wide, wide.rect, (512, 15)).unwrap();
        assert_eq!(frame, rect(0, 0, 1024, 413));
    }

    #[test]
    fn let_go_a_window_moved_at_full_size_gets_its_old_size_at_the_pointer() {
        let armed = armed_plain();
        let by = |dx, dy| {
            let r = armed.rect;
            rect(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy)
        };
        // Pressed at (512, 15), let go 200 left and down: the pointer keeps its fraction and depth.
        let (frame, window) = let_go_rects(&armed, by(-200, 200), (312, 215), armed.work).unwrap();
        assert_eq!(frame, rect(-1, 200, 625, 613));
        assert_eq!(window, rect(-8, 200, 632, 620));
        // Low on the screen it hangs over the edge, its title still at the pointer.
        let (frame, _) = let_go_rects(&armed, by(0, 600), (512, 615), armed.work).unwrap();
        assert_eq!(frame, rect(199, 600, 825, 1013));
        // On another screen of the same scaling.
        let other = rect(1024, 0, 2944, 1040);
        let (frame, _) = let_go_rects(&armed, by(1100, 40), (1612, 55), other).unwrap();
        assert_eq!(frame, rect(1299, 40, 1925, 453));
    }

    #[test]
    fn let_go_leaves_a_window_not_moved_snapped_or_with_no_other_size() {
        let armed = armed_plain();
        let at = (312, 215);
        let moved = rect(-207, 200, 831, 927);
        assert!(let_go_rects(&armed, moved, at, armed.work).is_some());
        // Cancelled: back where it was filled.
        assert_eq!(let_go_rects(&armed, armed.rect, at, armed.work), None);
        // Snapped to a half, or resized by its edge.
        let half = rect(-7, 0, 519, 727);
        assert_eq!(let_go_rects(&armed, half, at, armed.work), None);
        let wider = rect(-207, 200, 900, 927);
        assert_eq!(let_go_rects(&armed, wider, at, armed.work), None);
        // The size it had is the filled one, also as seen from a bigger screen.
        let same = Armed {
            remembered: (1024, 720),
            ..armed
        };
        assert_eq!(let_go_rects(&same, moved, at, armed.work), None);
        let big = rect(0, 0, 1920, 1040);
        assert_eq!(let_go_rects(&same, moved, at, big), None);
    }

    #[test]
    fn a_double_click_on_a_snapped_title_maximizes_once_the_snap_has_ended() {
        let pressed = Instant::now();
        let ms = |n| pressed + Duration::from_millis(n);
        let after = |moved, arranged, pending, gesture, spent, now| {
            unsnapped(Some(pressed), moved, arranged, pending, gesture, spent, now)
        };
        let title = Some(ms(1));
        assert_eq!(
            after(true, false, false, title, None, ms(40)),
            Unsnapped::Maximize
        );
        // Not moved yet: Windows has not ended the snap.
        assert_eq!(after(false, true, false, title, None, ms(5)), Unsnapped::No);
        assert_eq!(
            after(true, true, false, title, None, ms(9)),
            Unsnapped::Wait
        );
        assert_eq!(after(true, false, true, None, None, ms(9)), Unsnapped::Wait);
        // Not on the title bar, a gesture from before, or one spent by a maximize since.
        assert_eq!(after(true, false, false, None, None, ms(40)), Unsnapped::No);
        let before = pressed.checked_sub(Duration::from_millis(700));
        assert_eq!(
            after(true, false, false, before, None, ms(40)),
            Unsnapped::No
        );
        assert_eq!(
            after(true, false, false, title, Some(ms(20)), ms(40)),
            Unsnapped::No
        );
        // Moved long after it.
        assert_eq!(
            after(true, false, false, title, None, ms(1000)),
            Unsnapped::No
        );
        // It was not snapped.
        assert_eq!(
            unsnapped(None, true, false, false, title, None, ms(40)),
            Unsnapped::No
        );
    }

    #[test]
    fn only_a_minimize_by_the_going_screen_is_undone() {
        let changing = Instant::now();
        // Last seen not minimized, or minimized with the change or after it.
        assert!(minimized_by_change(None, changing));
        assert!(minimized_by_change(Some(changing), changing));
        let early = changing.checked_sub(Duration::from_millis(300)).unwrap();
        assert!(minimized_by_change(Some(early), changing));
        let late = changing + Duration::from_millis(700);
        assert!(minimized_by_change(Some(late), changing));
        // The user had put it away.
        let before = changing.checked_sub(Duration::from_secs(5)).unwrap();
        assert!(!minimized_by_change(Some(before), changing));
    }

    #[test]
    fn arm_with_needs_a_filled_normal_shown_window_and_its_size() {
        let back = Some(Back::Frame(rect(160, 120, 786, 533)));
        assert_eq!(arm_with(true, false, false, true, true, back), back);
        // Not filled (moved, put back, never filled by wingspan).
        assert_eq!(arm_with(false, false, false, true, true, back), None);
        // Excluded since its Fill, or its program runs above wingspan (elevated): stock Windows.
        assert_eq!(arm_with(true, true, false, true, true, back), None);
        // Maximized: Windows' own drag gives it back.
        assert_eq!(arm_with(true, false, true, true, true, back), None);
        // Minimized, hidden, gone, or DWM does not say where it is.
        assert_eq!(arm_with(true, false, false, false, true, back), None);
        // Paused: stock Windows.
        assert_eq!(arm_with(true, false, false, true, false, back), None);
        // No size to give back (filled at start with no normal place of its own).
        assert_eq!(arm_with(true, false, false, true, true, None), None);
    }

    #[test]
    fn a_frame_packs_into_one_message_parameter() {
        for frame in [
            rect(199, 0, 825, 413),
            rect(-825, 0, -199, 413),
            rect(-1024, -300, 0, 0),
            rect(i32::from(i16::MIN), -1, i32::from(i16::MAX), 32000),
        ] {
            assert_eq!(unpack_frame(pack_frame(frame)), frame);
        }
        // Past 16 bits (no screen is that big): each edge is cut, never wrapped.
        let huge = rect(-40000, 0, 40000, 70000);
        let edge = (i32::from(i16::MIN), i32::from(i16::MAX));
        assert_eq!(
            unpack_frame(pack_frame(huge)),
            rect(edge.0, 0, edge.1, edge.1)
        );
    }

    #[test]
    fn a_press_on_the_button_allows_two_pixels_and_needs_a_button() {
        let b = Bounds {
            left: 940,
            top: 1,
            right: 986,
            bottom: 31,
        };
        assert!(!on_button(960, 16, None), "no button, no press on it");
        assert!(on_button(960, 16, Some(b)));
        assert!(on_button(938, -1, Some(b)), "2 px out at the top-left");
        assert!(on_button(987, 32, Some(b)), "2 px out at the bottom-right");
        assert!(!on_button(937, 16, Some(b)), "3 px left");
        assert!(
            !on_button(988, 16, Some(b)),
            "3 px right (right is exclusive)"
        );
        assert!(!on_button(960, -2, Some(b)), "3 px above");
        assert!(
            !on_button(960, 33, Some(b)),
            "3 px below (bottom is exclusive)"
        );
    }

    #[test]
    fn opening_is_judged_by_when_the_events_happened() {
        let ms = Duration::from_millis;
        let seen = Instant::now();
        assert_eq!(opening_at(seen, seen + ms(300)), Some(ms(300)));
        assert_eq!(opening_at(seen, seen + ms(999)), Some(ms(999)));
        assert_eq!(opening_at(seen, seen + ms(1000)), None);
        assert_eq!(opening_at(seen, seen + ms(1300)), None);
        // Stamped a tick before the first sight: at it.
        assert_eq!(opening_at(seen + ms(16), seen), Some(ms(0)));
    }

    #[test]
    fn ticks_ago_counts_across_the_wrap() {
        let ms = Duration::from_millis;
        assert_eq!(ticks_ago(1_000, 1_000), ms(0));
        assert_eq!(ticks_ago(1_600, 1_000), ms(600));
        // The tick count wrapped between the event and now.
        assert_eq!(ticks_ago(100, u32::MAX - 99), ms(200));
        assert_eq!(ticks_ago(0, u32::MAX), ms(1));
    }

    const MAXIMIZE: Facts = Facts {
        enabled: true,
        excluded: false,
        tracked: false,
        gone: false,
        covering: false,
        moved_screen: false,
        just_entered: false,
        landing: false,
        was_maximized: false,
        maximized: true,
        minimized: false,
        fullscreen: false,
        foreground: true,
        opening: false,
        trigger: Trigger::FullScreen,
        just_filled: false,
    };
    /// Full screen: a normal window covering its monitor.
    const TRACKED: Facts = Facts {
        tracked: true,
        was_maximized: false,
        maximized: false,
        covering: true,
        ..MAXIMIZE
    };

    #[test]
    fn a_near_miss_is_a_few_pixels_on_every_edge() {
        let m = rect(0, 0, 1024, 768);
        assert!(near_miss(rect(-1, 0, 1025, 768), m));
        assert!(near_miss(m, m));
        assert!(
            !near_miss(rect(-8, 0, 1032, 776), m),
            "a maximized window's rect"
        );
        assert!(!near_miss(rect(100, 0, 1124, 768), m), "dragged");
        assert!(!near_miss(rect(0, 0, 900, 768), m), "resized");
    }

    #[test]
    fn an_oversize_cover_or_a_near_miss_is_corrected_not_a_drag() {
        let m = rect(0, 0, 1024, 768);
        assert!(
            correctable(rect(-8, -8, 1032, 776), m),
            "a frameless window, borders guessed"
        );
        assert!(correctable(rect(1, 0, 1024, 767), m), "a pixel short");
        assert!(!correctable(rect(100, 0, 1124, 768), m), "dragged");
        assert!(!correctable(rect(0, 0, 900, 768), m), "resized");
    }

    #[test]
    fn tracked_window_decisions() {
        assert_eq!(decide(TRACKED), Action::Nothing); // covering its monitor
        assert_eq!(
            decide(Facts {
                maximized: true,
                ..TRACKED
            }),
            Action::Leave
        ); // maximize toggles back
        assert_eq!(
            decide(Facts {
                maximized: true,
                just_entered: true,
                ..TRACKED
            }),
            Action::Nothing
        ); // app fights
        assert_eq!(
            decide(Facts {
                gone: true,
                ..TRACKED
            }),
            Action::Leave
        );
        assert_eq!(
            decide(Facts {
                minimized: true,
                covering: false,
                ..TRACKED
            }),
            Action::Nothing
        );
        assert_eq!(
            decide(Facts {
                fullscreen: true,
                ..TRACKED
            }),
            Action::Nothing
        ); // F11, video
        assert_eq!(
            decide(Facts {
                covering: false,
                ..TRACKED
            }),
            Action::Forget
        ); // shrunk or dragged
        assert_eq!(
            decide(Facts {
                moved_screen: true,
                ..TRACKED
            }),
            Action::Forget
        );
        // Paused or excluded since: a tracked window still leaves.
        assert_eq!(
            decide(Facts {
                enabled: false,
                maximized: true,
                ..TRACKED
            }),
            Action::Leave
        );
    }

    #[test]
    fn a_cover_lands_soon_or_never() {
        // The last look comes 50 ms after the full screen's first second.
        assert!(still_landing(
            false,
            FILL_SETTLE + Duration::from_millis(50)
        ));
        // Snapped minutes later: it stays where it was put.
        assert!(!still_landing(false, SETTLE_CAP));
        assert!(!still_landing(true, Duration::ZERO));
    }

    #[test]
    fn maximized_rect_is_the_work_area_with_borders() {
        let b = |left, top, right, bottom| Bounds {
            left,
            top,
            right,
            bottom,
        };
        let work = b(-1024, 0, 0, 720);
        for at in [work, b(-1032, -8, 8, 728), b(-1024, -8, 0, 720)] {
            assert!(at_maximized_rect(at, work), "{at:?}");
        }
        // Snapped to a half, dragged, or an old size.
        for at in [
            b(-1024, 0, -512, 720),
            b(-1004, 20, 20, 740),
            b(-900, 100, -260, 520),
        ] {
            assert!(!at_maximized_rect(at, work), "{at:?}");
        }
    }

    #[test]
    fn covering_allows_a_pixel_and_oversize() {
        let m = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 768,
        };
        assert!(covers(m, m));
        assert!(covers(
            Bounds {
                left: -1,
                top: 0,
                right: 1025,
                bottom: 768
            },
            m
        ));
        assert!(covers(
            Bounds {
                left: -8,
                top: -8,
                right: 1032,
                bottom: 776
            },
            m
        )); // M11 may oversize
        assert!(!covers(
            Bounds {
                left: 0,
                top: 0,
                right: 1024,
                bottom: 728
            },
            m
        )); // work area
    }

    #[test]
    fn a_pure_move_at_full_size_takes_the_old_size() {
        let monitor = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 768,
        };
        let work = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 728,
        };
        let old = Bounds {
            left: 100,
            top: 100,
            right: 700,
            bottom: 500,
        };
        let dragged = Bounds {
            left: 200,
            top: 150,
            right: 1224,
            bottom: 918,
        };
        assert_eq!(
            after_moved_off(old, dragged, monitor, work),
            Some(Bounds {
                left: 200,
                top: 150,
                right: 800,
                bottom: 550
            })
        );
        let far = Bounds {
            left: 900,
            top: 600,
            right: 1924,
            bottom: 1368,
        };
        assert_eq!(
            after_moved_off(old, far, monitor, work),
            Some(Bounds {
                left: 424,
                top: 328,
                right: 1024,
                bottom: 728
            }),
            "clamped into the work area"
        );
        let resized = Bounds {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        };
        assert_eq!(after_moved_off(old, resized, monitor, work), None);
    }

    #[test]
    fn a_move_at_full_width_takes_its_old_size_when_taller() {
        let monitor = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 768,
        };
        let work = Bounds {
            bottom: 728,
            ..monitor
        };
        let old = Bounds {
            left: 100,
            top: 100,
            right: 700,
            bottom: 500,
        };
        // M11's concealed caption, shown again: the frame is a caption (31 px) taller than the monitor.
        let taller = Bounds {
            left: 200,
            top: 119,
            right: 1224,
            bottom: 918,
        };
        assert_eq!(
            after_moved_off(old, taller, monitor, work),
            Some(Bounds {
                left: 200,
                top: 119,
                right: 800,
                bottom: 519
            })
        );
        let narrower = Bounds {
            right: 1200,
            ..taller
        };
        assert_eq!(after_moved_off(old, narrower, monitor, work), None);
        let shorter = Bounds {
            bottom: 819,
            ..taller
        };
        assert_eq!(after_moved_off(old, shorter, monitor, work), None);
        let a_pixel_short = Bounds {
            bottom: 119 + 767,
            ..taller
        };
        assert!(after_moved_off(old, a_pixel_short, monitor, work).is_some());
        let two_short = Bounds {
            bottom: 119 + 766,
            ..taller
        };
        assert_eq!(after_moved_off(old, two_short, monitor, work), None);
        // The caption shown again: the client fills the screen, a 1 px border each side outside it.
        let bordered = Bounds {
            left: 199,
            right: 1225,
            ..taller
        };
        assert_eq!(
            after_moved_off(old, bordered, monitor, work),
            Some(Bounds {
                left: 199,
                top: 119,
                right: 799,
                bottom: 519
            })
        );
        let three_wider = Bounds {
            right: 1226,
            ..bordered
        };
        assert_eq!(after_moved_off(old, three_wider, monitor, work), None);
    }

    #[test]
    fn maximize_by_hand_enters() {
        assert_eq!(decide(MAXIMIZE), Action::Enter);
    }

    #[test]
    fn enter_is_blocked_by() {
        for f in [
            Facts {
                enabled: false,
                ..MAXIMIZE
            }, // paused
            Facts {
                excluded: true,
                ..MAXIMIZE
            }, // exclusion list
            Facts {
                foreground: false,
                ..MAXIMIZE
            }, // background window maximized itself
            Facts {
                was_maximized: true,
                ..MAXIMIZE
            }, // already maximized when last seen (re-shown)
            Facts {
                maximized: false,
                ..MAXIMIZE
            }, // not maximized
            Facts {
                gone: true,
                ..MAXIMIZE
            }, // hidden or destroyed
            Facts {
                minimized: true,
                ..MAXIMIZE
            }, // minimized
            Facts {
                fullscreen: true,
                ..MAXIMIZE
            }, // went fullscreen (Windows may also report it maximized)
            Facts {
                fullscreen: true,
                maximized: false,
                ..MAXIMIZE
            }, // went fullscreen, not maximized
        ] {
            assert_eq!(decide(f), Action::Nothing, "{f:?}");
        }
    }

    #[test]
    fn untracked_maximize_by_trigger() {
        assert_eq!(decide(MAXIMIZE), Action::Enter); // trigger FullScreen
        assert_eq!(
            decide(Facts {
                trigger: Trigger::Fill,
                ..MAXIMIZE
            }),
            Action::Fill
        );
        assert_eq!(
            decide(Facts {
                opening: true,
                ..MAXIMIZE
            }),
            Action::Fill
        );
        // Opening fills even in the background: it switches nothing.
        assert_eq!(
            decide(Facts {
                opening: true,
                foreground: false,
                ..MAXIMIZE
            }),
            Action::Fill
        );
        assert_eq!(
            decide(Facts {
                trigger: Trigger::Fill,
                foreground: false,
                ..MAXIMIZE
            }),
            Action::Nothing
        );
    }

    #[test]
    fn fill_is_blocked_by() {
        for f in [
            Facts {
                enabled: false,
                opening: true,
                ..MAXIMIZE
            },
            Facts {
                excluded: true,
                trigger: Trigger::Fill,
                ..MAXIMIZE
            },
            Facts {
                fullscreen: true,
                opening: true,
                ..MAXIMIZE
            },
            Facts {
                minimized: true,
                opening: true,
                ..MAXIMIZE
            },
            Facts {
                was_maximized: true,
                opening: true,
                ..MAXIMIZE
            },
            Facts {
                gone: true,
                opening: true,
                ..MAXIMIZE
            },
        ] {
            assert_eq!(decide(f), Action::Nothing, "{f:?}");
        }
    }

    #[test]
    fn refill_is_not_entered() {
        // The app maximized it again right after the Fill: left alone, never full screen.
        assert_eq!(
            decide(Facts {
                just_filled: true,
                ..MAXIMIZE
            }),
            Action::Nothing
        );
        assert_eq!(
            decide(Facts {
                just_filled: true,
                opening: true,
                ..MAXIMIZE
            }),
            Action::Nothing
        );
        // A fresh Fill gesture still fills (double-click on a filled window toggles back).
        assert_eq!(
            decide(Facts {
                just_filled: true,
                trigger: Trigger::Fill,
                ..MAXIMIZE
            }),
            Action::Fill
        );
    }

    #[test]
    fn tracked_windows_ignore_fill_facts() {
        assert_eq!(
            decide(Facts {
                trigger: Trigger::Fill,
                opening: true,
                ..TRACKED
            }),
            Action::Nothing
        );
        assert_eq!(
            decide(Facts {
                maximized: true,
                trigger: Trigger::Fill,
                ..TRACKED
            }),
            Action::Leave
        );
    }

    #[test]
    fn double_click_needs_same_window_time_and_place() {
        let a = Click {
            at_ms: 1000,
            x: 100,
            y: 10,
            window: 7,
        };
        assert!(is_double_click(
            a,
            Click {
                at_ms: 1400,
                x: 102,
                y: 11,
                ..a
            },
            500,
            4,
            4
        ));
        assert!(!is_double_click(a, Click { at_ms: 1501, ..a }, 500, 4, 4)); // too late
        assert!(!is_double_click(a, Click { x: 103, ..a }, 500, 4, 4)); // outside half the width
        assert!(!is_double_click(a, Click { y: 13, ..a }, 500, 4, 4)); // outside half the height
        assert!(!is_double_click(a, Click { window: 8, ..a }, 500, 4, 4));
        // Across the tick wrap.
        let w = Click {
            at_ms: u32::MAX - 100,
            ..a
        };
        assert!(is_double_click(w, Click { at_ms: 200, ..w }, 500, 4, 4));
    }

    #[test]
    fn trigger_needs_an_unspent_gesture_within_its_window() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(trigger_for(None, None, t), Trigger::FullScreen);
        // However slow the app: up to three seconds.
        assert_eq!(trigger_for(Some(t), None, t + ms(500)), Trigger::Fill);
        assert_eq!(trigger_for(Some(t), None, t + ms(2900)), Trigger::Fill);
        assert_eq!(trigger_for(Some(t), None, t + ms(3000)), Trigger::Fill);
        assert_eq!(
            trigger_for(Some(t), None, t + ms(3001)),
            Trigger::FullScreen
        );
        // Event stamped a tick before the gesture's own time still counts.
        assert_eq!(trigger_for(Some(t + ms(16)), None, t), Trigger::Fill);
        // Spent by a turn that saw the window's maximized state change after it.
        assert_eq!(
            trigger_for(Some(t), Some(t + ms(100)), t + ms(300)),
            Trigger::FullScreen
        );
        assert_eq!(
            trigger_for(Some(t), Some(t), t + ms(300)),
            Trigger::FullScreen
        );
        // A newer gesture than the spending turn is fresh.
        assert_eq!(
            trigger_for(Some(t + ms(200)), Some(t + ms(100)), t + ms(300)),
            Trigger::Fill
        );
    }

    #[test]
    fn a_stale_gesture_is_told_only_if_unspent_and_too_old() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(stale_gesture(None, None, t + ms(4000)), None);
        assert_eq!(stale_gesture(Some(t), None, t + ms(3000)), None);
        assert_eq!(stale_gesture(Some(t), None, t + ms(4000)), Some(ms(4000)));
        assert_eq!(stale_gesture(Some(t), Some(t + ms(10)), t + ms(4000)), None);
    }

    #[test]
    fn any_change_of_maximized_state_spends_a_gesture() {
        // (was maximized, maximized, minimized, gone)
        assert!(spends_gesture(false, true, false, false)); // maximized: used
        assert!(spends_gesture(true, false, false, false)); // restored: dropped
        assert!(spends_gesture(false, false, true, false)); // minimized: dropped
        assert!(spends_gesture(false, false, false, true)); // closed or hidden: dropped
        assert!(!spends_gesture(false, false, false, false)); // moved, still normal
        assert!(!spends_gesture(true, true, false, false)); // still maximized
    }

    fn hits(child: Option<Hit>, root: Option<Hit>) -> Hits {
        Hits { child, root }
    }

    #[test]
    fn a_child_caption_is_a_caption_before_the_root_answers() {
        assert_eq!(resolve(hits(Some(Hit::Caption), None), false), Some(true));
        assert_eq!(
            resolve(hits(Some(Hit::Caption), Some(Hit::Other)), false),
            Some(true)
        );
    }

    #[test]
    fn a_press_drags_away_only_by_a_title_bar_the_root_draws() {
        use Hit::{Caption, Missing, Other};
        // The root under the pointer: its one answer (in the child's place) decides.
        assert_eq!(press_caption(hits(Some(Caption), None), true), Some(true));
        assert_eq!(press_caption(hits(Some(Other), None), true), Some(false));
        assert_eq!(press_caption(hits(Some(Missing), None), true), Some(false));
        assert_eq!(press_caption(hits(None, None), true), None);
        // A child that passes the press on (a label in a title bar the root draws): the root's.
        assert_eq!(
            press_caption(hits(Some(Other), Some(Caption)), false),
            Some(true)
        );
        assert_eq!(
            press_caption(hits(Some(Missing), Some(Caption)), false),
            Some(true)
        );
        assert_eq!(
            press_caption(hits(Some(Other), Some(Other)), false),
            Some(false)
        );
        assert_eq!(
            press_caption(hits(Some(Other), Some(Missing)), false),
            Some(false)
        );
        // A title bar that is a window of its own (File Explorer, Terminal): it moves as it is.
        assert_eq!(
            press_caption(hits(Some(Caption), Some(Other)), false),
            Some(false)
        );
        assert_eq!(
            press_caption(hits(Some(Caption), Some(Caption)), false),
            Some(false)
        );
        assert_eq!(press_caption(hits(Some(Caption), None), false), Some(false));
        // A root's caption waits for the child; a root's no needs no child.
        assert_eq!(press_caption(hits(None, Some(Caption)), false), None);
        assert_eq!(press_caption(hits(Some(Other), None), false), None);
        assert_eq!(press_caption(hits(None, Some(Other)), false), Some(false));
    }

    #[test]
    fn a_child_with_no_caption_waits_for_the_root() {
        for child in [Hit::Other, Hit::Missing] {
            // Missing (the send failed) behaves as Other.
            assert_eq!(resolve(hits(Some(child), None), false), None, "{child:?}");
            assert_eq!(
                resolve(hits(Some(child), Some(Hit::Caption)), false),
                Some(true),
                "{child:?}"
            );
            assert_eq!(
                resolve(hits(Some(child), Some(Hit::Other)), false),
                Some(false),
                "{child:?}"
            );
            assert_eq!(
                resolve(hits(Some(child), Some(Hit::Missing)), false),
                Some(false),
                "{child:?}"
            );
        }
    }

    #[test]
    fn a_root_caption_needs_no_child_answer() {
        // Either way it is a caption: a child caption, or the root's after a child's no.
        assert_eq!(resolve(hits(None, Some(Hit::Caption)), false), Some(true));
        // A root's no still waits for the child.
        assert_eq!(resolve(hits(None, Some(Hit::Other)), false), None);
        assert_eq!(resolve(hits(None, Some(Hit::Missing)), false), None);
    }

    #[test]
    fn the_same_window_resolves_on_its_one_answer() {
        assert_eq!(resolve(hits(Some(Hit::Caption), None), true), Some(true));
        assert_eq!(resolve(hits(Some(Hit::Other), None), true), Some(false));
        assert_eq!(resolve(hits(Some(Hit::Missing), None), true), Some(false));
        assert_eq!(resolve(hits(None, None), true), None);
    }

    #[test]
    fn nothing_answered_is_still_waiting() {
        assert_eq!(resolve(Hits::default(), false), None);
        assert_eq!(resolve(Hits::default(), true), None);
    }

    #[test]
    fn a_hit_test_is_pending_on_its_root_while_young() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let open = [(7, t), (8, t + ms(100))];
        assert!(hit_pending_on(open, 7, t + ms(299)));
        assert!(!hit_pending_on(open, 7, t + HIT_PENDING));
        assert!(hit_pending_on(open, 8, t + ms(350)));
        assert!(!hit_pending_on(open, 9, t));
        assert!(!hit_pending_on([], 7, t));
        // Asked a tick after the clock read: still young.
        assert!(hit_pending_on([(7, t + ms(5))], 7, t));
    }

    #[test]
    fn a_lost_hook_is_set_again_once_till_it_sees_an_event() {
        let mut armed = true;
        // (moved, saw): healthy, then a still pointer.
        assert!(!hook_lost(&mut armed, true, true));
        assert!(!hook_lost(&mut armed, false, false));
        // Moved unseen (over an elevated window, or by SetCursorPos): once.
        assert!(hook_lost(&mut armed, true, false));
        assert!(!hook_lost(&mut armed, true, false));
        assert!(!hook_lost(&mut armed, false, false));
        assert!(!hook_lost(&mut armed, true, false));
        // An event seen arms it again.
        assert!(!hook_lost(&mut armed, false, true));
        assert!(hook_lost(&mut armed, true, false));
    }

    #[test]
    fn a_failed_reset_is_tried_again_at_the_next_check() {
        let mut armed = true;
        assert!(hook_lost(&mut armed, true, false));
        rearm(&mut armed, true, false);
        assert!(hook_lost(&mut armed, true, false));
        rearm(&mut armed, true, false);
        assert!(hook_lost(&mut armed, true, false));
        // It worked: disarmed till an event is seen.
        rearm(&mut armed, true, true);
        assert!(!hook_lost(&mut armed, true, false));
        assert!(!hook_lost(&mut armed, false, true));
        assert!(hook_lost(&mut armed, true, false));
        // Not lost: nothing changes.
        let mut idle = false;
        rearm(&mut idle, false, false);
        assert!(!idle);
    }

    #[test]
    fn a_missed_key_sets_a_lost_hook_again_at_once_till_a_reset_fails() {
        // A fresh loss: the first key the hook never saw.
        let mut armed = true;
        assert!(missed_key_lost(&mut armed, false));
        assert!(!armed);
        // Set again and no key seen since: nothing.
        assert!(!missed_key_lost(&mut armed, false));
        // A re-set failing: keys leave it to the check, armed for it.
        let mut armed = true;
        assert!(!missed_key_lost(&mut armed, true));
        assert!(armed);
    }

    #[test]
    fn a_failed_keys_reset_is_tried_again_at_each_check_with_keys_typed() {
        // (typed, saw) at each check.
        let mut armed = true;
        assert!(missed_key_lost(&mut armed, false));
        rearm(&mut armed, true, false);
        // Failing: more missed keys wait for the check.
        assert!(!missed_key_lost(&mut armed, true));
        assert!(!missed_key_lost(&mut armed, true));
        // A check with nothing typed tells nothing; one after keys the hook missed tries again.
        assert!(!hook_lost(&mut armed, false, false));
        assert!(hook_lost(&mut armed, true, false));
        rearm(&mut armed, true, false);
        assert!(hook_lost(&mut armed, true, false));
        // It worked: disarmed till the hook sees a key, then a missed key sets it again at once.
        rearm(&mut armed, true, true);
        assert!(!missed_key_lost(&mut armed, false));
        assert!(!hook_lost(&mut armed, true, false));
        assert!(!hook_lost(&mut armed, false, true));
        assert!(missed_key_lost(&mut armed, false));
    }

    #[test]
    fn gestures_are_kept_per_window() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut kept = Vec::new();
        note_gesture(&mut kept, 7, Gesture::TitleDoubleClick, t);
        note_gesture(&mut kept, 8, Gesture::DragToTop, t + ms(50));
        // Two quick gestures on two windows: neither is lost.
        assert_eq!(gesture_on(&kept, 7), Some((Gesture::TitleDoubleClick, t)));
        assert_eq!(gesture_on(&kept, 8), Some((Gesture::DragToTop, t + ms(50))));
        assert_eq!(gesture_on(&kept, 9), None);
        // The latest per window.
        note_gesture(&mut kept, 7, Gesture::DragToTop, t + ms(100));
        assert_eq!(
            gesture_on(&kept, 7),
            Some((Gesture::DragToTop, t + ms(100)))
        );
        assert_eq!(kept.len(), 2);
        // Old ones go when another is noted.
        note_gesture(
            &mut kept,
            9,
            Gesture::TitleDoubleClick,
            t + GESTURE_KEPT + ms(60),
        );
        assert_eq!(gesture_on(&kept, 8), None);
        assert_eq!(
            gesture_on(&kept, 7),
            Some((Gesture::DragToTop, t + ms(100)))
        );
    }

    #[test]
    fn a_press_after_the_fill_ends_the_fight_window() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert!(!just_filled(None, None, t));
        assert!(just_filled(Some(t), None, t + ms(999)));
        assert!(!just_filled(Some(t), None, t + ms(1000)));
        // The press that asked for the Fill came before it.
        assert!(just_filled(Some(t + ms(20)), Some(t), t + ms(300)));
        // A press on the window since (its maximize button): the user, not the app fighting.
        assert!(!just_filled(Some(t), Some(t + ms(200)), t + ms(300)));
    }

    #[test]
    fn maximized_late_needs_a_first_move_past_the_grace() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        // Opened maximized: one event, or a first move close after it.
        assert!(!maximized_late(true, t, None));
        assert!(!maximized_late(true, t, Some(t)));
        assert!(!maximized_late(true, t, Some(t + ms(999))));
        // Shown, then maximized by hand while wingspan was held up.
        assert!(maximized_late(true, t, Some(t + ms(1000))));
        assert!(maximized_late(true, t, Some(t + ms(1500))));
        assert!(!maximized_late(false, t, Some(t + ms(1500))));
    }

    #[test]
    fn a_maximize_found_late_waits_for_its_move() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        // Paused from t: its show comes alone at 2 s, the move that maximized it is still queued.
        assert!(maximize_unheard(true, t, None, t + ms(2000)));
        assert!(maximize_unheard(true, t, None, t + ms(1000)));
        // In time: it opened maximized, whatever comes after.
        assert!(!maximize_unheard(true, t, None, t + ms(999)));
        // Its move is in, early or late: that decides.
        assert!(!maximize_unheard(true, t, Some(t + ms(1300)), t + ms(2000)));
        assert!(!maximize_unheard(true, t, Some(t), t + ms(2000)));
        assert!(!maximize_unheard(false, t, None, t + ms(2000)));
    }

    /// A held-up turn's location changes, merged as the watcher merges them: (first, last).
    fn turn(moves: &[Instant]) -> (Option<Instant>, Option<Instant>) {
        moves.iter().fold((None, None), |(first, last), &at| {
            (earliest(first, Some(at)), last.max(Some(at)))
        })
    }

    #[test]
    fn a_held_up_turn_is_judged_by_its_first_move() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        // Shown at t, maximized at 0.2 s, the app still moving it at 1.4 s: opened maximized.
        let (first, last) = turn(&[t + ms(200), t + ms(800), t + ms(1400)]);
        assert_eq!(first, Some(t + ms(200)));
        assert_eq!(last, Some(t + ms(1400)));
        assert!(!maximized_late(true, t, first));
        // Queued out of order (a stale stamp counts as now): still the earliest.
        let (first, _) = turn(&[t + ms(1400), t + ms(200)]);
        assert!(!maximized_late(true, t, first));
        // Shown, first moved at 1.3 s: maximized by hand while wingspan was held up.
        let (first, _) = turn(&[t + ms(1300), t + ms(1600)]);
        assert!(maximized_late(true, t, first));
        // A turn with one event: as before.
        assert!(!maximized_late(true, t, turn(&[]).0));
        assert!(!maximized_late(true, t, turn(&[t]).0));
        assert!(maximized_late(true, t, turn(&[t + ms(1300)]).0));
    }

    #[test]
    fn earliest_keeps_a_move_over_none() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(earliest(None, None), None);
        assert_eq!(earliest(None, Some(t)), Some(t));
        assert_eq!(earliest(Some(t), None), Some(t));
        assert_eq!(earliest(Some(t + ms(5)), Some(t)), Some(t));
        assert_eq!(earliest(Some(t), Some(t + ms(5))), Some(t));
    }

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Bounds {
        Bounds {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn fill_plan_fills_then_comes_back() {
        let work = rect(0, 0, 1920, 1032);
        let small = Back::Frame(rect(200, 100, 1000, 700));
        let normal = Back::Placement(rect(150, 80, 960, 700));
        let before = Some(rect(200, 100, 1000, 700));
        assert_eq!(
            fill_plan(false, before, work, Some(small), None),
            Plan::Fill(work, Some(small))
        );
        assert_eq!(
            fill_plan(false, Some(work), work, None, Some(small)),
            Plan::Back(small)
        );
        assert_eq!(
            fill_plan(false, Some(work), work, None, Some(normal)),
            Plan::Back(normal)
        );
        assert_eq!(
            fill_plan(false, Some(work), work, None, None),
            Plan::Fill(work, None)
        );
        // Opened maximized: its normal place.
        assert_eq!(
            fill_plan(false, None, work, Some(normal), None),
            Plan::Fill(work, Some(normal))
        );
        // Nothing new to remember: the old place stays.
        assert_eq!(
            fill_plan(false, before, work, None, Some(normal)),
            Plan::Fill(work, Some(normal))
        );
    }

    #[test]
    fn fill_plan_knows_a_filled_window_by_its_flag() {
        let work = rect(0, 0, 1024, 720);
        let normal = Back::Placement(rect(150, 80, 960, 700));
        let small = Back::Frame(rect(200, 100, 1000, 700));
        // A custom frame DWM measures 6 px off the work area: filled by wingspan, so back.
        let off = Some(rect(0, 0, 1024, 714));
        assert_eq!(
            fill_plan(true, off, work, Some(small), Some(normal)),
            Plan::Back(normal)
        );
        // Not filled by wingspan, at a frame off the work area: filled, as before.
        assert_eq!(
            fill_plan(false, off, work, Some(small), Some(normal)),
            Plan::Fill(work, Some(small))
        );
        // Sized to the work area by its app (no flag): still put back, as today.
        assert_eq!(
            fill_plan(false, Some(work), work, Some(small), Some(normal)),
            Plan::Back(normal)
        );
        // Filled, frame unknown: back; nothing remembered: filled again.
        assert_eq!(
            fill_plan(true, None, work, None, Some(small)),
            Plan::Back(small)
        );
        assert_eq!(
            fill_plan(true, off, work, None, None),
            Plan::Fill(work, None)
        );
    }

    #[test]
    fn filled_still_while_at_its_target_or_where_it_settled() {
        let work = rect(0, 0, 1024, 720);
        let settled = rect(0, 0, 1022, 714);
        // At the target, within a pixel (DPI rounding).
        assert!(filled_still(true, Some(work), work, None));
        assert!(filled_still(true, Some(rect(-1, 1, 1023, 721)), work, None));
        // Where DWM said it settled (a custom frame, or an app sizing itself in steps).
        assert!(filled_still(true, Some(settled), work, Some(settled)));
        assert!(filled_still(
            true,
            Some(rect(1, 0, 1023, 715)),
            work,
            Some(settled)
        ));
        // Unknown frame: kept.
        assert!(filled_still(true, None, work, Some(settled)));
        // Moved or resized elsewhere: no longer filled.
        assert!(!filled_still(true, Some(settled), work, None));
        assert!(!filled_still(
            true,
            Some(rect(0, 0, 1024, 718)),
            work,
            Some(settled)
        ));
        assert!(!filled_still(
            true,
            Some(rect(200, 100, 1000, 700)),
            work,
            Some(settled)
        ));
        // Never set, never kept.
        assert!(!filled_still(false, Some(work), work, Some(work)));
        assert!(!filled_still(false, None, work, None));
    }

    fn settle_to(settle: Settle, here: bool, correct: bool) -> SettleStep {
        SettleStep {
            settle,
            here,
            correct,
        }
    }

    #[test]
    fn settle_step_corrects_any_frame_off_target_once_and_in_time() {
        let target = rect(0, 0, 1024, 720);
        let landing = |frame, over| settle_step(Settle::Landing, None, frame, target, over, over);
        // A pixel off (border guess 8, real 7) is corrected too: exact, as the owner's Mac.
        for off in [
            rect(-8, 0, 1032, 728),
            rect(0, 0, 1024, 722),
            rect(-1, 0, 1025, 721),
            rect(1, -1, 1023, 721),
        ] {
            assert_eq!(
                landing(off, false),
                settle_to(Settle::Corrected, true, true)
            );
            assert!(!landing(off, true).correct, "too late for {off:?}");
            // The same frame: the correction is still on its way. The next other one is where it settled.
            let corrected =
                |frame| settle_step(Settle::Corrected, Some(off), frame, target, false, false);
            assert_eq!(corrected(off), settle_to(Settle::Corrected, false, false));
            assert_eq!(corrected(target), settle_to(Settle::Done, true, false));
        }
        assert_eq!(SETTLE_CAP, FILL_SETTLE * 2);
    }

    #[test]
    fn settle_step_takes_a_stepped_window_that_lands_short_after_its_target() {
        let target = rect(0, 0, 1024, 720);
        let stepped = rect(0, 0, 1022, 714);
        // Seen in the middle of its restore, at the maximized frame: not where it settled yet.
        let first = settle_step(Settle::Landing, None, target, target, false, false);
        assert_eq!(first, settle_to(Settle::Corrected, true, false));
        let look = |frame, over, late| {
            settle_step(Settle::Corrected, Some(target), frame, target, over, late)
        };
        let next = |frame, over| look(frame, over, false);
        assert_eq!(
            next(target, false),
            settle_to(Settle::Corrected, false, false)
        );
        assert_eq!(next(stepped, false), settle_to(Settle::Done, true, false));
        // Seen late, wingspan held up, but it happened in time.
        assert_eq!(next(stepped, true), settle_to(Settle::Done, true, false));
        assert_eq!(next(target, true), settle_to(Settle::Done, false, false));
        // Sized to just short of the work area long after it landed, by a tool say: not its Fill's step.
        assert_eq!(
            look(stepped, true, true),
            settle_to(Settle::Done, false, false)
        );
        // First seen normal once its time is up.
        assert_eq!(
            settle_step(Settle::Landing, None, stepped, target, true, true),
            settle_to(Settle::Done, true, false)
        );
        // Two frames of its own before the one correction lands: only then is it settled.
        let (first, guessed) = (rect(-8, -8, 1032, 728), rect(-8, 0, 1028, 728));
        let own = settle_step(
            Settle::Corrected,
            Some(first),
            guessed,
            target,
            false,
            false,
        );
        assert_eq!(own, settle_to(Settle::Corrected, true, false));
        let landed = |frame| {
            settle_step(
                Settle::Corrected,
                Some(guessed),
                frame,
                target,
                false,
                false,
            )
        };
        assert_eq!(landed(stepped), settle_to(Settle::Done, true, false));
        assert_eq!(landed(target), settle_to(Settle::Done, true, false));
        // Landed in time, seen late.
        let late = settle_step(
            Settle::Corrected,
            Some(guessed),
            stepped,
            target,
            true,
            false,
        );
        assert_eq!(late, settle_to(Settle::Done, true, false));
        // Of a fixed size: where it is when its time is up.
        let fixed = rect(0, 0, 800, 600);
        assert_eq!(landed(fixed), settle_to(Settle::Corrected, true, false));
        // Snapped, moved or sized since it landed: that is no longer its Fill.
        for elsewhere in [
            rect(0, 0, 512, 720),
            rect(100, 60, 1124, 780),
            rect(0, 0, 800, 600),
        ] {
            for over in [false, true] {
                assert_eq!(
                    next(elsewhere, over),
                    settle_to(Settle::Done, false, false),
                    "{elsewhere:?} over={over}"
                );
            }
            assert!(!settle_step(Settle::Landing, None, elsewhere, target, true, true).here);
        }
    }

    #[test]
    fn filled_after_keeps_the_flag_while_the_fill_settles() {
        let work = rect(0, 0, 1024, 720);
        let guessed = rect(-8, 0, 1032, 728); // before its one correction
        let settled = rect(0, 0, 1022, 714);
        let soon = Duration::from_millis(300);
        let settling = FilledFacts {
            flag: true,
            settling: true,
            age: soon,
            maximized: false,
            minimized: false,
            gone: false,
            frame: Some(guessed),
            target: Some(work),
            settled: Some(guessed),
            full_screen: false,
        };
        let settled_at = |frame| FilledFacts {
            settling: false,
            frame: Some(frame),
            settled: Some(settled),
            ..settling
        };
        // Settling: maximized still (the Fill on its way), or off target before its correction.
        assert!(filled_after(FilledFacts {
            maximized: true,
            frame: Some(rect(-8, -8, 1032, 728)),
            ..settling
        }));
        assert!(filled_after(settling));
        assert!(filled_after(FilledFacts {
            settled: None,
            ..settling
        }));
        // Settled: kept at the target or where it settled, or with the frame unknown.
        assert!(filled_after(settled_at(settled)));
        assert!(filled_after(settled_at(work)));
        assert!(filled_after(FilledFacts {
            frame: None,
            ..settled_at(work)
        }));
        // Settled: elsewhere, or maximized, it is no longer filled.
        assert!(!filled_after(settled_at(guessed)));
        assert!(!filled_after(settled_at(rect(200, 100, 1000, 700))));
        assert!(!filled_after(FilledFacts {
            maximized: true,
            ..settled_at(settled)
        }));
        // Past the clock cap it has settled, whatever the state says: off target, cleared.
        let late = FilledFacts {
            age: SETTLE_CAP,
            settled: None,
            ..settling
        };
        assert!(!filled_after(late));
        assert!(!filled_after(FilledFacts {
            maximized: true,
            ..late
        }));
        assert!(filled_after(FilledFacts {
            frame: Some(work),
            ..late
        }));
        // A correction never seen by the cap: where it was corrected from is where it settled.
        assert!(filled_after(FilledFacts {
            settled: Some(guessed),
            ..late
        }));
        // Minimized or gone, even while settling: cleared.
        assert!(!filled_after(FilledFacts {
            minimized: true,
            ..settling
        }));
        assert!(!filled_after(FilledFacts {
            gone: true,
            ..settling
        }));
        // Never set, or no Fill to be filled by: not filled.
        assert!(!filled_after(FilledFacts {
            flag: false,
            ..settling
        }));
        assert!(!filled_after(FilledFacts {
            target: None,
            ..settled_at(work)
        }));
        // Full screen at its Fill's frame (a screen with no taskbar), settled or not: not filled.
        assert!(!filled_after(FilledFacts {
            full_screen: true,
            ..settled_at(work)
        }));
        assert!(!filled_after(FilledFacts {
            full_screen: true,
            ..settling
        }));
    }

    #[test]
    fn a_cloak_never_answered_is_looked_for_after_its_window_is_shown() {
        let now = Instant::now();
        let mut late = LateCloaks::default();
        assert!(!late.shown(1, now), "its cloak was answered");
        late.unanswered(1);
        late.unanswered(2);
        // Hidden still, or for all wingspan knows: nothing to look at, and no end to it.
        assert!(!late.waits());
        assert!(late.look(now + 2 * LATE_FOR, |_| true).is_empty());
        assert_eq!(late.windows().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(late.unshown().collect::<Vec<_>>(), [1, 2]);
        let shown = now + 2 * LATE_FOR;
        assert!(late.shown(1, shown) && late.waits());
        assert_eq!(late.unshown().collect::<Vec<_>>(), [2]);
        assert!(late.look(shown + LATE_FOR / 2, |_| false).is_empty());
        // The old cloak lands: shown again, which does not start its time anew.
        assert_eq!(late.look(shown + LATE_FOR / 2, |_| true), [1]);
        assert!(late.shown(1, shown + LATE_FOR / 2));
        // One last look when its time is over.
        assert_eq!(late.look(shown + LATE_FOR, |_| true), [1]);
        assert_eq!(late.windows().collect::<Vec<_>>(), [2]);
        assert!(!late.waits());
        // Another cloak unanswered: from the start.
        late.shown(2, shown);
        late.unanswered(2);
        assert!(!late.waits());
        late.gone(2);
        assert_eq!(late.windows().count(), 0);
    }

    #[test]
    fn a_doubt_lasts_till_explorer_has_answered_for_a_while() {
        let asked = Instant::now();
        let mut since = asked;
        // Explorer hangs for longer than that: an old show is still to come.
        for later in [LATE_FOR / 2, LATE_FOR, 3 * LATE_FOR] {
            since = doubt_since(since, asked + later, true).expect("still in doubt");
        }
        let answers = asked + 3 * LATE_FOR;
        assert_eq!(
            doubt_since(since, answers + LATE_FOR / 2, false),
            Some(answers)
        );
        assert_eq!(doubt_since(since, answers + LATE_FOR, false), None);
    }

    #[test]
    fn a_window_moved_unseen_goes_back_to_where_windows_has_it() {
        let work = rect(0, 0, 1920, 1032);
        let border = 7;
        // What a Fill remembers of a window last seen at `frame`, Windows then holding `seen` for it, now `held`.
        let back = |frame, seen, held| {
            let before = frame_before(Some(frame), seen, held);
            back_to(before, held, standard_frame(held, border), work, false)
        };
        let (opened, moved) = (rect(93, 100, 907, 707), rect(-1000, 100, -346, 527));
        let opened_frame = standard_frame(opened, border);
        // Seen where it is: that frame.
        assert_eq!(
            back(opened_frame, Some(opened), opened),
            Some(Back::Frame(opened_frame))
        );
        // Moved to the other screen and filled before a look.
        assert_eq!(
            back(opened_frame, Some(opened), moved),
            Some(Back::Placement(moved))
        );
        // Snapped to the left half: Windows still holds the place from before the snap.
        let half = rect(0, 0, 960, 1032);
        assert_eq!(back(half, Some(opened), opened), Some(Back::Frame(half)));
        // Snapped, then moved unseen.
        assert_eq!(
            back(half, Some(opened), moved),
            Some(Back::Placement(moved))
        );
        // Rounded otherwise (a window with a scaling of its own), or never read: not moved.
        let rounded = rect(94, 100, 908, 707);
        assert_eq!(back(half, Some(opened), rounded), Some(Back::Frame(half)));
        assert_eq!(back(half, None, moved), Some(Back::Frame(half)));
        // Seen filled, dragged off and maximized unseen: it has a new place to come back to.
        let filled = window_for(work, None, border);
        let before = frame_before(Some(work), Some(filled), moved);
        let fresh = back_to(before, moved, standard_frame(moved, border), work, false);
        assert_eq!(
            fill_plan(false, before, work, fresh, None),
            Plan::Fill(work, Some(Back::Placement(moved)))
        );
    }

    #[test]
    fn back_to_its_normal_place_when_opened_or_dragged() {
        let work = rect(0, 0, 1024, 720);
        let frame = rect(360, 0, 986, 413); // at the drop point, or snapped
        let normal = rect(153, 120, 793, 540); // workspace coordinates, from before the drag
        let normal_frame = rect(160, 120, 786, 533);
        let placement = Back::Placement(normal);
        // A double-click: its frame, which a snapped window's placement is not.
        assert_eq!(
            back_to(Some(frame), normal, normal_frame, work, false),
            Some(Back::Frame(frame))
        );
        // Dragged to the top, or opened maximized (no frame seen): its normal place, verbatim.
        assert_eq!(
            back_to(Some(frame), normal, normal_frame, work, true),
            Some(placement)
        );
        assert_eq!(
            back_to(None, normal, normal_frame, work, true),
            Some(placement)
        );
        assert_eq!(
            back_to(None, normal, normal_frame, work, false),
            Some(placement)
        );
        // A filled window's own place is the work area: nothing new to come back to.
        let filled = rect(-8, 0, 1032, 728);
        let filled_frame = rect(0, 0, 1024, 720);
        assert_eq!(back_to(Some(frame), filled, filled_frame, work, true), None);
        assert_eq!(back_to(None, filled, filled_frame, work, false), None);
    }

    #[test]
    fn window_for_measures_borders_at_one_place() {
        let target = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 720,
        };
        let window = Bounds {
            left: 160,
            top: 120,
            right: 800,
            bottom: 540,
        };
        let frame = Bounds {
            left: 167,
            top: 120,
            right: 793,
            bottom: 533,
        };
        let exact = Bounds {
            left: -7,
            top: 0,
            right: 1031,
            bottom: 727,
        };
        assert_eq!(window_for(target, Some((window, frame)), 8), exact);
        // Dragged: its normal place is from before the drag, its frame from after.
        let dragged = Bounds {
            left: frame.left - 214,
            top: frame.top - 137,
            right: frame.right - 214,
            bottom: frame.bottom - 137,
        };
        let standard = Bounds {
            left: -8,
            top: 0,
            right: 1032,
            bottom: 728,
        };
        assert_eq!(window_for(target, Some((window, dragged)), 8), standard);
        assert_eq!(window_for(target, None, 8), standard);
    }

    #[test]
    fn only_the_classic_console_is_one() {
        assert!(is_console("ConsoleWindowClass"));
        // Windows Terminal is a window like any other.
        assert!(!is_console("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(!is_console("Notepad"));
    }

    #[test]
    fn told_twice_only_out_of_maximized_or_minimized() {
        for (was_normal, to_normal, want) in [
            (false, true, true),
            // Win+Down's put-back, a show-all's maximize: nothing of the app's own to come back.
            (true, true, false),
            (true, false, false),
            (false, false, false),
        ] {
            assert_eq!(
                told_twice(was_normal, to_normal),
                want,
                "{was_normal} {to_normal}"
            );
        }
    }

    #[test]
    fn border_from_maximized_as_windows_draws_it() {
        let monitor = rect(0, 0, 1024, 768);
        let window = rect(-8, -8, 1032, 728);
        let border = |frame, client| border_from_maximized(window, frame, client, monitor);
        // A standard frame, Notepad's, and two the app draws itself.
        assert_eq!(border(rect(0, 0, 1024, 720), (1024, 697)), Some(7));
        assert_eq!(border(rect(0, 0, 1024, 722), (1028, 730)), Some(5));
        assert_eq!(border(rect(0, 0, 1024, 728), (1024, 728)), Some(0));
        assert_eq!(border(rect(0, 0, 1024, 728), (1040, 736)), Some(0));
        // At 125 %.
        let window = rect(-9, -9, 1033, 717);
        let frame = rect(0, 0, 1024, 708);
        assert_eq!(
            border_from_maximized(window, frame, (1024, 679), monitor),
            Some(8)
        );
        // Without a caption, or without a taskbar there: the frame ends at the screen's edge, whatever the border.
        let window = rect(-7, -7, 1031, 775);
        let maximized = |client| border_from_maximized(window, monitor, client, monitor);
        assert_eq!(maximized((1024, 768)), None);
        assert_eq!(maximized((1038, 782)), Some(0));
        // A frame from another moment.
        let window = rect(100, 100, 500, 400);
        let frame = rect(0, 0, 1024, 720);
        assert_eq!(
            border_from_maximized(window, frame, (386, 270), monitor),
            None
        );
    }

    #[test]
    fn window_for_edge_cases() {
        let target = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 728,
        };
        let at = |left, top, right, bottom| Bounds {
            left,
            top,
            right,
            bottom,
        };
        // No border: a standard frame is the target itself; a measure with no border is exact.
        assert_eq!(window_for(target, None, 0), target);
        let same = at(100, 100, 500, 400);
        assert_eq!(window_for(target, Some((same, same)), 0), target);
        // A window whose frame is its rect has no border: exact, whatever `border` says.
        let window = at(100, 100, 500, 400);
        assert_eq!(window_for(target, Some((window, window)), 8), target);
        // A negative edge (the frame outside the window on the left) is no border.
        let outside_left = at(95, 100, 492, 392);
        let standard = at(-8, 0, 1032, 736);
        assert_eq!(
            window_for(target, Some((window, outside_left)), 8),
            standard
        );
        // A frame outside its rect on every side is no border.
        let outside = at(90, 90, 510, 410);
        assert_eq!(window_for(target, Some((window, outside)), 8), standard);
        // More than twice the border on one edge is no border.
        let wide = at(120, 100, 492, 392);
        assert_eq!(window_for(target, Some((window, wide)), 8), standard);
    }

    #[test]
    fn standard_frame_undoes_window_for() {
        let window = Bounds {
            left: 160,
            top: 120,
            right: 800,
            bottom: 540,
        };
        let frame = Bounds {
            left: 168,
            top: 120,
            right: 792,
            bottom: 532,
        };
        assert_eq!(standard_frame(window, 8), frame);
        assert_eq!(window_for(frame, None, 8), window);
    }

    #[test]
    fn a_look_asked_for_later_puts_off_no_other() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut looks = Looks::default();
        assert_eq!(looks.next(), None);
        looks.ask(at(1050));
        looks.ask(at(1600));
        looks.ask(at(1050));
        assert_eq!(looks.next(), Some(at(1050)));
        looks.done(at(1051));
        assert_eq!(looks.next(), Some(at(1600)));
        looks.ask(at(1200));
        assert_eq!(looks.next(), Some(at(1200)));
        looks.done(at(1600));
        assert_eq!(looks.next(), None);
    }

    #[test]
    fn within_a_pixel_on_every_edge() {
        let work = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 728,
        };
        let off = |left, top, right, bottom| Bounds {
            left,
            top,
            right,
            bottom,
        };
        assert!(within_a_pixel(work, work));
        assert!(within_a_pixel(off(-1, 1, 1023, 729), work));
        assert!(!within_a_pixel(off(0, 0, 1024, 730), work));
        assert!(!within_a_pixel(off(-2, 0, 1024, 728), work));
    }

    #[test]
    fn fill_target_uses_window_monitor() {
        // Second monitor right of the first, taskbar only on the first.
        let work2 = Bounds {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1080,
        };
        let before = Bounds {
            left: 2000,
            top: 50,
            right: 2600,
            bottom: 600,
        };
        assert_eq!(
            fill_plan(false, Some(before), work2, None, None),
            Plan::Fill(work2, None)
        );
    }

    #[test]
    fn on_one_scale_keeps_a_border_over_the_next_screen() {
        // 1920x1080 at 150 % left of the primary, as a window that is not DPI-aware sees it.
        let (ours, its) = (rect(-1920, 0, 0, 1080), rect(-1920, 0, -640, 720));
        assert_eq!(
            on_one_scale(rect(-1932, 0, 12, 1020), ours, its),
            rect(-1928, 0, -632, 680)
        );
        // The same scale: the same rect.
        assert_eq!(
            on_one_scale(rect(-1931, 0, 11, 1019), ours, ours),
            rect(-1931, 0, 11, 1019)
        );
        // Read off the VM: where Windows says such a window is, and its own place for that.
        assert_eq!(
            on_one_scale(rect(-840, 67, -506, 318), its, ours),
            rect(-300, 101, 201, 478)
        );
        assert_eq!(
            on_one_scale(rect(-300, 101, 201, 478), ours, its),
            rect(-840, 67, -506, 318)
        );
        // 2560x1440 at 225 %: a place read in our pixels is its own again exactly.
        let (ours, its) = (rect(-2560, 0, 0, 1440), rect(-2560, 0, -1422, 640));
        for at in 0..100 {
            let own = rect(-2500 + at, 80 + at, -2000 + 2 * at, 457);
            assert_eq!(on_one_scale(on_one_scale(own, its, ours), ours, its), own);
        }
    }

    #[test]
    fn frame_to_window_adds_invisible_borders() {
        let window = Bounds {
            left: 93,
            top: 100,
            right: 1007,
            bottom: 707,
        };
        let frame = Bounds {
            left: 100,
            top: 100,
            right: 1000,
            bottom: 700,
        };
        let target = Bounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        assert_eq!(
            frame_to_window(target, window, frame),
            Bounds {
                left: -7,
                top: 0,
                right: 1927,
                bottom: 1039
            }
        );
    }

    #[test]
    fn tracked_window_stays_put_while() {
        for f in [
            TRACKED, // still covering its monitor
            Facts {
                minimized: true,
                covering: false,
                ..TRACKED
            }, // rule 4
            Facts {
                fullscreen: true,
                maximized: true,
                ..TRACKED
            }, // rule 5, even when Windows also says maximized
            Facts {
                maximized: true,
                just_entered: true,
                foreground: false,
                ..TRACKED
            }, // the app fights the enter
            Facts {
                maximized: true,
                was_maximized: true,
                ..TRACKED
            }, // seen maximized already: the app's own maximize after the enter, still there
            Facts {
                covering: false,
                just_entered: true,
                landing: true,
                ..TRACKED
            }, // the cover has not landed yet
        ] {
            assert_eq!(decide(f), Action::Nothing, "{f:?}");
        }
    }

    #[test]
    fn maximize_or_close_leaves() {
        for f in [
            Facts {
                maximized: true,
                ..TRACKED
            }, // the maximize toggles back
            Facts {
                gone: true,
                ..TRACKED
            }, // closed
            Facts {
                maximized: true,
                enabled: false,
                ..TRACKED
            }, // paused after tracking
            Facts {
                maximized: true,
                excluded: true,
                ..TRACKED
            }, // excluded after tracking
            Facts {
                maximized: true,
                foreground: false,
                ..TRACKED
            }, // maximized from the background
            Facts {
                maximized: true,
                trigger: Trigger::Fill,
                ..TRACKED
            }, // a title double-click on it is a maximize too
            Facts {
                gone: true,
                minimized: true,
                ..TRACKED
            }, // closed while minimized
            Facts {
                gone: true,
                fullscreen: true,
                ..TRACKED
            }, // closed while fullscreen
            Facts {
                gone: true,
                covering: false,
                moved_screen: true,
                ..TRACKED
            }, // closed beats moved
        ] {
            assert_eq!(decide(f), Action::Leave, "{f:?}");
        }
    }

    #[test]
    fn window_off_its_monitor_is_forgotten() {
        for f in [
            Facts {
                covering: false,
                ..TRACKED
            }, // shrunk or dragged
            Facts {
                moved_screen: true,
                ..TRACKED
            }, // on another screen, even covering it
            Facts {
                moved_screen: true,
                covering: false,
                just_entered: true,
                landing: true,
                ..TRACKED
            },
            Facts {
                moved_screen: true,
                fullscreen: true,
                ..TRACKED
            }, // captionless (F11, video), filling the other screen
            Facts {
                covering: false,
                just_entered: true,
                ..TRACKED
            }, // it covered, then its app moved it
            Facts {
                covering: false,
                enabled: false,
                ..TRACKED
            }, // paused
        ] {
            assert_eq!(decide(f), Action::Forget, "{f:?}");
        }
    }

    #[test]
    fn was_maximized_follows_the_window_while_it_is_plain() {
        for before in [false, true] {
            assert!(was_maximized_after(before, true, false, false, false));
            assert!(!was_maximized_after(before, false, false, false, false));
        }
    }

    #[test]
    fn was_maximized_is_kept_while_minimized() {
        for before in [false, true] {
            for maximized in [false, true] {
                for fullscreen in [false, true] {
                    assert_eq!(
                        was_maximized_after(before, maximized, true, fullscreen, false),
                        before,
                        "{before} {maximized} {fullscreen}"
                    );
                }
            }
        }
    }

    #[test]
    fn was_maximized_is_kept_or_set_while_fullscreen() {
        // Fullscreen, no longer maximized (a browser after F11): still the maximized window it was.
        assert!(was_maximized_after(true, false, false, true, false));
        assert!(!was_maximized_after(false, false, false, true, false));
        assert!(was_maximized_after(false, true, false, true, false));
        assert!(was_maximized_after(true, true, false, true, false));
    }

    const MONITOR: Bounds = Bounds {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 768,
    };

    #[test]
    fn a_window_carried_to_a_smaller_screen_is_cut_to_it() {
        let old = rect(0, 0, 1920, 1040);
        let new = rect(-1024, 40, 0, 720);
        // Smaller: its size kept, moved by the offset, or in from the edge.
        let small = rect(100, 50, 500, 350);
        assert_eq!(carried(small, old, new, true), rect(-924, 90, -524, 390));
        let far = rect(1500, 700, 1900, 1000);
        assert_eq!(carried(far, old, new, true), rect(-400, 420, 0, 720));
        // Larger in one direction, in both, or exactly the size.
        let wide = rect(100, 50, 1300, 350);
        assert_eq!(carried(wide, old, new, true), rect(-1024, 90, 0, 390));
        assert_eq!(carried(old, old, new, true), new);
        assert_eq!(carried(new, new, new, true), new);
        // A window the user can't resize keeps its size, its top-left on the screen.
        assert_eq!(carried(wide, old, new, false), rect(-1024, 90, 176, 390));
    }

    #[test]
    fn mission_control_starts_no_taskbar_reveal() {
        assert!(!bottom_edge_counts(true, false, true));
        // One already up ends the normal way: the pointer leaves the row.
        assert!(bottom_edge_counts(true, true, true));
        assert!(!bottom_edge_counts(false, true, true));
        assert!(bottom_edge_counts(true, false, false));
        assert!(bottom_edge_counts(true, true, false));
        assert!(!bottom_edge_counts(false, false, false));
    }

    #[test]
    fn workspace_offset_is_the_screens_own_bars() {
        let primary = rect(0, 0, 1024, 720);
        // A bar at the primary's top, then at its left.
        assert_eq!(workspace_offset(primary, rect(0, 100, 1024, 720)), (0, 100));
        assert_eq!(workspace_offset(primary, rect(100, 0, 1024, 720)), (100, 0));
        // A taskbar at the bottom moves nothing.
        assert_eq!(workspace_offset(primary, rect(0, 0, 1024, 672)), (0, 0));
        // A secondary without a bar adds nothing, whatever the primary has.
        let right = rect(1024, 0, 2944, 1080);
        assert_eq!(workspace_offset(right, right), (0, 0));
        // A secondary left of the primary, at negative x: without a bar, then with one at its top.
        let left = rect(-1024, 0, 0, 720);
        assert_eq!(workspace_offset(left, left), (0, 0));
        assert_eq!(workspace_offset(left, rect(-1024, 40, 0, 720)), (0, 40));
        assert_eq!(workspace_offset(left, rect(-974, 0, 0, 720)), (50, 0));
    }

    #[test]
    fn a_video_a_game_or_a_slide_show_takes_a_space_an_overlay_does_not() {
        let opened = Covering {
            button: true,
            ..Covering::default()
        };
        assert!(takes_space(opened), "a game or a slide show");
        let turned = Covering {
            turned: true,
            ..Covering::default()
        };
        assert!(takes_space(turned), "a browser's video or F11");
        // File Explorer's F11, and an app that draws its own window.
        assert!(takes_space(Covering {
            shell: true,
            see_through: true,
            ..turned
        }));
        for overlay in [
            Covering::default(),
            Covering {
                see_through: true,
                ..opened
            },
            Covering {
                shell: true,
                ..opened
            },
            Covering {
                click_through: true,
                ..opened
            },
            Covering {
                click_through: true,
                ..turned
            },
        ] {
            assert!(!takes_space(overlay), "{overlay:?}");
        }
        assert!(is_shell_cover("Bubbles.SCR") && is_shell_cover("SnippingTool.exe"));
        assert!(!is_shell_cover("chrome.exe") && !is_shell_cover(""));
    }

    #[test]
    fn chromes_full_screen_a_pixel_short_behind_another_window_still_counts() {
        let monitor = rect(0, 0, 2560, 1440);
        let short = rect(0, 0, 2560, 1439);
        assert!(!is_fullscreen(short, monitor, false), "never enters so");
        assert!(still_fullscreen(short, monitor, false));
        assert!(still_fullscreen(monitor, monitor, false));
        assert!(!still_fullscreen(short, monitor, true), "filled, F11 off");
        assert!(!still_fullscreen(rect(0, 0, 2560, 1392), monitor, false));
    }

    #[test]
    fn a_windows_own_full_screen_has_a_space_while_it_lasts() {
        let covers = OwnFacts {
            listed: true,
            covers: true,
            foreground: true,
            ..OwnFacts::default()
        };
        let seen = |ms, over| Some((Duration::from_millis(ms), over));
        assert_eq!(own_step(covers), OwnStep::Wait);
        let early = OwnFacts {
            seen: seen(499, false),
            ..covers
        };
        assert_eq!(own_step(early), OwnStep::Nothing);
        let due = OwnFacts {
            seen: seen(500, false),
            ..covers
        };
        assert_eq!(own_step(due), OwnStep::Enter);
        // Behind another window: once it comes in front.
        let behind = OwnFacts {
            foreground: false,
            ..due
        };
        assert_eq!(own_step(behind), OwnStep::Nothing);
        // For a moment only: the next time starts anew.
        let ended = OwnFacts {
            covers: false,
            ..early
        };
        assert_eq!(own_step(ended), OwnStep::Drop);
        let closed = OwnFacts {
            gone: true,
            ..early
        };
        assert_eq!(own_step(closed), OwnStep::Drop);

        let tracked = OwnFacts {
            tracked: true,
            seen: seen(5000, true),
            ..covers
        };
        assert_eq!(own_step(tracked), OwnStep::Nothing);
        let minimized = OwnFacts {
            minimized: true,
            covers: false,
            ..tracked
        };
        assert_eq!(own_step(minimized), OwnStep::Nothing, "its space stays");
        for over in [
            OwnFacts {
                covers: false,
                ..tracked
            },
            OwnFacts {
                moved_screen: true,
                ..tracked
            },
            OwnFacts {
                gone: true,
                ..tracked
            },
            OwnFacts {
                gone: true,
                ..minimized
            },
        ] {
            assert_eq!(own_step(over), OwnStep::Leave, "{over:?}");
        }
        // Still so after show-all or an exit in Mission Control: not again, till it is on another screen.
        let left = OwnFacts {
            tracked: false,
            ..tracked
        };
        assert_eq!(own_step(left), OwnStep::Nothing);
        let elsewhere = OwnFacts {
            moved_screen: true,
            ..left
        };
        assert_eq!(own_step(elsewhere), OwnStep::Wait);
    }

    #[test]
    fn a_window_on_no_space_and_one_not_covering_get_none() {
        assert_eq!(own_step(OwnFacts::default()), OwnStep::Nothing);
        let unlisted = OwnFacts {
            covers: true,
            foreground: true,
            ..OwnFacts::default()
        };
        assert_eq!(own_step(unlisted), OwnStep::Nothing);
        let iconic = OwnFacts {
            listed: true,
            minimized: true,
            seen: Some((Duration::ZERO, false)),
            ..OwnFacts::default()
        };
        assert_eq!(own_step(iconic), OwnStep::Nothing, "still to come back");
    }

    #[test]
    fn exactly_the_monitor_without_a_title_bar_is_fullscreen() {
        // A borderless video window, or a browser after F11 (zoomed or not).
        assert!(is_fullscreen(MONITOR, MONITOR, false));
        // On a second monitor.
        let right = Bounds {
            left: 1024,
            top: 0,
            right: 2944,
            bottom: 1080,
        };
        assert!(is_fullscreen(right, right, false));
    }

    #[test]
    fn a_window_with_a_title_bar_is_never_fullscreen() {
        // A restored window filling a taskbar-less monitor: just a big window.
        assert!(!is_fullscreen(MONITOR, MONITOR, true));
        // A maximized one there: the frame reaches past every edge.
        let frame = Bounds {
            left: -8,
            top: -8,
            right: 1032,
            bottom: 776,
        };
        assert!(!is_fullscreen(frame, MONITOR, true));
    }

    #[test]
    fn more_than_the_monitor_is_not_fullscreen() {
        // Captionless, maximized with a sizing frame, taskbar hidden: past the edges, so maximized.
        let frame = Bounds {
            left: -8,
            top: -8,
            right: 1032,
            bottom: 776,
        };
        assert!(!is_fullscreen(frame, MONITOR, false));
    }

    #[test]
    fn a_window_short_of_any_edge_is_not_fullscreen() {
        let edges: [fn(&mut Bounds); 4] = [
            |b| b.left += 1,
            |b| b.top += 1,
            |b| b.right -= 1,
            |b| b.bottom -= 1,
        ];
        for shrink in edges {
            let mut window = MONITOR;
            shrink(&mut window);
            assert!(!is_fullscreen(window, MONITOR, false), "{window:?}");
        }
        // A captionless maximized window above the taskbar: the work area.
        let work_area = Bounds {
            bottom: 720,
            ..MONITOR
        };
        assert!(!is_fullscreen(work_area, MONITOR, false));
    }

    #[test]
    fn without_a_taskbar_a_given_up_title_bar_tells_full_screen_from_a_maximize() {
        // (maximized, no taskbar, it had a title bar)
        assert!(plain_maximize(true, true, false)); // it never had one: its maximize button
        assert!(!plain_maximize(true, true, true)); // given up: F11
        assert!(!plain_maximize(true, false, false)); // a taskbar: its size tells
        assert!(!plain_maximize(false, true, false)); // sized over the screen: full screen
    }

    #[test]
    fn a_title_bar_dropped_from_a_fill_while_opening_was_never_one() {
        // (before, now, opening, filled, maximized)
        assert!(captioned_after(false, true, true, true, false)); // back again: F11 is over
        assert!(captioned_after(true, false, false, true, false)); // F11, a video
        assert!(!captioned_after(true, false, true, true, false)); // its app draws its own from now on
        assert!(captioned_after(true, false, true, false, true)); // told to start full screen, by maximizing
        assert!(captioned_after(true, false, true, false, false)); // seen just before that maximize
        assert!(captioned_after(true, false, true, true, true)); // the same from its Fill
        assert!(!captioned_after(false, false, false, false, false));
    }

    #[test]
    fn full_screen_by_maximizing_while_opening_is_not_filled_without_a_taskbar() {
        let captioned = captioned_after(true, false, true, false, true);
        let facts = Facts {
            fullscreen: !plain_maximize(true, true, captioned),
            opening: true,
            ..MAXIMIZE
        };
        assert_eq!(decide(facts), Action::Nothing);
    }

    #[test]
    fn a_captionless_app_leaves_beside_a_taskbar_even_if_seen_before_it_moved() {
        // Maximized by Windows' word, still exactly on wingspan's cover: it looks full screen.
        let at_cover = Facts {
            fullscreen: true,
            maximized: true,
            ..TRACKED
        };
        assert_eq!(decide(at_cover), Action::Nothing);
        let was_maximized = was_maximized_after(false, true, false, true, true);
        let moved = Facts {
            was_maximized,
            maximized: true,
            ..TRACKED
        };
        assert_eq!(decide(moved), Action::Leave);
    }

    #[test]
    fn a_window_filled_to_a_taskbar_less_monitor_is_not_fullscreen() {
        let m = Some(MONITOR);
        let off = Some(Bounds { left: 2, ..MONITOR });
        // (fullscreen by its look, flag, a caption as it was filled, frame, target, settled)
        assert!(!seen_fullscreen(false, true, false, m, m, None));
        assert!(seen_fullscreen(true, false, false, m, m, None)); // never filled: its look counts
        assert!(!seen_fullscreen(true, true, false, m, m, None)); // where its Fill put it
        let a_pixel_off = Some(Bounds {
            right: 1023,
            ..MONITOR
        });
        assert!(!seen_fullscreen(true, true, false, m, a_pixel_off, None));
        assert!(!seen_fullscreen(true, true, false, m, off, m)); // where its Fill settled
        assert!(seen_fullscreen(true, true, false, m, off, None)); // elsewhere: the app's own
        assert!(seen_fullscreen(true, true, false, None, m, None)); // DWM silent: cannot tell
        assert!(seen_fullscreen(true, true, false, m, None, None)); // no Fill to be filled by
        // It had a title bar as it was filled and has none now: its app's video or F11, on the same rectangle.
        assert!(seen_fullscreen(true, true, true, m, m, None));
        assert!(!seen_fullscreen(false, true, true, m, m, None)); // still has it: filled
    }

    #[test]
    fn a_new_window_is_left_alone_for_a_second() {
        let ms = Duration::from_millis;
        assert_eq!(OPEN_GRACE, ms(1000));
        assert!(opening(ms(0)));
        assert!(opening(ms(999)));
        assert!(!opening(ms(1000)));
        assert!(!opening(ms(60_000)));
    }

    #[test]
    fn focus_is_asked_for_only_right_after_the_switch() {
        let ms = Duration::from_millis;
        assert!(may_request_focus(0, ms(0)));
        assert!(may_request_focus(2, ms(59)));
        assert!(
            !may_request_focus(0, ms(60)),
            "too late, even for a first request"
        );
        assert!(!may_request_focus(0, ms(500)));
        assert!(!may_request_focus(3, ms(0)), "three requests are the most");
        assert_eq!(FOCUS_REQUESTS, 3);
        assert_eq!(FOCUS_BUDGET, ms(60));
    }

    #[test]
    fn unlock_is_sent_before_the_first_set_foreground_window() {
        assert_eq!(ask_steps(0), [FocusStep::Unlock, FocusStep::Ask], "first");
        for asked in 1..FOCUS_REQUESTS {
            assert_eq!(
                ask_steps(asked),
                [FocusStep::Unlock, FocusStep::Ask],
                "retry {asked}"
            );
        }
    }

    #[test]
    fn only_windows_no_live_overview_owns_are_left_over() {
        // A closing overview's windows are still its own; the one nobody owns goes.
        assert_eq!(leftovers(&[0x10, 0x20, 0x30], &[0x20, 0x30]), vec![0x10]);
        assert_eq!(leftovers(&[0x10, 0x20], &[]), vec![0x10, 0x20]);
        assert!(leftovers(&[], &[0x20]).is_empty());
        assert!(leftovers(&[0x20], &[0x20, 0x30]).is_empty());
    }

    #[test]
    fn the_overview_takes_the_foreground_only_where_the_hook_is_blind() {
        assert_eq!(overview_keys(true, false, None), OverviewKeys::Route);
        assert_eq!(
            overview_keys(false, false, None),
            OverviewKeys::Focus("no-hook")
        );
        assert_eq!(
            overview_keys(true, false, Some(Above::Elevated)),
            OverviewKeys::Focus("elevated")
        );
        assert_eq!(
            overview_keys(true, false, Some(Above::Denied)),
            OverviewKeys::Focus("denied")
        );
        assert_eq!(
            overview_keys(false, false, Some(Above::Elevated)),
            OverviewKeys::Focus("no-hook")
        );
        // wingspan's own window in front (its first-run question): the hook is blind, so Enter must not answer it.
        assert_eq!(overview_keys(true, true, None), OverviewKeys::Focus("own"));
        assert_eq!(
            overview_keys(false, true, None),
            OverviewKeys::Focus("no-hook")
        );
    }

    #[test]
    fn overview_asks_for_the_foreground_while_nobody_else_took_it() {
        assert!(
            may_ask_foreground(0, 5, 7),
            "the first ask, whoever is in front"
        );
        assert!(may_ask_foreground(1, 7, 7));
        assert!(may_ask_foreground(2, 7, 7));
        assert!(!may_ask_foreground(3, 7, 7), "three asks are the most");
        assert!(
            !may_ask_foreground(1, 9, 7),
            "the user went elsewhere: never taken back"
        );
        assert!(!may_ask_foreground(1, 0, 7));
    }

    #[test]
    fn overview_lost_the_foreground_only_to_another_window() {
        let lost = |ours, had, front, before: isize, input| {
            let (mut before, mut pending) = (before, false);
            lost_foreground(ours, had, front, &mut before, &mut pending, input)
        };
        // Had it: any other window in front loses it.
        assert!(lost(false, true, 9, 7, false));
        assert!(lost(false, true, 7, 7, false));
        assert!(!lost(true, true, 3, 7, true), "ours in front");
        assert!(!lost(false, true, 0, 7, true), "nothing in front");
        // Never had it: only a move away from the window at open, with input since the last look.
        assert!(lost(false, false, 9, 7, true));
        assert!(
            !lost(false, false, 9, 7, false),
            "a late activation with no input"
        );
        assert!(
            !lost(false, false, 7, 7, true),
            "the window at open still in front"
        );
        assert!(!lost(false, false, 0, 7, true));
    }

    #[test]
    fn a_late_activation_without_input_becomes_the_new_window_at_open() {
        let (mut before, mut pending) = (7, false);
        // An app comes forward by itself: no close, and it is the window to leave from now on.
        assert!(!lost_foreground(
            false,
            false,
            9,
            &mut before,
            &mut pending,
            false
        ));
        assert_eq!(before, 9);
        // Input later, with that app still in front (a mouse move): still open.
        assert!(!lost_foreground(
            false,
            false,
            9,
            &mut before,
            &mut pending,
            true
        ));
        assert_eq!(before, 9);
        // Then Alt+Tab to another window, with input: closed.
        assert!(lost_foreground(
            false,
            false,
            4,
            &mut before,
            &mut pending,
            true
        ));
        // Had it: never moved, whatever came.
        let (mut before, mut pending) = (7, false);
        assert!(lost_foreground(
            false,
            true,
            9,
            &mut before,
            &mut pending,
            false
        ));
        assert_eq!(before, 7);
    }

    #[test]
    fn input_one_look_before_the_switch_still_closes() {
        let (mut before, mut pending) = (7, false);
        let mut look =
            |front, input| lost_foreground(false, false, front, &mut before, &mut pending, input);
        // A click while the window at open is still in front, the switch shows at the next look with no new input.
        assert!(!look(7, true));
        assert!(look(9, false));
        // Nothing in front between the two (mid-switch) does not use the input up.
        let (mut before, mut pending) = (7, false);
        let mut look =
            |front, input| lost_foreground(false, false, front, &mut before, &mut pending, input);
        assert!(!look(0, true));
        assert!(look(9, false));
        // Input two looks before a move is old: the move becomes the new window at open.
        let (mut before, mut pending) = (7, false);
        assert!(!lost_foreground(
            false,
            false,
            7,
            &mut before,
            &mut pending,
            true
        ));
        assert!(!lost_foreground(
            false,
            false,
            7,
            &mut before,
            &mut pending,
            false
        ));
        assert!(!lost_foreground(
            false,
            false,
            9,
            &mut before,
            &mut pending,
            false
        ));
        assert_eq!(before, 9);
    }

    #[test]
    fn a_raw_key_the_hook_never_let_through_is_missed() {
        let mut raws = 0;
        // The hook let two keys through, then their raw keys came.
        assert!(!raw_key_missed(&mut raws, 2));
        assert!(!raw_key_missed(&mut raws, 2));
        // A third raw key with no third pass: missed once, and counting starts again.
        assert!(raw_key_missed(&mut raws, 2));
        assert_eq!(raws, 2);
        assert!(!raw_key_missed(&mut raws, 3));
        // Across the counters' wrap.
        let mut raws = u32::MAX;
        assert!(!raw_key_missed(&mut raws, 0));
        assert!(raw_key_missed(&mut raws, 0));
    }

    #[test]
    fn a_pass_with_no_raw_key_is_forgotten_a_check_later() {
        // Two passes a later hook took, then one whose raw key is still on its way at the check.
        let (mut raws, passed) = (5, 8);
        forget_eaten(&mut raws, 7);
        assert_eq!(raws, 7);
        // Its raw key comes after the check: no miss.
        assert!(!raw_key_missed(&mut raws, passed));
        // Raw keys ahead of the last check stay.
        forget_eaten(&mut raws, 6);
        assert_eq!(raws, 8);
        let mut raws = u32::MAX;
        forget_eaten(&mut raws, 1);
        assert_eq!(raws, 1);
    }

    #[test]
    fn ticks_after_crosses_the_wrap() {
        assert!(ticks_after(101, 100));
        assert!(!ticks_after(100, 100));
        assert!(!ticks_after(99, 100));
        assert!(ticks_after(5, u32::MAX - 5), "after the wrap");
        assert!(!ticks_after(u32::MAX - 5, 5), "before the wrap");
    }

    #[test]
    fn shell_codes_say_retry_or_reconnect() {
        assert!(view_late(0x8002_802Bu32 as i32));
        assert!(!view_late(0x8001_0108u32 as i32));
        for code in [0x8001_0108u32, 0x8007_06BA, 0x8004_01FD] {
            assert!(shell_gone(code as i32), "{code:#x}");
            assert!(!view_late(code as i32), "{code:#x}");
        }
        assert!(!shell_gone(0x8002_802Bu32 as i32));
        assert!(!shell_gone(0));
        // Cancelled: nobody knows whether Explorer still does it, and the connection stays.
        for code in [0x8001_0002u32, 0x8007_071A] {
            assert!(no_answer(code as i32), "{code:#x}");
            assert!(!shell_gone(code as i32), "{code:#x}");
            assert!(!view_late(code as i32), "{code:#x}");
        }
        assert!(!no_answer(0x8002_802Bu32 as i32));
        assert!(!no_answer(0x8007_06BAu32 as i32));
    }

    #[test]
    fn a_store_frame_shows_the_app_it_hosts() {
        assert_eq!(app_process("Notepad", 7, &[]), Some(7));
        assert_eq!(app_process("Notepad", 7, &[9]), Some(7));
        assert_eq!(app_process(STORE_FRAME_CLASS, 7, &[7, 9, 7]), Some(9));
        // Not in its frame yet (or suspended): said later.
        assert_eq!(app_process(STORE_FRAME_CLASS, 7, &[7, 7]), None);
        assert_eq!(app_process(STORE_FRAME_CLASS, 7, &[]), None);
    }

    #[test]
    fn own_name_ends_with_marker() {
        let name = own_desktop_name("Notepad");
        assert!(name.starts_with("Notepad"), "{name:?}");
        assert!(name.ends_with(MARKER), "{name:?}");
    }

    #[test]
    fn own_name_is_recognised() {
        assert!(is_own_desktop_name(&own_desktop_name("x")));
    }

    #[test]
    fn plain_names_are_not_ours() {
        for name in ["", "Notepad", "Desktop 2", "wingspan"] {
            assert!(!is_own_desktop_name(name), "{name:?}");
        }
    }

    #[test]
    fn one_desktop_or_none_seen_is_never_asked_about() {
        for agreed in [false, true] {
            assert_eq!(fold_step(0, agreed), Fold::Nothing, "winvd silent");
            assert_eq!(fold_step(1, agreed), Fold::Nothing);
        }
    }

    #[test]
    fn more_desktops_are_folded_only_after_a_yes() {
        for desktops in [2, 3, 20] {
            assert_eq!(fold_step(desktops, false), Fold::Ask, "{desktops}");
            assert_eq!(fold_step(desktops, true), Fold::Go, "{desktops}");
        }
    }

    #[test]
    fn away_only_on_another_desktop_that_is_not_ours() {
        assert_eq!(away_after(1, false, Some(1), true), (1, false));
        assert_eq!(
            away_after(1, false, Some(2), true),
            (1, true),
            "another desktop"
        );
        assert_eq!(away_after(1, true, Some(1), true), (1, false), "back");
        assert_eq!(away_after(1, true, Some(2), true), (1, true));
        assert_eq!(
            away_after(1, true, Some(2), false),
            (2, false),
            "ours removed: the current one is ours"
        );
        assert_eq!(away_after(1, true, None, true), (1, true), "winvd silent");
        assert_eq!(away_after(1, false, None, false), (1, false));
    }

    #[test]
    fn explorer_starting_codes() {
        assert!(shell_starting(0x8000_4001_u32 as i32), "E_NOTIMPL");
        assert!(shell_starting(0x8001_0108_u32 as i32), "RPC_E_DISCONNECTED");
        for other in [
            0,
            0x8007_0005_u32 as i32,
            0x8002_802B_u32 as i32,
            0x8000_4005_u32 as i32,
        ] {
            assert!(!shell_starting(other), "{other:#x}");
        }
    }

    #[test]
    fn a_program_above_wingspan_is_left_alone() {
        const HIGH: u32 = 0x3000;
        const SYSTEM: u32 = 0x4000;
        for (own, other, want) in [
            (Some(MEDIUM), Some(HIGH), Some(Above::Elevated)),
            (Some(MEDIUM), Some(SYSTEM), Some(Above::Elevated)),
            (Some(HIGH), Some(SYSTEM), Some(Above::Elevated)),
            (Some(MEDIUM), None, Some(Above::Denied)),
            (Some(HIGH), None, Some(Above::Denied)),
            (None, None, Some(Above::Denied)),
            // wingspan cannot read its own level: taken as Medium.
            (None, Some(HIGH), Some(Above::Elevated)),
            (None, Some(MEDIUM), None),
        ] {
            assert_eq!(above(own, other), want, "own {own:x?} other {other:x?}");
        }
    }

    #[test]
    fn a_program_at_or_below_wingspan_is_handled() {
        const LOW: u32 = 0x1000;
        const HIGH: u32 = 0x3000;
        for (own, other) in [
            (MEDIUM, MEDIUM),
            (MEDIUM, LOW),
            (MEDIUM, 0),
            // wingspan elevated: elevated windows are windows like any other.
            (HIGH, HIGH),
            (HIGH, MEDIUM),
        ] {
            assert_eq!(
                above(Some(own), Some(other)),
                None,
                "own {own:#x} other {other:#x}"
            );
        }
    }

    #[test]
    fn elevated_is_above_medium() {
        assert!(elevated(Some(0x3000)), "High: run as administrator");
        assert!(elevated(Some(0x4000)), "System");
        assert!(!elevated(Some(MEDIUM)));
        assert!(!elevated(Some(0x1000)), "Low");
        assert!(!elevated(None));
    }

    #[test]
    fn an_update_needs_a_level_read_and_not_above_medium() {
        assert!(update_allowed(Some(MEDIUM)));
        assert!(update_allowed(Some(0x1000)), "Low");
        assert!(!update_allowed(Some(0x3000)), "High: run as administrator");
        assert!(!update_allowed(Some(0x4000)), "System");
        assert!(!update_allowed(None), "unread: refused, unlike `elevated`");
    }

    #[test]
    fn above_words_for_the_log() {
        assert_eq!(Above::Elevated.word(), "elevated");
        assert_eq!(Above::Denied.word(), "denied");
    }

    #[test]
    fn empty_app_still_marked() {
        let name = own_desktop_name("");
        assert!(name.ends_with(MARKER), "{name:?}");
        assert!(is_own_desktop_name(&name), "{name:?}");
    }

    #[test]
    fn app_label_prefers_the_description() {
        assert_eq!(
            app_label(Some(" Notepad "), Some(r"C:\Windows\notepad.exe")),
            "Notepad"
        );
    }

    #[test]
    fn app_label_falls_back_to_the_file_stem() {
        for (description, path, want) in [
            (None, r"C:\Windows\notepad.exe", "notepad"),
            (Some("  "), r"C:\Program Files\My App\my.app.exe", "my.app"),
            (None, r"C:\tools\runner", "runner"),
            (None, "/usr/bin/tool.exe", "tool"),
        ] {
            assert_eq!(app_label(description, Some(path)), want, "{path}");
        }
    }

    #[test]
    fn app_label_has_a_last_resort() {
        for path in [None, Some(""), Some(r"C:\dir\"), Some(r"C:\dir\.exe")] {
            assert_eq!(app_label(None, path), "Window", "{path:?}");
        }
    }

    #[test]
    fn invariants_hold_for_every_input() {
        for bits in 0u32..(1 << 16) {
            let b = |i: u32| bits & (1 << i) != 0;
            let f = Facts {
                enabled: b(0),
                excluded: b(1),
                tracked: b(2),
                gone: b(3),
                covering: b(4),
                was_maximized: b(5),
                maximized: b(6),
                minimized: b(7),
                fullscreen: b(8),
                foreground: b(9),
                opening: b(10),
                trigger: if b(11) {
                    Trigger::Fill
                } else {
                    Trigger::FullScreen
                },
                just_filled: b(12),
                moved_screen: b(13),
                just_entered: b(14),
                landing: b(15),
            };
            let maximize = !f.tracked
                && f.enabled
                && !f.excluded
                && f.maximized
                && !f.minimized
                && !f.fullscreen
                && !f.was_maximized
                && !f.gone;
            match decide(f) {
                Action::Enter => assert!(
                    maximize
                        && f.foreground
                        && f.trigger == Trigger::FullScreen
                        && !f.opening
                        && !f.just_filled,
                    "{f:?}"
                ),
                Action::Fill => assert!(
                    maximize
                        && ((f.opening && !f.just_filled)
                            || (f.foreground && f.trigger == Trigger::Fill)),
                    "{f:?}"
                ),
                Action::Leave => assert!(
                    f.tracked
                        && (f.gone
                            || (f.maximized
                                && !f.was_maximized
                                && !f.just_entered
                                && !f.minimized
                                && !f.fullscreen)),
                    "{f:?}"
                ),
                Action::Forget => assert!(
                    f.tracked
                        && !f.gone
                        && !f.maximized
                        && !f.minimized
                        && (f.moved_screen || (!f.fullscreen && !f.covering && !f.landing)),
                    "{f:?}"
                ),
                Action::Nothing => {}
            }
        }
    }

    #[test]
    fn the_foreground_after_the_overview_closed() {
        let d1 = r"\\.\DISPLAY1";
        // The picked window; the preview's screen's shown space.
        assert_eq!(
            after_close("card", Some(5), None, false),
            AfterClose::Activate(5)
        );
        assert_eq!(
            after_close("preview", None, Some(d1), false),
            AfterClose::FocusShown(d1.to_owned())
        );
        // Left without a pick, the space already shown picked, the screen locked or the screens changed: only a foreground hidden meanwhile moves.
        for by in ["esc", "wallpaper", "toggle", "preview", "lock", "display"] {
            assert_eq!(
                after_close(by, None, None, false),
                AfterClose::FocusFront,
                "{by}"
            );
        }
        // Another app took it, Alt+Tab went to Windows (its pick decides, R102), App windows restored one, or wingspan stops: nothing.
        for by in ["lost", "alt-tab", "tile", "quit", "card"] {
            assert_eq!(
                after_close(by, None, None, false),
                AfterClose::Nothing,
                "{by}"
            );
        }
        // Open again by the time the close is read: the new overview holds the foreground.
        assert_eq!(
            after_close("card", Some(5), None, true),
            AfterClose::Nothing
        );
        assert_eq!(after_close("esc", None, None, true), AfterClose::Nothing);
    }

    const SCREEN: Bounds = Bounds {
        left: 0,
        top: 0,
        right: 1024,
        bottom: 768,
    };

    #[test]
    fn caption_of_tells_system_from_own() {
        let frame = rect(100, 100, 900, 700);
        assert_eq!(
            caption_of(frame, rect(101, 131, 899, 699), true, 23),
            Caption::System { height: 31 }
        );
        // A classic menu bar is part of it.
        assert_eq!(
            caption_of(frame, rect(101, 151, 899, 699), true, 23),
            Caption::System { height: 51 }
        );
        // Chromium, WinUI, Explorer: the client starts at the top, or a pixel below.
        assert_eq!(
            caption_of(frame, rect(100, 100, 900, 700), true, 23),
            Caption::Own
        );
        assert_eq!(
            caption_of(frame, rect(101, 101, 899, 699), true, 23),
            Caption::Own
        );
        // 150 %: 46 px against a 34 px caption; a 12 px border is no caption.
        assert_eq!(
            caption_of(frame, rect(101, 146, 899, 699), true, 34),
            Caption::System { height: 46 }
        );
        assert_eq!(
            caption_of(frame, rect(100, 112, 900, 700), true, 34),
            Caption::Own
        );
        assert_eq!(
            caption_of(frame, rect(101, 131, 899, 699), false, 23),
            Caption::Own
        );
    }

    #[test]
    fn fullscreen_window_puts_the_client_on_the_monitor() {
        let window = rect(92, 100, 908, 708);
        let client = rect(100, 131, 900, 700);
        assert_eq!(
            fullscreen_window(SCREEN, window, client),
            rect(-8, -31, 1032, 776)
        );
        assert_eq!(
            fullscreen_window(rect(-1024, 0, 0, 768), window, client),
            rect(-1032, -31, 8, 776)
        );
        let own = rect(0, 0, 800, 600);
        assert_eq!(fullscreen_window(SCREEN, own, own), SCREEN);
    }

    #[test]
    fn scroll_bars_count_as_the_client() {
        let window = rect(92, 100, 908, 708);
        let plain = rect(100, 131, 900, 700);
        // A vertical one on the right or the left, a horizontal one below, both, none.
        for (client, vertical, horizontal) in [
            (rect(100, 131, 883, 700), true, false),
            (rect(117, 131, 900, 700), true, false),
            (rect(100, 131, 900, 683), false, true),
            (rect(117, 131, 900, 683), true, true),
            (plain, false, false),
        ] {
            let inside = with_scroll_bars(window, client, vertical, horizontal);
            assert_eq!(inside, plain);
        }
        // Without one, an app's own uneven frame is left as it is.
        let own = rect(92, 100, 900, 700);
        assert_eq!(with_scroll_bars(window, own, false, false), own);
    }

    #[test]
    fn a_screen_above_or_below_keeps_the_caption() {
        let left = rect(-1024, 0, 0, 768);
        assert!(alone_vertically(SCREEN, 31, &[SCREEN, left]));
        assert!(!alone_vertically(
            SCREEN,
            31,
            &[SCREEN, rect(0, -768, 1024, 0)]
        ));
        assert!(!alone_vertically(
            SCREEN,
            31,
            &[SCREEN, rect(500, 768, 1500, 1536)]
        ));
        // Beside it but taller: not over the strip.
        assert!(alone_vertically(
            SCREEN,
            31,
            &[SCREEN, rect(1024, -200, 2048, 900)]
        ));
    }

    #[test]
    fn edges_bars_and_moves() {
        assert_eq!(top_edge(SCREEN), rect(0, 0, 1024, 2));
        assert_eq!(bar(SCREEN, 31), rect(0, 0, 1024, 31));
        assert!(contains(top_edge(SCREEN), 0, 0) && contains(top_edge(SCREEN), 1023, 1));
        assert!(!contains(top_edge(SCREEN), 1024, 0) && !contains(top_edge(SCREEN), 5, 2));
        assert_eq!(
            lowered(rect(-8, -31, 1032, 776), 31),
            rect(-8, 0, 1032, 807)
        );
    }

    #[test]
    fn a_packed_point_comes_back_on_any_screen() {
        for (x, y) in [
            (0, 0),
            (512, 0),
            (-1024, 767),
            (-1, -1),
            (i32::MIN, i32::MAX),
        ] {
            assert_eq!(unpack_point(pack_point(x, y)), (x, y));
        }
    }

    #[test]
    fn the_bottom_goes_a_pixel_short_and_back() {
        let set = rect(-8, -31, 1032, 776);
        assert_eq!(bottom_short(set, true), rect(-8, -31, 1032, 775));
        assert_eq!(bottom_short(set, false), set);
        assert_eq!(bottom_short(SCREEN, true), rect(0, 0, 1024, 767));
        // Shown: lowered by the caption, still a pixel short.
        assert_eq!(lowered(bottom_short(set, true), 31), rect(-8, 0, 1032, 806));
        assert_eq!(
            fullscreen_window(bottom_short(SCREEN, true), set, SCREEN),
            bottom_short(set, true)
        );
    }

    #[test]
    fn covers_most_lets_go_of_a_snapped_window() {
        assert!(covers_most(rect(-8, -31, 1032, 776), SCREEN));
        assert!(covers_most(rect(0, 0, 1000, 740), SCREEN)); // an app resized itself a little
        assert!(!covers_most(rect(0, 0, 512, 768), SCREEN)); // Win+Left
        assert!(!covers_most(rect(-1024, 0, 0, 768), SCREEN));
    }

    #[test]
    fn the_maximized_rect_is_no_move_by_the_user() {
        let work = rect(0, 0, 1024, 720);
        let on = Some((SCREEN, work));
        assert!(!moved_off(work, SCREEN, on));
        assert!(!moved_off(rect(-8, -8, 1032, 728), SCREEN, on));
        // 768 px at 175%: the taskbar takes 84 px, so the work area is under 9/10 of the screen.
        let small = rect(0, 0, 1366, 768);
        let work = rect(0, 0, 1366, 684);
        assert!(!covers_most(work, small));
        assert!(!moved_off(work, small, Some((small, work))));
        assert!(!moved_off(
            rect(-14, -14, 1380, 698),
            small,
            Some((small, work))
        ));
    }

    #[test]
    fn a_move_by_the_user_lets_go() {
        let small = rect(0, 0, 1366, 768);
        let work = rect(0, 0, 1366, 684);
        for at in [
            rect(0, 0, 683, 684),      // Win+Left
            rect(0, 0, 1366, 342),     // the top half
            rect(200, 100, 1000, 600), // an old size
            rect(60, 40, 1426, 724),   // dragged at that size
        ] {
            assert!(moved_off(at, small, Some((small, work))), "{at:?}");
        }
        // The maximized rect of another screen.
        let (left, left_work) = (rect(-1366, 0, 0, 768), rect(-1366, 0, 0, 684));
        assert!(moved_off(left_work, small, Some((left, left_work))));
        assert!(moved_off(work, small, None));
    }

    #[test]
    fn a_frame_from_another_moment_is_not_the_windows() {
        let old = rect(-8, -31, 1520, 827);
        let new = rect(-1928, -31, 8, 1096);
        let old_frame = rect(-1, -31, 1513, 820);
        let new_frame = rect(-1922, -31, 2, 1088);
        assert_eq!(frame_in(old, Some(old_frame)), old_frame);
        assert_eq!(frame_in(new, Some(new_frame)), new_frame);
        // Moved between the two reads, either way round.
        assert_eq!(frame_in(new, Some(old_frame)), new);
        assert_eq!(frame_in(old, Some(new_frame)), old);
        // The same place, another height: the slide's last step.
        assert_eq!(frame_in(old, Some(rect(-1, 0, 1513, 851))), old);
        assert_eq!(frame_in(old, None), old);
        assert_eq!(frame_in(old, Some(old)), old);
    }

    #[test]
    fn a_window_is_changing_screen_while_its_scaling_is_neither() {
        assert!(!changing_screen(96, 96, 96));
        assert!(changing_screen(96, 144, 96)); // rescaled first, still over the old screen
        assert!(changing_screen(144, 96, 144)); // the way back
        assert!(!changing_screen(96, 144, 144)); // the user changed this screen's scaling
        assert!(!changing_screen(96, 96, 144)); // an app that is not scaled per screen
    }

    #[test]
    fn the_bar_shows_after_the_dwell_and_hides_after_the_delay() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let at = |inside| Pointer {
            inside,
            pressed: false,
            menu: false,
        };
        assert_eq!(hover(Hover::Hidden, at(true), t), (Hover::Waiting(t), None));
        assert_eq!(
            hover(Hover::Waiting(t), at(true), t + ms(299)),
            (Hover::Waiting(t), None)
        );
        assert_eq!(
            hover(Hover::Waiting(t), at(true), t + ms(300)),
            (Hover::Shown, Some(Bar::Reveal))
        );
        assert_eq!(hover(Hover::Shown, at(false), t), (Hover::Leaving(t), None));
        assert_eq!(
            hover(Hover::Leaving(t), at(false), t + ms(299)),
            (Hover::Leaving(t), None)
        );
        assert_eq!(
            hover(Hover::Leaving(t), at(false), t + ms(300)),
            (Hover::Hidden, Some(Bar::Conceal))
        );
    }

    #[test]
    fn a_quick_touch_shows_nothing_and_coming_back_keeps_it() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let at = |inside| Pointer {
            inside,
            pressed: false,
            menu: false,
        };
        assert_eq!(
            hover(Hover::Waiting(t), at(false), t + ms(100)),
            (Hover::Hidden, None)
        );
        assert_eq!(
            hover(Hover::Leaving(t), at(true), t + ms(100)),
            (Hover::Shown, None)
        );
    }

    #[test]
    fn a_press_or_a_menu_holds_the_bar_and_a_menu_shows_it() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        let held = Pointer {
            inside: false,
            pressed: true,
            menu: false,
        };
        let menu = Pointer {
            inside: false,
            pressed: false,
            menu: true,
        };
        assert_eq!(hover(Hover::Shown, held, t), (Hover::Shown, None));
        assert_eq!(
            hover(Hover::Leaving(t), menu, t + ms(1000)),
            (Hover::Shown, None)
        );
        assert_eq!(
            hover(Hover::Hidden, menu, t),
            (Hover::Shown, Some(Bar::Reveal))
        );
        assert_eq!(
            hover(Hover::Waiting(t), menu, t + ms(10)),
            (Hover::Shown, Some(Bar::Reveal))
        );
        // A press in the content shows nothing.
        assert_eq!(hover(Hover::Hidden, held, t), (Hover::Hidden, None));
    }

    #[test]
    fn the_slide_eases_from_start_to_end() {
        assert_eq!(slide_offset(31, Duration::ZERO), 0);
        assert_eq!(slide_offset(31, SLIDE), 31);
        assert_eq!(slide_offset(31, Duration::from_secs(5)), 31);
        assert!(slide_offset(31, SLIDE / 2) > 31 / 2);
        let steps: Vec<i32> = (0..=20).map(|i| slide_offset(31, SLIDE * i / 20)).collect();
        assert!(steps.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn placing_waits_then_tries_again_then_gives_up() {
        let (t, ms) = (Instant::now(), Duration::from_millis);
        assert_eq!(
            placed(Placing::Asked(t), true, 0, t + ms(10)),
            (Placing::Placed, Verdict::Fine)
        );
        assert_eq!(
            placed(Placing::Asked(t), false, 0, t + ms(499)),
            (Placing::Asked(t), Verdict::Wait)
        );
        assert_eq!(
            placed(Placing::Asked(t), false, 0, t + ms(500)),
            (Placing::Asked(t + ms(500)), Verdict::Again)
        );
        assert_eq!(
            placed(Placing::Placed, false, 2, t),
            (Placing::Asked(t), Verdict::Again)
        );
        assert_eq!(
            placed(Placing::Placed, false, 3, t),
            (Placing::Placed, Verdict::GiveUp)
        );
    }

    #[test]
    fn the_journal_reads_back_what_it_wrote() {
        let e = Concealment {
            hwnd: 0x1234,
            pid: 77,
            set: rect(-8, -31, 1032, 776),
            height: 31,
            plain: rect(-7, 0, 1031, 775),
            back: rect(120, 90, 900, 610),
        };
        let both = [e, Concealment { hwnd: 9, ..e }];
        let text = journal_text(&both);
        assert_eq!(parse_journal(&text), both);
        assert_eq!(parse_journal("garbage\n1 2 3\n"), vec![]);
        assert_eq!(parse_journal(&format!("{text}12 77 -8")), both); // a torn last line
    }

    #[test]
    fn recovery_puts_back_only_what_wingspan_left() {
        let e = Concealment {
            hwnd: 0x1234,
            pid: 77,
            set: rect(-8, -31, 1032, 776),
            height: 31,
            plain: rect(-7, 0, 1031, 775),
            back: rect(120, 90, 900, 610),
        };
        assert_eq!(recover_to(&e, 77, e.set, -31, 0), Some(e.back));
        assert_eq!(recover_to(&e, 77, lowered(e.set, 31), 0, 0), Some(e.back)); // revealed
        assert_eq!(
            recover_to(&e, 77, rect(0, -20, 900, 700), -20, 0),
            Some(e.back)
        ); // drifted, still above
        assert_eq!(recover_to(&e, 78, e.set, -31, 0), None); // another process now
        assert_eq!(recover_to(&e, 77, rect(10, 10, 500, 500), 10, 0), None); // placed on screen since
    }
}
