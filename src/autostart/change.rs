//! Changes of start at login while wingspan runs: the tray's tick, the
//! first-run question's answer and a hand edit of the settings file. Each
//! is made on a thread of its own, one at a time, and its end is posted to
//! wingspan's window ([`WM_AUTOSTART_DONE`]), which then has the settings
//! file follow what happened.
//!
//! The turn ([`OneAtATime`]) has no Windows imports and is tested on any
//! host.

use std::sync::atomic::{AtomicBool, Ordering};

/// One change of start at login at a time: [`OneAtATime::take`] gives the
/// turn to the change about to be made. The turn belongs to the thread
/// that makes the change and ends when that thread drops it, however the
/// thread ends (a panic too), not when a message saying it is done
/// arrives: a lost message cannot leave every later change refused.
pub struct OneAtATime(AtomicBool);

/// A turn from [`OneAtATime::take`]; dropping it ends the turn.
pub struct Turn(&'static AtomicBool);

impl OneAtATime {
    pub const fn new() -> Self {
        OneAtATime(AtomicBool::new(false))
    }

    /// The turn, or `None` while another change has it.
    pub fn take(&'static self) -> Option<Turn> {
        (!self.0.swap(true, Ordering::AcqRel)).then_some(Turn(&self.0))
    }
}

impl Default for OneAtATime {
    fn default() -> Self {
        OneAtATime::new()
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::cell::Cell;
    use std::thread;
    use std::time::Instant;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

    use super::super::question::quit_to_hand_over;
    use super::super::{disable, enable, file_differs, follow, is_enabled};
    use super::OneAtATime;
    use crate::{log, settings};

    /// A change of start at login made on a thread of its own is done
    /// (see [`in_background`]): `wParam` says what asked for it (a
    /// [`Request`]).
    pub const WM_AUTOSTART_DONE: u32 = WM_APP + 3;

    /// What asked for a change of start at login while wingspan runs.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::autostart) enum Request {
        /// The tray menu's `Start at login`.
        Menu = 1,
        /// A yes to the first-run question.
        FirstRunYes = 2,
        /// A no to the first-run question, with a `Run` value there.
        FirstRunNo = 3,
        /// A hand edit of the settings file.
        File = 4,
    }

    impl Request {
        fn decode(code: usize) -> Option<Request> {
            [
                Request::Menu,
                Request::FirstRunYes,
                Request::FirstRunNo,
                Request::File,
            ]
            .into_iter()
            .find(|r| *r as usize == code)
        }
    }

    thread_local! {
        /// wingspan's window (see [`set_window`]).
        static WINDOW: Cell<HWND> = Cell::new(HWND::default());
    }

    /// The change of start at login being made on its own thread, if any
    /// (see [`in_background`]).
    static CHANGE: OneAtATime = OneAtATime::new();

    /// Remembers wingspan's window, on this thread, for the answers of
    /// changes made on other threads. Call once it exists.
    pub fn set_window(window: HWND) {
        WINDOW.set(window);
    }

    /// Settings read from the file (a hand edit, or the file read when
    /// wingspan turns ready: see `settings::apply_from_file`) say start at
    /// login is `want`: unless the registry matches already, it is made to
    /// match, on a thread of its own (see [`in_background`]), with one log
    /// line.
    pub fn follow_file(want: bool) {
        if file_differs(want) {
            in_background(want, Request::File);
        }
    }

    /// `Start at login` from the tray menu: on if it is off, off if it is
    /// on, in the background (see [`in_background`]); then the settings
    /// file follows what it is (`menu: start_at_login=…`).
    pub fn toggle() {
        in_background(!is_enabled(), Request::Menu);
    }

    /// Turns start at login `on` or off (see `enable`, `disable`) on a
    /// thread of its own, then posts [`WM_AUTOSTART_DONE`] to wingspan's
    /// window for `request`. Copying the exe and writing the registry are
    /// quick, but Windows may scan the new exe before it lets go of it
    /// (once measured at 13 s in the test VM); meanwhile the event engine
    /// keeps running. One change at a time: a request while one is being
    /// made is logged and dropped. The thread ends its turn itself, before
    /// it posts, so neither a lost message nor a thread that dies leaves
    /// later changes refused.
    pub(in crate::autostart) fn in_background(on: bool, request: Request) {
        let Some(turn) = CHANGE.take() else {
            log!("start at login: a change is still being made; this one is dropped");
            return;
        };
        let target = WINDOW.get().0 as isize;
        // If there is no thread, the closure is dropped, and the turn ends
        // with it.
        let spawned = thread::Builder::new()
            .name("start-at-login".to_owned())
            .spawn(move || {
                let began = Instant::now();
                if request == Request::File {
                    follow(on);
                } else {
                    match if on { enable() } else { disable() } {
                        Ok(()) => log!(
                            "start at login: turned {} in {} ms",
                            word(on),
                            began.elapsed().as_millis()
                        ),
                        Err(e) => log!("start at login: cannot turn it {}: {e}", word(on)),
                    }
                }
                // Done: the answer below may ask for the next change.
                drop(turn);
                // SAFETY: posting to wingspan's window; no pointers. Fails
                // harmlessly if the window is gone.
                let _ = unsafe {
                    PostMessageW(
                        HWND(target as *mut _),
                        WM_AUTOSTART_DONE,
                        WPARAM(request as usize),
                        LPARAM(0),
                    )
                };
            });
        if let Err(e) = spawned {
            log!("start at login: no thread to change it: {e}");
        }
    }

    /// The end of a change made on its own thread ([`WM_AUTOSTART_DONE`],
    /// `code` the [`Request`]): the settings file follows the registry for
    /// the menu's change, and for a yes to the first-run question if turning
    /// it on failed; after that yes, wingspan quits to hand over to the
    /// installed copy (see `question::quit_to_hand_over`).
    pub(in crate::autostart) fn on_done(window: HWND, code: usize) {
        let now = is_enabled();
        match Request::decode(code) {
            Some(Request::Menu) => settings::change(|s| {
                s.start_at_login = now;
                log!("menu: start_at_login={now}");
            }),
            Some(Request::FirstRunYes) => {
                if !now {
                    settings::change(|s| s.start_at_login = now);
                }
                quit_to_hand_over(window, now);
            }
            Some(Request::FirstRunNo) if now => settings::change(|s| s.start_at_login = now),
            _ => {}
        }
    }

    fn word(on: bool) -> &'static str {
        if on { "on" } else { "off" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_change_at_a_time() {
        static CHANGE: OneAtATime = OneAtATime::new();
        let turn = CHANGE.take();
        assert!(turn.is_some(), "no change runs yet");
        assert!(CHANGE.take().is_none(), "one runs");
        drop(turn);
        let next = CHANGE.take();
        assert!(next.is_some(), "the one before is done");
    }

    #[test]
    fn a_worker_ends_its_turn_even_when_it_panics() {
        static CHANGE: OneAtATime = OneAtATime::new();
        let turn = CHANGE.take().expect("no change runs yet");
        let worker = std::thread::spawn(move || {
            let _turn = turn;
            panic!("the change failed badly");
        });
        assert!(worker.join().is_err(), "the worker panicked");
        assert!(CHANGE.take().is_some(), "its turn ended with it");
    }
}
