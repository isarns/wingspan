//! The first-run question (PRD section 6): asked once, on the first run,
//! with a plain yes/no, on a thread of its own. A yes turns start at login
//! on in the background (see `change`) and then quits to hand over to the
//! installed copy; a no turns it off if a `Run` value is there. Either way
//! the settings file is written at once, so the question never comes again.

/// The first-run question's title.
pub const QUESTION_TITLE: &str = "wingspan";

/// The first-run question.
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

    /// The first-run question's answer, posted to wingspan's window by the
    /// thread that asks it: `wParam` 1 for yes, 0 for no (see
    /// `autostart::handle`).
    pub const WM_FIRST_RUN: u32 = WM_APP + 2;

    thread_local! {
        /// wingspan quits to hand over (see [`quit_to_hand_over`]).
        static HAND_OVER_AT_QUIT: Cell<bool> = const { Cell::new(false) };
    }

    /// The first-run question, once wingspan is ready, if there is no
    /// settings file (the first run): `Start wingspan when you sign in?`,
    /// yes or no, in a plain message box titled `wingspan`.
    ///
    /// It is asked on a thread of its own: the message box's modal loop
    /// then pumps only that thread's messages, so wingspan's thread keeps
    /// running its own loop (the window events, the timers, the tray),
    /// and no handler of wingspan's window ever runs inside another. The
    /// thread touches none of wingspan's state: it posts the answer to
    /// `window` ([`WM_FIRST_RUN`], see `autostart::handle`). If wingspan
    /// quits first, the process ends with the question still open: no
    /// answer, no settings file, and the question comes again at the next
    /// start.
    pub fn ask_if_first_run(window: HWND) {
        if settings::path().exists() {
            return;
        }
        log!("first run: asking whether to start at sign-in");
        let target = window.0 as isize;
        let asked = std::thread::Builder::new()
            .name("first-run".to_owned())
            .spawn(move || {
                // SAFETY: plain calls; the strings outlive them. A message
                // box with no owner, on this thread.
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
                // SAFETY: posting to wingspan's window; no pointers. Fails
                // harmlessly if the window is gone.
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

    /// The answer ([`WM_FIRST_RUN`], `yes` or no): start at login is turned
    /// on (yes) or, if a `Run` value is there, off (no), in the background,
    /// and the settings file is written at once with what the user chose,
    /// so the question never comes again. Once a yes is done (see
    /// `change`), the file follows the registry (if turning it on failed),
    /// and wingspan quits to hand over to the installed copy (see
    /// [`quit_to_hand_over`]).
    pub(in crate::autostart) fn on_answer(yes: bool) {
        log!(
            "first run: start at login? {}",
            if yes { "yes" } else { "no" }
        );
        // The answer's own change first: if writing the file takes a hand
        // edit with it (see `settings::change`), the `Run` value is already
        // on its way to what the file will say.
        if yes {
            change::in_background(true, Request::FirstRunYes);
        } else if registered().is_some() {
            change::in_background(false, Request::FirstRunNo);
        }
        settings::change(|s| s.start_at_login = yes);
    }

    /// After a yes to the first-run question: if start at login is `on` and
    /// this is not the installed copy, wingspan quits as `Quit` does (rule
    /// 8), and once its message loop has ended, `main` hands over (see
    /// [`hands_over_at_quit`], `autostart::hand_over`). Nothing else is done
    /// here: reading the installed copy's version and starting it happen
    /// then, off the event engine, and the new copy starts only once this
    /// one has stopped working, so it never has to wait for it.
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

    /// Whether wingspan quit to hand over to the installed copy (see
    /// [`quit_to_hand_over`]): then `main`, once the message loop has ended,
    /// calls `autostart::hand_over`.
    pub fn hands_over_at_quit() -> bool {
        HAND_OVER_AT_QUIT.get()
    }
}
