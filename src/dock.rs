//! The taskbar on a full-screen screen, as the Mac's Dock behaves: reveal, shell surfaces, journal; pure.

use crate::decide::Bounds;
use std::time::{Duration, Instant};

/// How long the pointer must rest on the bottom row before the taskbar shows.
pub const DWELL: Duration = Duration::from_millis(500);
/// How long the pointer must be away before the taskbar goes again.
pub const HIDE_AFTER: Duration = Duration::from_millis(300);
/// How often the pointer is polled while a screen is hidden.
pub const POLL: Duration = Duration::from_millis(30);

/// Where a screen's taskbar is in its reveal cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reveal {
    #[default]
    Hidden,
    Dwelling(Instant),
    Shown,
    Leaving(Instant),
}

/// What to do to the taskbar now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Show,
    Hide,
}

/// Whether the point is on the monitor's last pixel row.
pub fn at_bottom_edge(x: i32, y: i32, monitor: Bounds) -> bool {
    inside(x, y, monitor) && y == monitor.bottom - 1
}

/// Whether the point is in the area; right and bottom are exclusive.
pub fn inside(x: i32, y: i32, area: Bounds) -> bool {
    x >= area.left && x < area.right && y >= area.top && y < area.bottom
}

/// One poll of the reveal cycle: the next state and any change to make.
pub fn step(state: Reveal, at_edge: bool, keep: bool, now: Instant) -> (Reveal, Option<Change>) {
    match state {
        Reveal::Hidden if at_edge => (Reveal::Dwelling(now), None),
        Reveal::Hidden => (Reveal::Hidden, None),
        Reveal::Dwelling(_) if !at_edge => (Reveal::Hidden, None),
        Reveal::Dwelling(t) if now.saturating_duration_since(t) >= DWELL => {
            (Reveal::Shown, Some(Change::Show))
        }
        Reveal::Dwelling(t) => (Reveal::Dwelling(t), None),
        Reveal::Shown if at_edge || keep => (Reveal::Shown, None),
        Reveal::Shown => (Reveal::Leaving(now), None),
        Reveal::Leaving(_) if at_edge || keep => (Reveal::Shown, None),
        Reveal::Leaving(t) if now.saturating_duration_since(t) >= HIDE_AFTER => {
            (Reveal::Hidden, Some(Change::Hide))
        }
        Reveal::Leaving(t) => (Reveal::Leaving(t), None),
    }
}

/// Whether wingspan ends after a show-all of `why`; a sign-out can still be called off, and wingspan then runs on.
pub fn ends_after(why: &str) -> bool {
    matches!(why, "quit" | "update")
}

/// Whether a foreground window is a shell surface opened from the taskbar.
pub fn keeps_taskbar(exe: &str, class: &str) -> bool {
    let is = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    if [
        "StartMenuExperienceHost.exe",
        "SearchHost.exe",
        "ShellExperienceHost.exe",
    ]
    .iter()
    .any(|e| is(exe, e))
    {
        return true;
    }
    is(exe, "explorer.exe")
        && [
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "TopLevelWindowForOverflowXamlIsland",
            "NotifyIconOverflowWindow",
        ]
        .iter()
        .any(|c| is(class, c))
}

/// A window wingspan has marked as full screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marked {
    pub hwnd: isize,
    pub pid: u32,
    /// The value of the app's own `NonRudeHWND`, off the window while it is marked; 0 if it had none.
    pub non_rude: isize,
}

/// The journal line written before a mark; handles and values as unsigned hex, so every one reads back.
pub fn journal_line(m: Marked) -> String {
    let mark = format!("mark {:#x} {}", m.hwnd as usize, m.pid);
    match m.non_rude {
        0 => mark,
        value => format!("{mark} nonrude={:#x}", value as usize),
    }
}

/// Every well-formed `mark 0x<hex> <decimal>[ nonrude=0x<hex>]` line; anything else is skipped.
pub fn parse_journal(text: &str) -> Vec<Marked> {
    text.lines().filter_map(parse_line).collect()
}

/// The line of a window about to be marked; `now` is its `NonRudeHWND` (0: none), which replaces the value known before.
pub fn claimed(known: Option<Marked>, hwnd: isize, pid: u32, now: isize) -> Marked {
    let non_rude = match now {
        0 => known.map_or(0, |m| m.non_rude),
        value => value,
    };
    Marked {
        hwnd,
        pid,
        non_rude,
    }
}

/// The value to put back at the unmark, if any: one the app has set by now stays, and an app in its own full screen (F11: no `framed`) sets it itself.
pub fn to_put_back(m: Marked, now: isize, framed: bool) -> Option<isize> {
    (m.non_rude != 0 && now == 0 && framed).then_some(m.non_rude)
}

/// Unmarks the lines `which` picks: (unmarks that took, lines kept); a gone or reused window's line goes uncalled.
pub fn replay(
    lines: &[Marked],
    which: impl Fn(Marked) -> bool,
    pid_now: impl Fn(isize) -> Option<u32>,
    mut unmark: impl FnMut(Marked) -> bool,
) -> (usize, Vec<Marked>) {
    let (mut took, mut kept, mut tried) = (0, Vec::new(), Vec::new());
    for &m in lines {
        if !which(m) {
            kept.push(m);
        } else if !tried.contains(&m) {
            tried.push(m);
            if pid_now(m.hwnd) == Some(m.pid) {
                if unmark(m) {
                    took += 1;
                } else {
                    kept.push(m);
                }
            }
        }
    }
    (took, kept)
}

fn parse_line(line: &str) -> Option<Marked> {
    let mut parts = line.split(' ');
    let (mark, hwnd, pid) = (parts.next()?, parts.next()?, parts.next()?);
    let non_rude = match parts.next() {
        None => 0,
        Some(value) => hex(value.strip_prefix("nonrude=")?)?,
    };
    if mark != "mark" || parts.next().is_some() {
        return None;
    }
    Some(Marked {
        hwnd: hex(hwnd)?,
        pid: pid.parse().ok()?,
        non_rude,
    })
}

fn hex(text: &str) -> Option<isize> {
    usize::from_str_radix(text.strip_prefix("0x")?, 16)
        .ok()
        .map(|n| n as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_edge_is_the_last_row_only() {
        let primary = Bounds {
            left: 0,
            top: 0,
            right: 1024,
            bottom: 768,
        };
        let left = Bounds {
            left: -1024,
            top: 0,
            right: 0,
            bottom: 768,
        };
        assert!(at_bottom_edge(512, 767, primary));
        assert!(!at_bottom_edge(512, 766, primary));
        assert!(!at_bottom_edge(1024, 767, primary)); // right is exclusive
        assert!(!at_bottom_edge(512, 768, primary)); // a screen below's top row
        assert!(at_bottom_edge(-1, 767, left));
        assert!(!at_bottom_edge(0, 767, left));
    }

    #[test]
    fn reveal_needs_a_dwell() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(
            step(Reveal::Hidden, true, false, t),
            (Reveal::Dwelling(t), None)
        );
        assert_eq!(
            step(Reveal::Dwelling(t), true, false, t + ms(499)),
            (Reveal::Dwelling(t), None)
        );
        assert_eq!(
            step(Reveal::Dwelling(t), true, false, t + ms(500)),
            (Reveal::Shown, Some(Change::Show))
        );
        assert_eq!(
            step(Reveal::Dwelling(t), false, false, t + ms(400)),
            (Reveal::Hidden, None)
        );
        // Over the hidden taskbar's place but not at the edge: nothing.
        assert_eq!(step(Reveal::Hidden, false, true, t), (Reveal::Hidden, None));
    }

    #[test]
    fn reveal_goes_after_the_pointer_leaves() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(step(Reveal::Shown, false, true, t), (Reveal::Shown, None));
        assert_eq!(step(Reveal::Shown, true, false, t), (Reveal::Shown, None)); // the edge row is the taskbar's
        assert_eq!(
            step(Reveal::Shown, false, false, t),
            (Reveal::Leaving(t), None)
        );
        assert_eq!(
            step(Reveal::Leaving(t), false, false, t + ms(299)),
            (Reveal::Leaving(t), None)
        );
        assert_eq!(
            step(Reveal::Leaving(t), false, true, t + ms(200)),
            (Reveal::Shown, None)
        );
        assert_eq!(
            step(Reveal::Leaving(t), false, false, t + ms(300)),
            (Reveal::Hidden, Some(Change::Hide))
        );
    }

    #[test]
    fn a_sign_out_called_off_leaves_the_taskbar_to_wingspan() {
        for why in ["menu", "shell restart", "session end"] {
            assert!(!ends_after(why), "{why}");
        }
        for why in ["quit", "update"] {
            assert!(ends_after(why), "{why}");
        }
    }

    #[test]
    fn shell_surfaces_keep_the_taskbar() {
        for (exe, class) in [
            ("StartMenuExperienceHost.exe", "Windows.UI.Core.CoreWindow"),
            ("searchhost.exe", "Windows.UI.Core.CoreWindow"),
            ("ShellExperienceHost.exe", "Windows.UI.Core.CoreWindow"),
            ("explorer.exe", "Shell_TrayWnd"),
            ("explorer.exe", "Shell_SecondaryTrayWnd"),
            ("explorer.exe", "TopLevelWindowForOverflowXamlIsland"),
            ("explorer.exe", "NotifyIconOverflowWindow"),
        ] {
            assert!(keeps_taskbar(exe, class), "{exe} {class}");
        }
        for (exe, class) in [
            ("explorer.exe", "CabinetWClass"),
            ("notepad.exe", "Notepad"),
            ("", ""),
        ] {
            assert!(!keeps_taskbar(exe, class), "{exe} {class}");
        }
    }

    fn plain(hwnd: isize, pid: u32) -> Marked {
        Marked {
            hwnd,
            pid,
            non_rude: 0,
        }
    }

    #[test]
    fn journal_carries_the_apps_own_value() {
        for value in [1, 0x7fff, -1] {
            let m = Marked {
                non_rude: value,
                ..plain(0x1a2b, 4321)
            };
            assert_eq!(parse_journal(&journal_line(m)), vec![m]);
        }
        let one = Marked {
            non_rude: 1,
            ..plain(0x1a2b, 4321)
        };
        assert_eq!(journal_line(one), "mark 0x1a2b 4321 nonrude=0x1");
    }

    #[test]
    fn the_apps_last_value_is_the_one_put_back() {
        let first = claimed(None, 0x10, 7, 1);
        assert_eq!(first.non_rude, 1);
        // Marked again with the property still off: the value stays known.
        assert_eq!(claimed(Some(first), 0x10, 7, 0), first);
        // The app set it again in between.
        assert_eq!(claimed(Some(first), 0x10, 7, 5).non_rude, 5);
        assert_eq!(claimed(None, 0x10, 7, 0), plain(0x10, 7));

        assert_eq!(to_put_back(first, 0, true), Some(1));
        assert_eq!(to_put_back(first, 5, true), None);
        assert_eq!(to_put_back(first, 1, true), None);
        assert_eq!(to_put_back(plain(0x10, 7), 0, true), None);
        // File Explorer in its own F11 took it off itself, and sets it when F11 ends.
        assert_eq!(to_put_back(first, 0, false), None);
    }

    #[test]
    fn journal_round_trips_and_skips_bad_lines() {
        let a = plain(0x1a2b, 4321);
        let b = plain(0x10, 7);
        assert_eq!(journal_line(a), "mark 0x1a2b 4321");
        let text = format!(
            "{}\r\nmark zz 1\nmark 0x10\nlower 0x5\nmark 0x5 6 nonr\nmark 0x5 6 nonrude=1\nmark 0x5 6 nonrude=0x1 7\n\n{}\n",
            journal_line(a),
            journal_line(b)
        );
        assert_eq!(parse_journal(&text), vec![a, b]);
        assert_eq!(parse_journal(""), vec![]);
    }

    #[test]
    fn journal_round_trips_a_high_bit_handle() {
        let m = plain(-0x10, 7);
        let line = journal_line(m);
        assert_eq!(line, format!("mark {:#x} 7", usize::MAX - 0xf));
        assert_eq!(parse_journal(&line), vec![m]);
        let top = plain(isize::MIN, 1);
        assert_eq!(parse_journal(&journal_line(top)), vec![top]);
    }

    #[test]
    fn replay_keeps_only_live_lines_whose_unmark_failed() {
        let m = plain;
        // 0x10 unmarks, 0x20 fails, 0x30 is gone, 0x40 is reused by pid 99, 0x50 is not picked.
        let lines = [
            m(0x10, 1),
            m(0x20, 2),
            m(0x30, 3),
            m(0x40, 4),
            m(0x50, 5),
            m(0x20, 2),
            m(0x10, 1),
        ];
        let pid_now = |hwnd| match hwnd {
            0x30 => None,
            0x40 => Some(99),
            h => Some((h / 0x10) as u32),
        };
        let mut calls = Vec::new();
        let (took, kept) = replay(
            &lines,
            |m| m.hwnd != 0x50,
            pid_now,
            |m| {
                calls.push(m.hwnd);
                m.hwnd != 0x20
            },
        );
        assert_eq!(took, 1);
        assert_eq!(kept, vec![m(0x20, 2), m(0x50, 5)]);
        assert_eq!(calls, vec![0x10, 0x20]);
        // An unmark of one window leaves every other line alone.
        let (took, kept) = replay(&lines, |m| m.hwnd == 0x10, pid_now, |_| true);
        assert_eq!(took, 1);
        assert_eq!(
            kept,
            vec![m(0x20, 2), m(0x30, 3), m(0x40, 4), m(0x50, 5), m(0x20, 2)]
        );
        assert_eq!(replay(&[], |_| true, pid_now, |_| true), (0, vec![]));
    }

    #[test]
    fn inside_excludes_right_and_bottom() {
        let area = Bounds {
            left: 10,
            top: 20,
            right: 30,
            bottom: 40,
        };
        assert!(inside(10, 20, area));
        assert!(inside(29, 39, area));
        assert!(!inside(30, 39, area));
        assert!(!inside(29, 40, area));
        assert!(!inside(9, 20, area));
        assert!(!inside(10, 19, area));
    }
}
