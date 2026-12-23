//! The keyboard chords wingspan takes (`CHORDS`), what its hook does with each key event, and native Task View; pure.

use std::collections::VecDeque;
use std::time::Duration;

/// What a taken chord asks for; its value is `keys::WM_KEYS`'s `wParam`.
#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chord {
    /// Mission Control: every window on every screen.
    Mission = 1,
    /// App Exposé: the front app's windows.
    AppWindows = 2,
    /// M8's, from 8 on: a space left or right on the screen under the pointer.
    SpaceLeft = 8,
    SpaceRight = 9,
    /// M8's: `Win+↓` on a full-screen window leaves full screen; `Win+↑` does nothing.
    LeaveFullScreen = 10,
    KeepFullScreen = 11,
}

/// The modifiers down when a key comes: an exact match for a chord.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub win: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// What the hook does with one key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// On to the next hook, as if wingspan were not there.
    Pass,
    /// Nobody else sees it.
    Swallow,
    /// Nobody else sees it; wingspan's window is told.
    Act(Chord),
    /// Nobody else sees it; the open overview gets it, with the modifiers `held` as it came; `repeat`: its key was down already.
    Route { held: Held, repeat: bool },
    /// Alt+Tab while the overview routes: nobody sees this Tab; the hook sends `alt` and Tab down, marked, so Windows' switcher has them, and the overview closes (R102).
    HandOver { alt: u16 },
    /// Nobody sees it; the hook sends it again, marked, behind a hand-over's keys still on their way.
    Resend,
}

pub const VK_TAB: u16 = 0x09;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_LEFT: u16 = 0x25;
pub const VK_UP: u16 = 0x26;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_DOWN: u16 = 0x28;

/// Unassigned: tapped while Win is down, so letting Win go after a taken chord opens no Start menu.
pub const MASK_VK: u16 = 0xE8;

/// Every key wingspan injects carries it in `dwExtraInfo`; the hook notes it, never takes it.
pub const MARK: usize = 0x5753_4B59;

/// The chords Mission Control arms.
pub const OVERVIEW_CHORDS: &[Chord] = &[Chord::Mission, Chord::AppWindows];

/// In the hook's armed mask, past every [`Chord::bit`]: the open overview takes the keyboard ([`routed`]).
pub const ROUTED: u32 = 1 << 31;

/// In the hook's armed mask: the main thread does not answer ([`silent`]), so every new press is Windows'.
pub const SILENT: u32 = 1 << 30;

/// A main thread busy for less than this still gets its keys.
pub const SILENT_AFTER: Duration = Duration::from_millis(2000);

/// `waited`: how long the hook's question to the main thread has been open; `None` once it is answered.
pub fn silent(waited: Option<Duration>) -> bool {
    waited.is_some_and(|waited| waited >= SILENT_AFTER)
}

/// A press that reached the main thread's queue at `posted` waited out a hang by `now`, so it does nothing; an `up` always counts. Both times are on Windows' 32-bit millisecond clock, which wraps.
pub fn too_late(up: bool, posted: u32, now: u32) -> bool {
    // Signed: a time just after `now` is no wait.
    let waited = now.wrapping_sub(posted) as i32;
    !up && u128::try_from(waited).is_ok_and(|ms| ms >= SILENT_AFTER.as_millis())
}

/// The next queued chord, each with its post time; one that waited [`too_late`] goes to `dropped`.
pub fn next_chord(
    queued: &mut VecDeque<(Chord, u32)>,
    now: u32,
    mut dropped: impl FnMut(Chord),
) -> Option<Chord> {
    while let Some((chord, posted)) = queued.pop_front() {
        if !too_late(false, posted, now) {
            return Some(chord);
        }
        dropped(chord);
    }
    None
}

const WIN: Held = Held {
    win: true,
    ctrl: false,
    alt: false,
    shift: false,
};
const WIN_CTRL: Held = Held { ctrl: true, ..WIN };

/// Every chord, each modifier matched exactly; another milestone adds a line.
pub const CHORDS: &[(Held, u16, Chord)] = &[
    (WIN, VK_TAB, Chord::Mission),
    (WIN_CTRL, VK_UP, Chord::Mission),
    (WIN_CTRL, VK_DOWN, Chord::AppWindows),
    (WIN_CTRL, VK_LEFT, Chord::SpaceLeft),
    (WIN_CTRL, VK_RIGHT, Chord::SpaceRight),
    (WIN, VK_DOWN, Chord::LeaveFullScreen),
    (WIN, VK_UP, Chord::KeepFullScreen),
];

impl Chord {
    /// Every chord has a line in [`CHORDS`].
    pub fn from_wparam(wparam: usize) -> Option<Chord> {
        CHORDS
            .iter()
            .map(|&(_, _, c)| c)
            .find(|&c| c as usize == wparam)
    }

    /// Its bit in the hook's mask of armed chords.
    pub const fn bit(self) -> u32 {
        1 << self as usize
    }

    /// Taken with Win down: letting Win go must not open Start, so the hook taps [`MASK_VK`].
    pub fn needs_mask(self) -> bool {
        CHORDS.iter().any(|&(mods, _, c)| c == self && mods.win)
    }
}

pub fn chord(held: Held, vk: u16) -> Option<Chord> {
    CHORDS
        .iter()
        .find(|&&(mods, key, _)| mods == held && key == vk)
        .map(|&(_, _, c)| c)
}

/// `armed`: the chord `held` and `vk` make is armed. A swallowed press keeps its key's events.
pub fn verdict(held: Held, vk: u16, up: bool, swallowed_down: bool, armed: bool) -> Verdict {
    if swallowed_down {
        return Verdict::Swallow;
    }
    if up || !armed {
        return Verdict::Pass;
    }
    chord(held, vk).map_or(Verdict::Pass, Verdict::Act)
}

/// While the overview routes keys, only its own chords and the space arrows (the Mac's Ctrl+←/→ in Mission Control) act; any other chord, one added later too, reaches it as a plain key (R96).
pub fn acts_while_routed(c: Chord) -> bool {
    matches!(
        c,
        Chord::Mission | Chord::AppWindows | Chord::SpaceLeft | Chord::SpaceRight
    )
}

/// As the log names it.
pub fn word(c: Chord) -> &'static str {
    match c {
        Chord::Mission => "mission",
        Chord::AppWindows => "app-windows",
        Chord::SpaceLeft => "space-left",
        Chord::SpaceRight => "space-right",
        Chord::LeaveFullScreen => "leave-full-screen",
        Chord::KeepFullScreen => "keep-full-screen",
    }
}

/// While the overview is open it takes every key but Win, Ctrl and Shift, so chords still come and nothing sticks; Print Screen and the media keys stay Windows'.
pub fn routed(vk: u16) -> bool {
    !matches!(vk, 0x5B | 0x5C | 0x10 | 0x11 | 0xA0..=0xA3 | 0x2C | 0xA6..=0xB7)
}

/// A key the hook let through while it routes is a Windows shortcut's: a press, not wingspan's own, and no modifier (Shift, Ctrl, Alt, Win).
pub fn passed_shortcut(vk: u16, up: bool, marked: bool) -> bool {
    !up && !marked && !matches!(vk, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

/// A key the hook routed to the overview, as `keys::WM_ROUTED` carries it in `wParam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Routed {
    pub vk: u16,
    pub up: bool,
    pub repeat: bool,
    pub held: Held,
}

impl Routed {
    pub fn to_wparam(self) -> usize {
        let h = self.held;
        let bits = [self.up, self.repeat, h.win, h.ctrl, h.alt, h.shift];
        let flags = bits
            .iter()
            .enumerate()
            .fold(0, |all, (i, &on)| all | (usize::from(on) << i));
        usize::from(self.vk) | flags << 16
    }

    pub fn from_wparam(wparam: usize) -> Routed {
        let on = |i: usize| wparam >> (16 + i) & 1 != 0;
        Routed {
            vk: wparam as u16,
            up: on(0),
            repeat: on(1),
            held: Held {
                win: on(2),
                ctrl: on(3),
                alt: on(4),
                shift: on(5),
            },
        }
    }
}

/// The key Windows asks about for each bit of [`Down`]: Win per side, the rest by their neutral code.
const ASK: [u16; 8] = [0x5B, 0x5C, 0x11, 0x11, 0x12, 0x12, 0x10, 0x10];
/// The key the hook sees for each bit of [`Down`]; an injected neutral code counts as the left one.
const SIDE: [u16; 8] = [0x5B, 0x5C, 0xA2, 0xA3, 0xA4, 0xA5, 0xA0, 0xA1];

/// Modifier keys down as the hook saw them, left and right apart: left/right Win, Ctrl, Alt, Shift.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Down(u8);

impl Down {
    pub const fn new() -> Down {
        Down(0)
    }

    /// Injected keys may come as the neutral codes, taken as the left key.
    pub fn note(&mut self, vk: u16, up: bool) {
        let bit = match vk {
            0x5B => 0,
            0x5C => 1,
            0xA2 | 0x11 => 2,
            0xA3 => 3,
            0xA4 | 0x12 => 4,
            0xA5 => 5,
            0xA0 | 0x10 => 6,
            0xA1 => 7,
            _ => return,
        };
        if up {
            self.0 &= !(1 << bit);
        } else {
            self.0 |= 1 << bit;
        }
    }

    pub fn held(self) -> Held {
        Held {
            win: self.0 & 0b11 != 0,
            ctrl: self.0 & 0b1100 != 0,
            alt: self.0 & 0b11_0000 != 0,
            shift: self.0 & 0b1100_0000 != 0,
        }
    }

    /// The Alt a hand-over sends down: the left one if held, else the right; that key's own up later lets it go.
    fn alt(self) -> u16 {
        if self.0 & 0b1_0000 != 0 { 0xA4 } else { 0xA5 }
    }

    /// Only what Windows says is still down, or the hook swallowed (Windows never saw it): a key let go unseen (the secure desktop) is dropped.
    pub fn still(self, down: impl Fn(u16) -> bool, swallowed: Keys) -> Down {
        let ours = |bit: usize| {
            swallowed.has(SIDE[bit]) || (bit.is_multiple_of(2) && swallowed.has(ASK[bit]))
        };
        let kept = (0..8).filter(|&bit| self.0 & (1 << bit) != 0 && (down(ASK[bit]) || ours(bit)));
        Down(kept.fold(0, |all, bit| all | (1 << bit)))
    }
}

/// A set of virtual-key codes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Keys([u64; 4]);

impl Keys {
    pub const fn new() -> Keys {
        Keys([0; 4])
    }

    pub fn has(self, vk: u16) -> bool {
        self.0[usize::from(vk >> 6) & 3] & (1 << (vk & 63)) != 0
    }

    pub fn set(&mut self, vk: u16, on: bool) {
        let (word, bit) = (usize::from(vk >> 6) & 3, vk & 63);
        if on {
            self.0[word] |= 1 << bit;
        } else {
            self.0[word] &= !(1 << bit);
        }
    }

    /// Only the keys `down` says are down.
    pub fn still(self, down: impl Fn(u16) -> bool) -> Keys {
        let mut kept = Keys::new();
        for vk in (0..256).filter(|&vk| self.has(vk) && down(vk)) {
            kept.set(vk, true);
        }
        kept
    }
}

/// What the hook has seen of the keyboard: modifiers down, keys down, presses it swallowed, and of those the ones it routed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seen {
    mods: Down,
    down: Keys,
    swallowed: Keys,
    routed: Keys,
    /// Alt+Tab was handed to Windows: the keyboard is Windows' till Alt goes up.
    handed: bool,
    /// Keys the hook sent for a hand-over, or sent again, not back yet: while any is out, a key that would go on goes behind them.
    flying: u32,
    /// Checks that found keys still out; at the second they count as lost.
    waited: u32,
}

impl Seen {
    pub const fn new() -> Seen {
        Seen {
            mods: Down::new(),
            down: Keys::new(),
            swallowed: Keys::new(),
            routed: Keys::new(),
            handed: false,
            flying: 0,
            waited: 0,
        }
    }

    /// One key event; `armed` has a [`Chord::bit`] per armed chord, and [`ROUTED`] while the overview is open. A `marked` one is only noted.
    pub fn event(&mut self, vk: u16, up: bool, marked: bool, armed: u32) -> Verdict {
        let held = self.mods.held();
        let was_down = self.down.has(vk);
        self.mods.note(vk, up);
        self.down.set(vk, !up);
        // One sent key back; any other marked key (a tap, Task View's Esc) ends the wait at most a key early.
        self.flying = self.flying.saturating_sub(u32::from(marked));
        // Windows has the keyboard till Alt goes up, counted once the hand-over's own Alt is back.
        self.handed &= self.flying > 0 || self.mods.held().alt;
        if marked {
            return Verdict::Pass;
        }
        // Once handed over, Windows has the keyboard as if the overview were closed.
        let open = armed & ROUTED != 0 && !self.handed;
        let answers = armed & SILENT == 0;
        // Alt+Tab, Shift too, is Windows' switcher's: Alt is no longer the overview's, so its up goes on (R102).
        if open && vk == VK_TAB && !up && !was_down && held.alt && !held.win && !held.ctrl {
            for alt in [0x12, 0xA4, 0xA5] {
                self.untake(alt);
            }
            self.handed = true;
            self.sent(2);
            return Verdict::HandOver {
                alt: self.mods.alt(),
            };
        }
        // A press that went on keeps going, its repeats and its up too, whatever the modifiers; while the overview routes, a chord it does not allow is one more key for it (R96).
        let chord_armed = answers
            && !was_down
            && chord(held, vk)
                .is_some_and(|c| armed & c.bit() != 0 && (!open || acts_while_routed(c)));
        let swallowed = self.swallowed.has(vk);
        let mut verdict = verdict(held, vk, up, swallowed, chord_armed);
        // Windows' own Win shortcuts and Ctrl+Shift+Esc go on as if it were closed, their repeats and up too: not the arrows (they would snap the hidden window in front), not Tab (Task View), not the overview's own Esc, Return and Space, which would reach the hidden window in front (so Windows' Win+Esc, Magnifier's exit, and Win+Space, the input switch, do nothing while it is open, R116's cost; with Ctrl, Win+Ctrl+Return, Narrator, and Win+Ctrl+Space, the previous input, go on), not Alt, which stays the overview's, nor anything with an Alt it took, which Windows never saw.
        let alts = [0x12, 0xA4, 0xA5];
        let overviews = vk == VK_ESCAPE || (matches!(vk, 0x0D | 0x20) && !held.ctrl);
        let windows_own = ((held.win && !matches!(vk, VK_TAB | VK_LEFT..=VK_DOWN) && !overviews)
            || (vk == VK_ESCAPE && held.ctrl && held.shift))
            && !alts.contains(&vk)
            && !alts.iter().any(|&alt| self.swallowed.has(alt));
        // A chord keeps its way, its repeats too; a press that went on before the open keeps going on, its up too, and so does an up whose press the hook never saw.
        let fresh = !was_down && !up && !windows_own;
        // A main thread that hangs still hears that a key it was told of went up.
        let told = self.routed.has(vk) && (up || answers);
        let route = open && routed(vk) && (told || (fresh && answers));
        if route && !matches!(verdict, Verdict::Act(_)) {
            verdict = Verdict::Route {
                held,
                repeat: was_down,
            };
        }
        match verdict {
            Verdict::Act(_) => self.swallowed.set(vk, true),
            Verdict::Route { .. } => {
                self.swallowed.set(vk, !up);
                self.routed.set(vk, !up);
            }
            Verdict::Swallow if up => {
                self.swallowed.set(vk, false);
                self.routed.set(vk, false);
            }
            Verdict::Pass if self.flying > 0 => {
                self.sent(1);
                return Verdict::Resend;
            }
            _ => {}
        }
        verdict
    }

    /// The chord could not be told: its press goes on after all, and so do its repeats.
    pub fn untake(&mut self, vk: u16) {
        self.swallowed.set(vk, false);
        self.routed.set(vk, false);
    }

    /// Unlock and resume: a key taken before may have gone up unseen (the secure desktop, asleep), so none stays taken; the next check drops what is no longer down.
    pub fn forget_taken(&mut self) {
        self.swallowed = Keys::new();
        self.routed = Keys::new();
    }

    /// `keys` more are out; a wait that starts has seen no check yet.
    fn sent(&mut self, keys: u32) {
        if self.flying == 0 {
            self.waited = 0;
        }
        self.flying = self.flying.saturating_add(keys);
    }

    /// Windows refused `keys` of those sent: they never come back, so nothing waits for them.
    pub fn unsent(&mut self, keys: u32) {
        self.flying = self.flying.saturating_sub(keys);
    }

    /// Each check, and the hook set again: keys let go unseen (the secure desktop, a dropped hook) are dropped, as `down` says; a press the hook swallowed stays, as Windows never saw it. Keys sent and still out at a second check are lost.
    pub fn still(&mut self, down: impl Fn(u16) -> bool) {
        let swallowed = self.swallowed;
        self.mods = self.mods.still(&down, swallowed);
        self.down = self.down.still(|vk| down(vk) || swallowed.has(vk));
        if self.flying > 0 {
            self.waited += 1;
            if self.waited >= 2 {
                self.flying = 0;
            }
        }
        self.handed &= self.flying > 0 || self.mods.held().alt;
    }
}

/// Explorer's XAML popups' class: Task View, Alt+Tab, the Snap and desktop flyouts.
pub const TASK_VIEW_CLASS: &str = "XamlExplorerHostIslandWindow";
/// `ZBID_IMMERSIVE_APPCHROME`: the z-order band Task View shows in.
pub const TASK_VIEW_BAND: u32 = 5;
/// The description of the Explorer thread Task View runs on.
pub const TASK_VIEW_THREAD: &str = "MultitaskingView";
/// Task View's title in English, read only where Windows does not say the rest.
pub const TASK_VIEW_TITLE: &str = "Task View";

/// A shown window, as told apart from Explorer's other popups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellWindow<'a> {
    pub class: &'a str,
    /// Its process is explorer.exe.
    pub explorer: bool,
    /// Its z-order band; `None` where Windows lacks `GetWindowBand`.
    pub band: Option<u32>,
    /// Its thread's description; `None` if Windows does not say.
    pub thread: Option<&'a str>,
    pub title: &'a str,
}

/// Explorer's XAML host in Task View's band, on its thread; the title stands in for what is unknown.
pub fn is_task_view(w: ShellWindow) -> bool {
    if w.class != TASK_VIEW_CLASS || !w.explorer {
        return false;
    }
    match (w.band, w.thread) {
        (Some(band), Some(thread)) => band == TASK_VIEW_BAND && thread == TASK_VIEW_THREAD,
        (Some(band), None) => band == TASK_VIEW_BAND && w.title == TASK_VIEW_TITLE,
        (None, _) => w.title == TASK_VIEW_TITLE,
    }
}

/// Task View's hosts, one per screen, show this close together: one later belongs to another Task View.
pub const TASK_VIEW_HOSTS_WITHIN: Duration = Duration::from_millis(1000);

/// `known`: the host already counts as this Task View's; `since_first`: from its first host's show to this one's.
pub fn same_task_view(known: bool, since_first: Duration) -> bool {
    known || since_first <= TASK_VIEW_HOSTS_WITHIN
}

/// In front: the foreground is one of this Task View's `hosts`, and shown; any of them may get it.
pub fn task_view_in_front<H: PartialEq>(hosts: &[H], front: &H, shown: bool) -> bool {
    shown && hosts.contains(front)
}

/// `hosts_shown`: each host, visible and not cloaked. Gone once none shows, wherever the foreground went meanwhile.
pub fn task_view_gone(hosts_shown: &[bool]) -> bool {
    !hosts_shown.contains(&true)
}

/// What wingspan does with a native Task View its keyboard hook did not stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnTaskView {
    /// Stock Windows: wingspan is paused or idle, or its overview cannot open.
    Leave,
    /// Closed, nothing opened: Explorer's bug that opens Task View by itself.
    DismissOnly,
    /// Closed, and Mission Control opens in its place.
    Replace,
}

/// A Task View sooner than this after the desktop took the foreground is Explorer's bug (25H2, 26H2).
pub const DESKTOP_BUG: Duration = Duration::from_millis(1000);

/// `armed`: [`OVERVIEW_CHORDS`] are wingspan's; `desktop_foreground_ago`: since the desktop last took the foreground.
pub fn on_task_view(armed: bool, desktop_foreground_ago: Option<Duration>) -> OnTaskView {
    if !armed {
        OnTaskView::Leave
    } else if desktop_foreground_ago.is_some_and(|ago| ago < DESKTOP_BUG) {
        OnTaskView::DismissOnly
    } else {
        OnTaskView::Replace
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIN: Held = Held {
        win: true,
        ctrl: false,
        alt: false,
        shift: false,
    };
    const WIN_CTRL: Held = Held { ctrl: true, ..WIN };
    const NONE: Held = Held { win: false, ..WIN };

    #[test]
    fn takes_the_three_chords() {
        assert_eq!(
            verdict(WIN, VK_TAB, false, false, true),
            Verdict::Act(Chord::Mission)
        );
        assert_eq!(
            verdict(WIN_CTRL, VK_UP, false, false, true),
            Verdict::Act(Chord::Mission)
        );
        assert_eq!(
            verdict(WIN_CTRL, VK_DOWN, false, false, true),
            Verdict::Act(Chord::AppWindows)
        );
    }

    #[test]
    fn repeat_is_swallowed_not_acted() {
        assert_eq!(verdict(WIN, VK_TAB, false, true, true), Verdict::Swallow);
        assert_eq!(verdict(WIN, VK_TAB, true, true, true), Verdict::Swallow);
        // Win let go first: the Tab up still belongs to the swallowed press.
        assert_eq!(verdict(NONE, VK_TAB, true, true, true), Verdict::Swallow);
    }

    #[test]
    fn leaves_everything_else() {
        for (held, vk) in [
            (NONE, VK_TAB),
            (Held { alt: true, ..NONE }, VK_TAB),
            (Held { shift: true, ..WIN }, VK_TAB),
            (Held { alt: true, ..WIN }, VK_TAB),
        ] {
            assert_eq!(
                verdict(held, vk, false, false, true),
                Verdict::Pass,
                "{held:?} {vk:#x}"
            );
        }
        assert_eq!(verdict(WIN, VK_TAB, false, false, false), Verdict::Pass);
    }

    #[test]
    fn an_up_without_its_down_passes() {
        assert_eq!(verdict(WIN, VK_TAB, true, false, true), Verdict::Pass);
    }

    #[test]
    fn the_table_gives_each_chord_its_wparam() {
        assert_eq!(chord(WIN, VK_TAB), Some(Chord::Mission));
        assert_eq!(chord(WIN_CTRL, VK_DOWN), Some(Chord::AppWindows));
        assert_eq!(chord(WIN_CTRL, VK_TAB), None);
        assert_eq!(Chord::from_wparam(1), Some(Chord::Mission));
        assert_eq!(Chord::from_wparam(2), Some(Chord::AppWindows));
        assert_eq!(Chord::from_wparam(0), None);
        assert_eq!(Chord::from_wparam(99), None);
        assert_ne!(Chord::Mission.bit(), Chord::AppWindows.bit());
        assert_eq!(OVERVIEW_CHORDS, &[Chord::Mission, Chord::AppWindows]);
    }

    #[test]
    fn words_for_the_log() {
        assert_eq!(word(Chord::Mission), "mission");
        assert_eq!(word(Chord::AppWindows), "app-windows");
    }

    #[test]
    fn only_win_chords_tap_the_mask() {
        assert!(Chord::Mission.needs_mask());
        assert!(Chord::AppWindows.needs_mask());
    }

    #[test]
    fn modifiers_follow_the_keys_seen() {
        let mut down = Down::default();
        down.note(0x5B, false); // left Win
        down.note(0xA2, false); // left Ctrl
        assert_eq!(down.held(), WIN_CTRL);
        down.note(0xA3, false); // right Ctrl too
        down.note(0xA2, true);
        assert_eq!(down.held(), WIN_CTRL, "the right Ctrl is still down");
        down.note(0xA3, true);
        down.note(0x5B, true);
        assert_eq!(down.held(), NONE);
        // Injected keys may come as the neutral codes.
        down.note(0x11, false);
        down.note(0x12, false);
        down.note(0x10, false);
        down.note(0x5C, false); // right Win
        assert_eq!(
            down.held(),
            Held {
                win: true,
                ctrl: true,
                alt: true,
                shift: true
            }
        );
        down.note(0x11, true);
        down.note(0x12, true);
        down.note(0x10, true);
        down.note(0x5C, true);
        assert_eq!(down.held(), NONE);
        // Other keys change nothing.
        down.note(VK_TAB, false);
        assert_eq!(down.held(), NONE);
    }

    const ALL: u32 = Chord::Mission.bit() | Chord::AppWindows.bit();
    const LWIN: u16 = 0x5B;
    const LSHIFT: u16 = 0xA0;

    #[test]
    fn a_chord_is_taken_once_with_its_repeats_and_up() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LWIN, false, false, ALL), Verdict::Pass);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Swallow);
        assert_eq!(seen.event(LWIN, true, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Swallow);
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Pass);
    }

    #[test]
    fn a_repeat_after_a_modifier_change_passes() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        seen.event(LSHIFT, false, false, ALL);
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Pass);
        seen.event(LSHIFT, true, false, ALL);
        // Win+Tab now, but a repeat of a press that went on: its up must go on too.
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Pass);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
    }

    #[test]
    fn a_key_held_while_armed_stays_stock() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        assert_eq!(seen.event(VK_TAB, false, false, 0), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Pass);
        // Unarmed chords pass; an armed one is taken.
        assert_eq!(
            seen.event(VK_TAB, false, false, Chord::AppWindows.bit()),
            Verdict::Pass
        );
        seen.event(VK_TAB, true, false, ALL);
        assert_eq!(
            seen.event(VK_TAB, false, false, Chord::Mission.bit()),
            Verdict::Act(Chord::Mission)
        );
    }

    #[test]
    fn wingspans_own_keys_are_noted_never_taken() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LWIN, false, true, ALL), Verdict::Pass);
        assert_eq!(seen.event(0xA2, false, true, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_UP, false, true, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_UP, true, true, ALL), Verdict::Pass);
        // Its modifiers count for the user's next key.
        assert_eq!(
            seen.event(VK_DOWN, false, false, ALL),
            Verdict::Act(Chord::AppWindows)
        );
        // Its key up for a swallowed press is not the user's: the press stays swallowed.
        assert_eq!(seen.event(VK_DOWN, true, true, ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_DOWN, true, false, ALL), Verdict::Swallow);
    }

    #[test]
    fn a_hook_set_again_forgets_what_it_may_have_missed() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        seen.event(LSHIFT, false, false, ALL);
        // Shift's up came while the hook was gone; Win is still down.
        seen.still(|vk| vk == LWIN);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
        // A chord that could not be told passes with its up.
        seen.untake(VK_TAB);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Pass);
    }

    #[test]
    fn a_hook_set_again_keeps_a_press_still_held() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
        // Set again with Win+Tab still held: Windows never saw Tab, yet its repeat and its up stay swallowed, so it toggles once.
        seen.still(|vk| vk == LWIN);
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Swallow);
        assert_eq!(seen.event(VK_TAB, true, false, ALL), Verdict::Swallow);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
    }

    #[test]
    fn a_held_routed_key_stays_held_across_a_check() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        // Windows never saw Alt go down: it says Alt is up.
        seen.still(|_| false);
        let alt = Held { alt: true, ..NONE };
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(alt, true));
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(alt, false));
        seen.still(|_| false);
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(alt, true));
        assert_eq!(seen.event(0x41, true, false, OPEN), routed_as(alt, true));
        assert_eq!(seen.event(LALT, true, false, OPEN), routed_as(alt, true));
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(NONE, false));
    }

    const OPEN: u32 = ALL | ROUTED;
    const LALT: u16 = 0xA4;

    fn routed_as(held: Held, repeat: bool) -> Verdict {
        Verdict::Route { held, repeat }
    }

    #[test]
    fn the_open_overview_takes_a_letter() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(NONE, false));
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(NONE, true));
        assert_eq!(seen.event(0x41, true, false, OPEN), routed_as(NONE, true));
        // Closed: the next press is Windows' again.
        assert_eq!(seen.event(0x41, false, false, ALL), Verdict::Pass);
    }

    #[test]
    fn alt_is_taken_both_ways_and_rides_along() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        let alt = Held { alt: true, ..NONE };
        assert_eq!(
            seen.event(VK_ESCAPE, false, false, OPEN),
            routed_as(alt, false)
        );
        assert_eq!(
            seen.event(VK_ESCAPE, true, false, OPEN),
            routed_as(alt, true)
        );
        assert_eq!(seen.event(LALT, true, false, OPEN), routed_as(alt, true));
    }

    #[test]
    fn win_ctrl_and_shift_pass_and_chords_keep_their_way() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LSHIFT, false, false, OPEN), Verdict::Pass);
        let shift = Held {
            shift: true,
            ..NONE
        };
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            routed_as(shift, false)
        );
        seen.event(VK_TAB, true, false, OPEN);
        assert_eq!(seen.event(LSHIFT, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LWIN, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0xA2, false, false, OPEN), Verdict::Pass);
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN),
            Verdict::Act(Chord::AppWindows)
        );
        assert_eq!(seen.event(0xA2, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LWIN, true, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn a_held_chord_repeats_into_nothing_while_open() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, OPEN);
        seen.event(0xA2, false, false, OPEN);
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN),
            Verdict::Act(Chord::AppWindows)
        );
        // Held: its repeats move no selection, and its up is swallowed too.
        assert_eq!(seen.event(VK_DOWN, false, false, OPEN), Verdict::Swallow);
        assert_eq!(seen.event(VK_DOWN, true, false, OPEN), Verdict::Swallow);
        seen.event(0xA2, true, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::Act(Chord::Mission)
        );
        assert_eq!(seen.event(VK_TAB, false, false, OPEN), Verdict::Swallow);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Swallow);
        // Its next press, Win let go, is the overview's.
        seen.event(LWIN, true, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            routed_as(NONE, false)
        );
    }

    #[test]
    fn a_routed_press_still_swallows_its_up_after_the_close() {
        let mut seen = Seen::new();
        assert_eq!(
            seen.event(VK_ESCAPE, false, false, OPEN),
            routed_as(NONE, false)
        );
        // The overview closed meanwhile: the repeat and the up stay off the app behind.
        assert_eq!(seen.event(VK_ESCAPE, false, false, ALL), Verdict::Swallow);
        assert_eq!(seen.event(VK_ESCAPE, true, false, ALL), Verdict::Swallow);
        assert_eq!(seen.event(VK_ESCAPE, false, false, ALL), Verdict::Pass);
    }

    #[test]
    fn a_press_from_before_the_open_keeps_going_on() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(0x41, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(0x41, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0x41, true, false, OPEN), Verdict::Pass);
        // Print Screen and the volume keys stay Windows'.
        assert_eq!(seen.event(0x2C, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0xAF, false, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn a_main_thread_busy_for_a_moment_keeps_its_keys() {
        assert!(!silent(None));
        for ms in [0, 1, 500, 1999] {
            assert!(!silent(Some(Duration::from_millis(ms))), "{ms} ms");
        }
        for ms in [2000, 2001, 60_000] {
            assert!(silent(Some(Duration::from_millis(ms))), "{ms} ms");
        }
    }

    #[test]
    fn a_press_that_waited_out_a_hang_is_too_late() {
        for posted in [0, 1_000_000, u32::MAX - 1000, i32::MAX as u32 - 1000] {
            let after = |ms: u32| posted.wrapping_add(ms);
            for ms in [0, 15, 1900, 1999] {
                assert!(!too_late(false, posted, after(ms)), "{ms} after {posted}");
            }
            for ms in [2000, 2001, 20_000, 3_600_000] {
                assert!(too_late(false, posted, after(ms)), "{ms} after {posted}");
                assert!(!too_late(true, posted, after(ms)), "an up always counts");
            }
        }
    }

    #[test]
    fn a_chord_that_waited_too_long_for_its_turn_is_dropped() {
        let mut queued = VecDeque::from([
            (Chord::SpaceLeft, 1000),
            (Chord::SpaceLeft, 1100),
            (Chord::SpaceRight, 2900),
        ]);
        let mut dropped = Vec::new();
        let next = next_chord(&mut queued, 3150, |chord| dropped.push(chord));
        assert_eq!(next, Some(Chord::SpaceRight));
        assert_eq!(dropped, [Chord::SpaceLeft, Chord::SpaceLeft]);
        assert_eq!(next_chord(&mut queued, 3150, |_| unreachable!()), None);
    }

    #[test]
    fn a_press_stamped_just_after_now_is_not_too_late() {
        assert!(!too_late(false, 1016, 1000));
        assert!(!too_late(false, 5, u32::MAX - 10), "across the wrap");
    }

    #[test]
    fn a_silent_main_thread_gives_every_new_press_back() {
        let every = CHORDS.iter().fold(0, |bits, &(_, _, c)| bits | c.bit());
        for armed in [every | SILENT, every | ROUTED | SILENT] {
            // Every chord, press, repeat and up.
            for &(held, vk, c) in CHORDS {
                let mut seen = Seen::new();
                seen.event(LWIN, false, false, armed);
                if held.ctrl {
                    seen.event(0xA2, false, false, armed);
                }
                for up in [false, false, true] {
                    let got = seen.event(vk, up, false, armed);
                    assert_eq!(got, Verdict::Pass, "{c:?} up={up} armed={armed:#x}");
                }
            }
            // The open overview's keys, Alt too.
            for vk in [0x41, VK_ESCAPE, VK_LEFT, LALT] {
                let mut seen = Seen::new();
                for up in [false, false, true] {
                    let got = seen.event(vk, up, false, armed);
                    assert_eq!(got, Verdict::Pass, "{vk:#x} up={up} armed={armed:#x}");
                }
            }
        }
    }

    #[test]
    fn a_chord_taken_before_the_silence_stays_taken_till_its_up() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
        let quiet = ALL | SILENT;
        assert_eq!(seen.event(VK_TAB, false, false, quiet), Verdict::Swallow);
        assert_eq!(seen.event(VK_TAB, true, false, quiet), Verdict::Swallow);
        // Its next press is Windows', Win still held.
        assert_eq!(seen.event(VK_TAB, false, false, quiet), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, quiet), Verdict::Pass);
        assert_eq!(seen.event(LWIN, true, false, quiet), Verdict::Pass);
    }

    #[test]
    fn a_routed_press_from_before_the_silence_ends_with_the_overview() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        let quiet = OPEN | SILENT;
        let alt = Held { alt: true, ..NONE };
        // No repeats pile up for a main thread that hangs, but it hears that Alt went up.
        assert_eq!(seen.event(LALT, false, false, quiet), Verdict::Swallow);
        assert_eq!(seen.event(LALT, true, false, quiet), routed_as(alt, true));
        assert_eq!(seen.event(LALT, false, false, quiet), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, quiet), Verdict::Pass);
    }

    #[test]
    fn a_press_given_back_goes_on_after_the_silence() {
        let mut seen = Seen::new();
        let quiet = OPEN | SILENT;
        seen.event(LWIN, false, false, quiet);
        assert_eq!(seen.event(VK_TAB, false, false, quiet), Verdict::Pass);
        assert_eq!(seen.event(0x41, false, false, quiet), Verdict::Pass);
        // It answers again: what Windows saw go down, it sees go up.
        for vk in [VK_TAB, 0x41] {
            assert_eq!(seen.event(vk, false, false, OPEN), Verdict::Pass);
            assert_eq!(seen.event(vk, true, false, OPEN), Verdict::Pass);
        }
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::Act(Chord::Mission)
        );
        seen.event(VK_TAB, true, false, OPEN);
        seen.event(LWIN, true, false, OPEN);
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(NONE, false));
    }

    #[test]
    fn alt_tab_still_goes_to_windows_in_the_silence() {
        let mut seen = Seen::new();
        let quiet = OPEN | SILENT;
        // Windows never saw this Alt: the hook sends it with Tab.
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        assert_eq!(
            seen.event(VK_TAB, false, false, quiet),
            Verdict::HandOver { alt: LALT }
        );
        handed_back(&mut seen, LALT);
        assert_eq!(seen.event(VK_TAB, true, false, quiet), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, quiet), Verdict::Pass);
    }

    #[test]
    fn an_up_with_no_press_seen_goes_on() {
        // Its press came while the hook was gone: Windows holds Alt down till it sees the up.
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0x41, true, false, OPEN), Verdict::Pass);
    }

    const RALT: u16 = 0xA5;

    /// A hand-over's keys back through the hook, marked, as Windows sends them on.
    fn handed_back(seen: &mut Seen, alt: u16) {
        assert_eq!(seen.event(alt, false, true, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, false, true, OPEN), Verdict::Pass);
    }

    #[test]
    fn alt_tab_in_the_open_overview_is_handed_to_windows() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        handed_back(&mut seen, LALT);
        // Windows' switcher has Alt+Tab: Tab's up, its repeats, its next press and Alt's up are its own.
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
        // Nothing left behind: a lone Alt is the overview's again.
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
    }

    #[test]
    fn alt_shift_tab_in_the_open_overview_is_handed_over_too() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        // Shift is never routed: Windows has it down already.
        assert_eq!(seen.event(LSHIFT, false, false, OPEN), Verdict::Pass);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        handed_back(&mut seen, LALT);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LSHIFT, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn the_alt_held_is_the_one_handed_over() {
        let mut seen = Seen::new();
        seen.event(RALT, false, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: RALT }
        );
    }

    #[test]
    fn alt_tab_with_the_overview_closed_stays_windows() {
        let mut seen = Seen::new();
        for (vk, up) in [(LALT, false), (VK_TAB, false), (VK_TAB, true), (LALT, true)] {
            assert_eq!(
                seen.event(vk, up, false, ALL),
                Verdict::Pass,
                "{vk:#x} up={up}"
            );
        }
    }

    #[test]
    fn alt_with_a_letter_and_other_alt_tabs_stay_the_overviews() {
        let mut seen = Seen::new();
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        let alt = Held { alt: true, ..NONE };
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(alt, false));
        // Ctrl+Alt+Tab (AltGr+Tab too) and Win+Alt+Tab are not Windows' Alt+Tab.
        seen.event(0xA2, false, false, OPEN);
        let ctrl_alt = Held { ctrl: true, ..alt };
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            routed_as(ctrl_alt, false)
        );
        seen.event(VK_TAB, true, false, OPEN);
        seen.event(0xA2, true, false, OPEN);
        seen.event(LWIN, false, false, OPEN);
        let win_alt = Held { win: true, ..alt };
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            routed_as(win_alt, false)
        );
    }

    #[test]
    fn windows_keeps_the_keyboard_till_alt_goes_up() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        seen.event(VK_TAB, false, false, OPEN);
        handed_back(&mut seen, LALT);
        // The switcher's own keys, before the overview has closed.
        assert_eq!(seen.event(VK_ESCAPE, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_ESCAPE, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
        assert_eq!(
            seen.event(VK_ESCAPE, false, false, OPEN),
            routed_as(NONE, false)
        );
    }

    #[test]
    fn keys_that_beat_the_hand_over_go_behind_it() {
        // One batch, as the e2e's chord: Tab's and Alt's ups come before the keys the hook sent.
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Resend);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Resend);
        handed_back(&mut seen, LALT);
        // The two sent again come behind them; keys after go straight on, and nothing is left held.
        assert_eq!(seen.event(VK_TAB, true, true, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, true, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0x41, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(0x41, true, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
    }

    #[test]
    fn hand_over_keys_refused_leave_nothing_waiting() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        seen.unsent(2);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn a_check_before_the_hand_over_keys_come_keeps_waiting_and_a_second_ends_it() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        seen.event(VK_TAB, false, false, OPEN);
        // A check in the gap: Windows has not had them yet, so it says Alt is up; they may still come.
        seen.still(|_| false);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Resend);
        // Still out at the next check: lost, and the wait ends.
        seen.still(|_| false);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn a_key_waits_for_every_copy_still_out() {
        // Queued: X, the hand-over's Alt and Tab, then Y; X is resent behind them, and Y must not pass it.
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Resend);
        handed_back(&mut seen, LALT);
        assert_eq!(seen.event(0x41, false, false, OPEN), Verdict::Resend);
        assert_eq!(seen.event(VK_TAB, true, true, OPEN), Verdict::Pass);
        assert_eq!(seen.event(0x41, false, true, OPEN), Verdict::Pass);
        // Nothing out: keys go straight on, Windows' still while Alt is held.
        assert_eq!(seen.event(0x41, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn a_key_routed_before_the_hand_over_keeps_its_up_off_windows() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        let alt = Held { alt: true, ..NONE };
        assert_eq!(seen.event(0x41, false, false, OPEN), routed_as(alt, false));
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        // Windows never saw A go down: its up is swallowed, not sent behind the hand-over.
        assert_eq!(seen.event(0x41, true, false, OPEN), Verdict::Swallow);
        handed_back(&mut seen, LALT);
        assert_eq!(seen.event(0x41, false, false, OPEN), Verdict::Pass);
    }

    #[test]
    fn both_alts_held_go_to_windows_and_it_keeps_the_keyboard_till_the_last() {
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        seen.event(RALT, false, false, OPEN);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            Verdict::HandOver { alt: LALT }
        );
        handed_back(&mut seen, LALT);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(RALT, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, false, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(VK_TAB, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, true, false, OPEN), Verdict::Pass);
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
    }

    #[test]
    fn a_handed_alt_let_go_unseen_is_not_kept() {
        // R80: handed over, Alt is no longer swallowed, so an up the hook missed leaves no Alt held.
        let mut seen = Seen::new();
        seen.event(LALT, false, false, OPEN);
        seen.event(VK_TAB, false, false, OPEN);
        handed_back(&mut seen, LALT);
        seen.event(VK_TAB, true, false, OPEN);
        // Alt went up on the secure desktop.
        seen.still(|_| false);
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN),
            routed_as(NONE, false)
        );
    }

    /// Every chord of `spaces` armed, as over a full-screen window with spaces either side.
    const SPACES: u32 = Chord::SpaceLeft.bit()
        | Chord::SpaceRight.bit()
        | Chord::LeaveFullScreen.bit()
        | Chord::KeepFullScreen.bit();

    #[test]
    fn win_down_reaches_the_open_overview_though_leave_full_screen_is_armed() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, OPEN | SPACES);
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN | SPACES),
            routed_as(WIN, false)
        );
    }

    #[test]
    fn win_up_reaches_the_open_overview_though_keep_full_screen_is_armed() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, OPEN | SPACES);
        assert_eq!(
            seen.event(VK_UP, false, false, OPEN | SPACES),
            routed_as(WIN, false)
        );
    }

    #[test]
    fn the_space_arrows_still_act_in_the_open_overview() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, OPEN | SPACES);
        seen.event(0xA2, false, false, OPEN | SPACES);
        assert_eq!(
            seen.event(VK_RIGHT, false, false, OPEN | SPACES),
            Verdict::Act(Chord::SpaceRight)
        );
        assert_eq!(
            seen.event(VK_RIGHT, true, false, OPEN | SPACES),
            Verdict::Swallow
        );
        assert_eq!(
            seen.event(VK_LEFT, false, false, OPEN | SPACES),
            Verdict::Act(Chord::SpaceLeft)
        );
    }

    #[test]
    fn win_down_leaves_full_screen_while_the_overview_is_closed() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL | SPACES);
        assert_eq!(
            seen.event(VK_DOWN, false, false, ALL | SPACES),
            Verdict::Act(Chord::LeaveFullScreen)
        );
        assert_eq!(
            seen.event(VK_DOWN, true, false, ALL | SPACES),
            Verdict::Swallow
        );
        assert_eq!(
            seen.event(VK_UP, false, false, ALL | SPACES),
            Verdict::Act(Chord::KeepFullScreen)
        );
    }

    #[test]
    fn a_routed_win_down_routes_its_repeat_and_up_and_acts_nothing() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, OPEN | SPACES);
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN | SPACES),
            routed_as(WIN, false)
        );
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN | SPACES),
            routed_as(WIN, true)
        );
        assert_eq!(
            seen.event(VK_DOWN, true, false, OPEN | SPACES),
            routed_as(WIN, true)
        );
        // Nothing left held: the next press is routed afresh, and Win's up goes on.
        assert_eq!(
            seen.event(VK_DOWN, false, false, OPEN | SPACES),
            routed_as(WIN, false)
        );
        assert_eq!(
            seen.event(VK_DOWN, true, false, OPEN | SPACES),
            routed_as(WIN, true)
        );
        assert_eq!(seen.event(LWIN, true, false, OPEN | SPACES), Verdict::Pass);
    }

    const LCTRL: u16 = 0xA2;
    const OPEN_ALL: u32 = OPEN | SPACES;

    /// The overview open, Win and `mods` held, then `vk` pressed.
    fn win_with(seen: &mut Seen, mods: &[u16], vk: u16) -> Verdict {
        for &m in [LWIN].iter().chain(mods) {
            assert_eq!(seen.event(m, false, false, OPEN_ALL), Verdict::Pass);
        }
        seen.event(vk, false, false, OPEN_ALL)
    }

    #[test]
    fn win_shift_s_passes_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[LSHIFT], 0x53), Verdict::Pass);
    }

    #[test]
    fn win_plus_passes_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], 0xBB), Verdict::Pass);
    }

    #[test]
    fn the_overviews_own_keys_stay_its_with_win_held() {
        // Esc, Return and Space are the overview's with Win held, Shift too, so they never reach the hidden window in front.
        let shift = Held { shift: true, ..WIN };
        for vk in [VK_ESCAPE, 0x0D, 0x20] {
            let mut seen = Seen::new();
            assert_eq!(
                win_with(&mut seen, &[], vk),
                routed_as(WIN, false),
                "{vk:#x}"
            );
            let mut seen = Seen::new();
            assert_eq!(
                win_with(&mut seen, &[LSHIFT], vk),
                routed_as(shift, false),
                "Shift {vk:#x}"
            );
        }
        // Esc stays the overview's with Ctrl too.
        let mut seen = Seen::new();
        assert_eq!(
            win_with(&mut seen, &[LCTRL], VK_ESCAPE),
            routed_as(WIN_CTRL, false)
        );
    }

    #[test]
    fn a_passed_key_down_is_a_shortcut_but_not_a_modifier_an_up_or_a_marked_key() {
        // Win+R's R, Ctrl+Shift+Esc's Esc, Print Screen.
        for vk in [0x52, VK_ESCAPE, 0x2C] {
            assert!(passed_shortcut(vk, false, false), "{vk:#x}");
            assert!(!passed_shortcut(vk, true, false), "{vk:#x} up");
            assert!(!passed_shortcut(vk, false, true), "{vk:#x} marked");
        }
        // Shift, Ctrl, Win and Alt, neutral, left and right.
        for vk in [
            0x10, 0xA0, 0xA1, 0x11, 0xA2, 0xA3, 0x5B, 0x5C, 0x12, 0xA4, 0xA5,
        ] {
            assert!(!passed_shortcut(vk, false, false), "{vk:#x}");
        }
    }

    #[test]
    fn win_ctrl_enter_and_space_pass_in_the_open_overview() {
        // Narrator, and the previous input method.
        for vk in [0x0D, 0x20] {
            let mut seen = Seen::new();
            assert_eq!(win_with(&mut seen, &[LCTRL], vk), Verdict::Pass, "{vk:#x}");
        }
    }

    #[test]
    fn win_v_passes_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], 0x56), Verdict::Pass);
    }

    #[test]
    fn win_r_passes_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], 0x52), Verdict::Pass);
    }

    #[test]
    fn win_left_stays_the_open_overviews() {
        // Windows would snap the window in front, hidden behind the overview.
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], VK_LEFT), routed_as(WIN, false));
        let shift = Held { shift: true, ..WIN };
        let mut seen = Seen::new();
        assert_eq!(
            win_with(&mut seen, &[LSHIFT], VK_LEFT),
            routed_as(shift, false)
        );
    }

    #[test]
    fn win_tab_is_still_the_chord_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(
            win_with(&mut seen, &[], VK_TAB),
            Verdict::Act(Chord::Mission)
        );
        // Win+Shift+Tab is no chord, and Task View's: still the overview's.
        let shift = Held { shift: true, ..WIN };
        let mut seen = Seen::new();
        assert_eq!(
            win_with(&mut seen, &[LSHIFT], VK_TAB),
            routed_as(shift, false)
        );
    }

    #[test]
    fn win_ctrl_right_still_acts_in_the_open_overview() {
        let mut seen = Seen::new();
        assert_eq!(
            win_with(&mut seen, &[LCTRL], VK_RIGHT),
            Verdict::Act(Chord::SpaceRight)
        );
    }

    #[test]
    fn ctrl_shift_esc_passes_in_the_open_overview() {
        let mut seen = Seen::new();
        seen.event(LCTRL, false, false, OPEN_ALL);
        seen.event(LSHIFT, false, false, OPEN_ALL);
        assert_eq!(seen.event(VK_ESCAPE, false, false, OPEN_ALL), Verdict::Pass);
        assert_eq!(seen.event(VK_ESCAPE, true, false, OPEN_ALL), Verdict::Pass);
    }

    #[test]
    fn plain_esc_is_still_the_open_overviews() {
        let mut seen = Seen::new();
        assert_eq!(
            seen.event(VK_ESCAPE, false, false, OPEN_ALL),
            routed_as(NONE, false)
        );
        let ctrl = Held { ctrl: true, ..NONE };
        let mut seen = Seen::new();
        seen.event(LCTRL, false, false, OPEN_ALL);
        assert_eq!(
            seen.event(VK_ESCAPE, false, false, OPEN_ALL),
            routed_as(ctrl, false)
        );
    }

    #[test]
    fn alt_tab_is_still_handed_over_after_a_win_shortcut() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], 0x52), Verdict::Pass);
        assert_eq!(seen.event(0x52, true, false, OPEN_ALL), Verdict::Pass);
        assert_eq!(seen.event(LWIN, true, false, OPEN_ALL), Verdict::Pass);
        assert_eq!(
            seen.event(LALT, false, false, OPEN_ALL),
            routed_as(NONE, false)
        );
        assert_eq!(
            seen.event(VK_TAB, false, false, OPEN_ALL),
            Verdict::HandOver { alt: LALT }
        );
    }

    #[test]
    fn a_passed_win_shortcut_keeps_its_repeats_and_up_on_windows() {
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], 0x52), Verdict::Pass);
        assert_eq!(seen.event(0x52, false, false, OPEN_ALL), Verdict::Pass);
        // Win let go first: its repeats and up still go on.
        assert_eq!(seen.event(LWIN, true, false, OPEN_ALL), Verdict::Pass);
        assert_eq!(seen.event(0x52, false, false, OPEN_ALL), Verdict::Pass);
        assert_eq!(seen.event(0x52, true, false, OPEN_ALL), Verdict::Pass);
        // Nothing left behind: R alone is the overview's again.
        assert_eq!(
            seen.event(0x52, false, false, OPEN_ALL),
            routed_as(NONE, false)
        );
    }

    #[test]
    fn win_with_alt_the_overview_took_stays_the_overviews() {
        // Windows never saw that Alt: Win+Alt+R would reach it as Win+R.
        let mut seen = Seen::new();
        assert_eq!(
            seen.event(LALT, false, false, OPEN_ALL),
            routed_as(NONE, false)
        );
        let alt = Held { alt: true, ..WIN };
        assert_eq!(win_with(&mut seen, &[], 0x52), routed_as(alt, false));
    }

    #[test]
    fn alt_after_win_stays_the_overviews() {
        // Alt is the overview's whatever is held: a tap must not reach the app behind (its menu).
        let mut seen = Seen::new();
        assert_eq!(win_with(&mut seen, &[], LALT), routed_as(WIN, false));
        let alt = Held { alt: true, ..WIN };
        assert_eq!(
            seen.event(0x52, false, false, OPEN_ALL),
            routed_as(alt, false)
        );
        assert_eq!(
            seen.event(0x52, true, false, OPEN_ALL),
            routed_as(alt, true)
        );
        assert_eq!(
            seen.event(LALT, true, false, OPEN_ALL),
            routed_as(alt, true)
        );
    }

    #[test]
    fn keys_taken_before_a_lock_are_forgotten_at_unlock() {
        let mut seen = Seen::new();
        // Alt and L went to the open overview; their ups came on the secure desktop, unseen.
        assert_eq!(seen.event(LALT, false, false, OPEN), routed_as(NONE, false));
        let alt = Held { alt: true, ..NONE };
        assert_eq!(seen.event(0x4C, false, false, OPEN), routed_as(alt, false));
        // Unlocked, the overview closed by the lock, the hook set again.
        seen.forget_taken();
        seen.still(|_| false);
        // The next L is typed, not eaten, and Alt no longer counts held.
        assert_eq!(seen.event(0x4C, false, false, ALL), Verdict::Pass);
        assert_eq!(seen.event(0x4C, true, false, ALL), Verdict::Pass);
        seen.event(LWIN, false, false, ALL);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
    }

    #[test]
    fn a_routed_key_fits_in_a_wparam() {
        let key = Routed {
            vk: 0xA4,
            up: true,
            repeat: false,
            held: Held {
                win: true,
                ctrl: false,
                alt: true,
                shift: true,
            },
        };
        assert_eq!(Routed::from_wparam(key.to_wparam()), key);
        let plain = Routed {
            vk: 0x1B,
            up: false,
            repeat: true,
            held: NONE,
        };
        assert_eq!(Routed::from_wparam(plain.to_wparam()), plain);
    }

    #[test]
    fn keys_let_go_unseen_are_no_longer_down() {
        let mut seen = Seen::new();
        seen.event(LWIN, false, false, ALL);
        seen.event(LSHIFT, false, false, ALL);
        assert_eq!(seen.event(VK_TAB, false, false, ALL), Verdict::Pass);
        // Shift and Tab went up unseen.
        seen.still(|vk| vk == LWIN);
        assert_eq!(
            seen.event(VK_TAB, false, false, ALL),
            Verdict::Act(Chord::Mission)
        );
    }

    #[test]
    fn a_key_let_go_unseen_is_dropped() {
        let mut down = Down::default();
        down.note(0x5B, false);
        down.note(0xA4, false); // left Alt
        // Windows says only Alt is down (Win went up on the secure desktop).
        let down = down.still(|vk| vk == 0x12, Keys::new());
        assert_eq!(down.held(), Held { alt: true, ..NONE });
        assert_eq!(down.still(|_| false, Keys::new()).held(), NONE);
        // The hook swallowed left Alt: Windows never saw it, and it stays.
        let mut swallowed = Keys::new();
        swallowed.set(0xA4, true);
        assert_eq!(
            down.still(|_| false, swallowed).held(),
            Held { alt: true, ..NONE }
        );
    }

    const TV: ShellWindow = ShellWindow {
        class: "XamlExplorerHostIslandWindow",
        explorer: true,
        band: Some(5),
        thread: Some("MultitaskingView"),
        title: "Task View",
    };

    #[test]
    fn only_task_view_is_task_view() {
        let tv = TV;
        assert!(is_task_view(tv));
        assert!(!is_task_view(ShellWindow {
            band: Some(16),
            title: "Task Switching",
            ..tv
        })); // Alt+Tab
        assert!(!is_task_view(ShellWindow {
            band: Some(7),
            ..tv
        })); // desktop switcher flyout
        assert!(!is_task_view(ShellWindow {
            thread: Some("Snap"),
            ..tv
        }));
        assert!(!is_task_view(ShellWindow {
            explorer: false,
            ..tv
        }));
        assert!(is_task_view(ShellWindow {
            band: None,
            thread: None,
            ..tv
        }));
        assert!(!is_task_view(ShellWindow {
            band: None,
            thread: None,
            title: "Task Switching",
            ..tv
        }));
        assert!(!is_task_view(ShellWindow {
            class: "wingspan-overview",
            ..tv
        }));
    }

    #[test]
    fn an_unknown_thread_leaves_the_title_to_decide() {
        let tv = TV;
        assert!(is_task_view(ShellWindow { thread: None, ..tv }));
        assert!(!is_task_view(ShellWindow {
            thread: None,
            title: "Snap Assist",
            ..tv
        }));
        assert!(!is_task_view(ShellWindow {
            band: Some(16),
            thread: None,
            ..tv
        }));
    }

    #[test]
    fn task_view_is_in_front_on_any_of_its_hosts() {
        // Two screens: host 0xc032c shows first, 0x90326 gets the foreground (25H2, VM B).
        let hosts = [0xc032c, 0x90326];
        assert!(task_view_in_front(&hosts, &0x90326, true));
        assert!(task_view_in_front(&hosts, &0xc032c, true));
        // Hidden or cloaked, or another window, or another Task View's host.
        assert!(!task_view_in_front(&hosts, &0x90326, false));
        assert!(!task_view_in_front(&hosts, &0x2d0352, true));
        assert!(!task_view_in_front(&hosts[..1], &0x90326, true));
    }

    #[test]
    fn task_view_is_gone_once_no_host_shows() {
        // After Esc the front host hides; the foreground passes to ForegroundStaging while the other still shows.
        assert!(!task_view_gone(&[false, true]));
        assert!(task_view_gone(&[false, false]));
        assert!(!task_view_gone(&[true]));
    }

    #[test]
    fn hosts_that_show_together_are_one_task_view() {
        let ms = Duration::from_millis;
        // The second host came 209 ms after the first on VM B.
        assert!(same_task_view(false, ms(209)));
        assert!(same_task_view(false, ms(1000)));
        assert!(!same_task_view(false, ms(1001)));
        // A host already counted, coming to the front later.
        assert!(same_task_view(true, ms(4000)));
    }

    #[test]
    fn task_view_is_replaced_unless_paused_or_just_after_the_desktop() {
        assert_eq!(on_task_view(false, None), OnTaskView::Leave);
        assert_eq!(on_task_view(true, None), OnTaskView::Replace);
        assert_eq!(
            on_task_view(true, Some(Duration::from_millis(999))),
            OnTaskView::DismissOnly
        );
        assert_eq!(
            on_task_view(true, Some(Duration::from_millis(1001))),
            OnTaskView::Replace
        );
        assert_eq!(
            on_task_view(false, Some(Duration::from_millis(10))),
            OnTaskView::Leave
        );
        assert_eq!(DESKTOP_BUG, Duration::from_millis(1000));
    }
}
