//! Changes of start at login while wingspan runs, each on its own thread, one at a time.

use std::sync::atomic::{AtomicBool, Ordering};

/// The turn ends when its thread drops it (a panic too): a lost message never blocks later ones.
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

    /// A change has the turn now.
    pub fn taken(&self) -> bool {
        self.0.load(Ordering::Acquire)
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

/// The notification after turning start at login `on` or off, as the menu, the panel or the first-run question asked, failed; `now`: it is on all the same, from before.
pub fn failed_text(on: bool, now: bool, why: &str) -> String {
    if on && now {
        return format!("Start at login stays on from before, but could not be renewed: {why}");
    }
    format!(
        "Could not turn {} start at login: {why}",
        if on { "on" } else { "off" }
    )
}

/// A failed step for [`failed_text`]: Windows' reason, then the step, as its paths can be longer than a notification.
pub fn reason_first(why: impl std::fmt::Display, step: &str) -> String {
    format!("{why} ({step})")
}

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::cell::Cell;
    use std::sync::{Mutex, PoisonError};
    use std::thread;
    use std::time::Instant;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

    use super::super::question::quit_to_hand_over;
    use super::super::{disable, enable, file_differs, follow, is_enabled};
    use super::{OneAtATime, failed_text};
    use crate::{log, settings, tray};

    /// A background change of start at login is done; `wParam` is its [`Request`].
    pub const WM_AUTOSTART_DONE: u32 = WM_APP + 3;

    /// What asked for a change of start at login while wingspan runs.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::autostart) enum Request {
        /// The tray menu's `Start at login`.
        Menu = 1,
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
        static WINDOW: Cell<HWND> = Cell::new(HWND::default());
    }

    static CHANGE: OneAtATime = OneAtATime::new();

    /// Whether the change just made was to turn it on, and why it failed; [`on_done`] takes it.
    static FAILED: Mutex<Option<(bool, String)>> = Mutex::new(None);

    /// Call once wingspan's window exists, on its thread.
    pub fn set_window(window: HWND) {
        WINDOW.set(window);
    }

    /// Unless the registry matches already, makes it match in the background, with one log line.
    pub fn follow_file(want: bool) {
        if file_differs(want) {
            in_background(want, Request::File);
        }
    }

    /// True while a change of start at login runs in the background.
    pub fn changing() -> bool {
        CHANGE.taken()
    }

    /// Flips start at login in the background; the settings file then follows.
    pub fn toggle() {
        in_background(!is_enabled(), Request::Menu);
    }

    /// Windows may scan the new exe before freeing it (13 s once, in the VM): off the engine.
    pub(in crate::autostart) fn in_background(on: bool, request: Request) {
        let Some(turn) = CHANGE.take() else {
            log!("start at login: a change is still being made; this one is dropped");
            return;
        };
        let target = WINDOW.get().0 as isize;
        // If there is no thread, the closure is dropped, and the turn ends with it.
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
                        Err(e) => {
                            log!("start at login: cannot turn it {}: {e}", word(on));
                            *FAILED.lock().unwrap_or_else(PoisonError::into_inner) = Some((on, e));
                        }
                    }
                }
                // Done: the answer below may ask for the next change.
                drop(turn);
                // SAFETY: posting to wingspan's window; no pointers; harmless if it is gone.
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
            if request != Request::File {
                tray::notify(&failed_text(on, is_enabled(), &e.to_string()));
            }
        }
    }

    /// After a yes to the first-run question that worked, quits to hand over (`question::quit_to_hand_over`).
    pub(in crate::autostart) fn on_done(window: HWND, code: usize) {
        let now = is_enabled();
        let failed = FAILED.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((on, why)) = &failed {
            tray::notify(&failed_text(*on, now, why));
        }
        match Request::decode(code) {
            Some(Request::Menu) => settings::change(|s| {
                s.start_at_login = now;
                log!("menu: start_at_login={now}");
            }),
            Some(Request::FirstRunYes) => {
                if !now {
                    settings::change(|s| s.start_at_login = now);
                }
                // Failed: no copy to hand over to, so this one goes on.
                quit_to_hand_over(window, now && failed.is_none());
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
        assert!(!CHANGE.taken(), "nothing taken yet");
        let turn = CHANGE.take();
        assert!(turn.is_some(), "no change runs yet");
        assert!(CHANGE.taken(), "a change runs");
        assert!(CHANGE.take().is_none(), "one runs");
        drop(turn);
        assert!(!CHANGE.taken(), "its turn ended");
        let next = CHANGE.take();
        assert!(next.is_some(), "the one before is done");
    }

    #[test]
    fn a_failed_change_says_what_and_why() {
        assert_eq!(
            failed_text(true, false, "write the Run value: Access is denied."),
            "Could not turn on start at login: write the Run value: Access is denied."
        );
        assert_eq!(
            failed_text(false, true, "delete the Run value: Access is denied."),
            "Could not turn off start at login: delete the Run value: Access is denied."
        );
    }

    #[test]
    fn a_failed_yes_over_an_older_one_says_it_stays_on() {
        assert_eq!(
            failed_text(true, true, "Access is denied. (replace wingspan.exe)"),
            "Start at login stays on from before, but could not be renewed: Access is denied. (replace wingspan.exe)"
        );
    }

    #[test]
    fn long_paths_cut_no_reason_off_the_notification() {
        let path = format!(
            r"C:\Users\Ann Lee\{}wingspan.exe",
            r"a long folder\".repeat(20)
        );
        let step = format!("copy {path} to {path}.new");
        let text = failed_text(
            true,
            false,
            &reason_first("Access is denied. (os error 5)", &step),
        );
        // What `tray::notify` keeps: `szInfo` without its NUL.
        let shown: Vec<u16> = text.encode_utf16().take(255).collect();
        let shown = String::from_utf16_lossy(&shown);
        assert!(shown.contains("Access is denied. (os error 5)"), "{shown}");
        assert!(text.contains(&step), "the log keeps the paths: {text}");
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
