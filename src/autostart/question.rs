//! The first-run question (PRD section 6), on its own thread; the answer is saved at once, so it is asked once.

pub const QUESTION_TITLE: &str = "wingspan";

pub const QUESTION: &str =
    "Start wingspan when you sign in?\nYou can change this later from the tray icon.";

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::cell::Cell;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW, PostMessageW, WM_APP, WM_CLOSE,
    };
    use windows::core::HSTRING;

    use super::super::change::{self, Request};
    use super::super::{installed_path, registered, should_hand_over, text};
    use super::{QUESTION, QUESTION_TITLE};
    use crate::{log, settings};

    /// The first-run answer, posted by the asking thread: `wParam` 1 for yes, 0 for no.
    pub const WM_FIRST_RUN: u32 = WM_APP + 2;

    thread_local! {
        /// wingspan quits to hand over (see [`quit_to_hand_over`]).
        static HAND_OVER_AT_QUIT: Cell<bool> = const { Cell::new(false) };
    }

    /// On its own thread, so the message box's modal loop never runs wingspan's handlers inside another.
    pub fn ask_if_first_run(window: HWND) {
        if settings::path().exists() {
            return;
        }
        log!("first run: asking whether to start at sign-in");
        let target = window.0 as isize;
        let asked = std::thread::Builder::new()
            .name("first-run".to_owned())
            .spawn(move || {
                // SAFETY: plain calls; the strings outlive them; an ownerless message box on this thread.
                let answer = unsafe {
                    MessageBoxW(
                        HWND::default(),
                        &HSTRING::from(QUESTION),
                        &HSTRING::from(QUESTION_TITLE),
                        MB_YESNO | MB_SETFOREGROUND | MB_TOPMOST,
                    )
                };
                if answer.0 == 0 {
                    log!(
                        "first run: the question cannot be shown: {}; it comes again at the next start",
                        windows::core::Error::from_win32()
                    );
                    return;
                }
                let yes = usize::from(answer == IDYES);
                // SAFETY: posting to wingspan's window; no pointers; fails harmlessly if the window is gone.
                let _ = unsafe {
                    PostMessageW(
                        HWND(target as *mut _),
                        WM_FIRST_RUN,
                        WPARAM(yes),
                        LPARAM(0),
                    )
                };
            });
        if let Err(e) = asked {
            log!("first run: cannot ask: no thread: {e}; it comes again at the next start");
        }
    }

    /// Turns start at login on (yes) or off if a `Run` value is there (no), and writes the file at once.
    pub(in crate::autostart) fn on_answer(yes: bool) {
        log!(
            "first run: start at login? {}",
            if yes { "yes" } else { "no" }
        );
        // The answer's own change first: if writing the file takes a hand edit with it, `Run` is already moving.
        if yes {
            change::in_background(true, Request::FirstRunYes);
        } else if registered().is_some() {
            change::in_background(false, Request::FirstRunNo);
        }
        settings::change(|s| s.start_at_login = yes);
    }

    /// Quits as `Quit` does (rule 8); `main` hands over after the message loop, off the event engine.
    pub(in crate::autostart) fn quit_to_hand_over(window: HWND, on: bool) {
        let installed = installed_path();
        let Ok(current) = super::super::current_exe() else {
            return;
        };
        if !should_hand_over(on, &text(&current), &text(&installed)) {
            return;
        }
        log!(
            "hand-over: wingspan quits, then starts {} (it runs from {})",
            installed.display(),
            current.display()
        );
        HAND_OVER_AT_QUIT.set(true);
        // SAFETY: posting to wingspan's own window.
        if let Err(e) = unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            HAND_OVER_AT_QUIT.set(false);
            log!("hand-over: cannot quit: {e}; carrying on from here");
        }
    }

    /// Then `main`, once the message loop has ended, calls `autostart::hand_over`.
    pub fn hands_over_at_quit() -> bool {
        HAND_OVER_AT_QUIT.get()
    }
}
