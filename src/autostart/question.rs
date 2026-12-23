//! The first-run question (PRD section 6), on its own thread; the answer is saved at once.

pub const QUESTION_TITLE: &str = "wingspan";

pub const QUESTION: &str =
    "Start wingspan when you sign in?\nYou can change this later from the tray icon.";

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, IDYES, IsWindowVisible,
        KillTimer, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_YESNO, MessageBoxW, PostMessageW,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetTimer, SetWindowPos, WM_APP, WM_CLOSE,
        WS_EX_TOPMOST,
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

    /// On its own thread, so the message box's modal loop never nests wingspan's handlers.
    pub fn ask_if_first_run(window: HWND) {
        if settings::path().exists() {
            return;
        }
        log!("first run: asking whether to start at sign-in");
        let target = window.0 as isize;
        let asked = std::thread::Builder::new()
            .name("first-run".to_owned())
            .spawn(move || {
                // SAFETY: a thread timer; the box's modal loop runs `on_tick` on this thread.
                let timer = unsafe { SetTimer(HWND::default(), 0, 50, Some(on_tick)) };
                // Not MB_TOPMOST: it does nothing without the right to the foreground (measured).
                // SAFETY: plain calls; the strings outlive them; an ownerless box on this thread.
                let answer = unsafe {
                    MessageBoxW(
                        HWND::default(),
                        &HSTRING::from(QUESTION),
                        &HSTRING::from(QUESTION_TITLE),
                        MB_YESNO | MB_SETFOREGROUND | MB_SYSTEMMODAL,
                    )
                };
                // SAFETY: the timer set above, stopped once.
                let _ = unsafe { KillTimer(HWND::default(), timer) };
                if answer.0 == 0 {
                    log!(
                        "first run: the question cannot be shown: {}; it comes again at the next start",
                        windows::core::Error::from_win32()
                    );
                    return;
                }
                let yes = usize::from(answer == IDYES);
                // SAFETY: posting to wingspan's window; no pointers; harmless if it is gone.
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

    /// Something may take the question off the top while it is open: put back here.
    unsafe extern "system" fn on_tick(_: HWND, _: u32, _: usize, _: u32) {
        // SAFETY: plain call; `topmost` runs on this thread.
        let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(topmost), LPARAM(0)) };
    }

    /// The log says once that the box was not topmost by itself.
    static TOLD: AtomicBool = AtomicBool::new(false);

    /// The asking thread has only the box.
    unsafe extern "system" fn topmost(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: plain queries and a z-order change of this thread's own window.
        unsafe {
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
            if IsWindowVisible(window).as_bool() && style & WS_EX_TOPMOST.0 == 0 {
                let set = SetWindowPos(
                    window,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                if !TOLD.swap(true, Ordering::Relaxed) {
                    match set {
                        Ok(()) => log!("first run: the question was not topmost; now it is"),
                        Err(e) => log!("first run: the question is not topmost and cannot be: {e}"),
                    }
                }
            }
        }
        TRUE
    }

    /// Start at login on (yes) or off if a `Run` value exists (no); the file is written at once.
    pub(in crate::autostart) fn on_answer(yes: bool) {
        log!(
            "first run: start at login? {}",
            if yes { "yes" } else { "no" }
        );
        // The answer's change first: if saving takes a hand edit along, `Run` is already moving.
        if yes {
            change::in_background(true, Request::FirstRunYes);
        } else if registered().is_some() {
            change::in_background(false, Request::FirstRunNo);
        }
        settings::change(|s| s.start_at_login = yes);
    }

    /// Quits as `Quit` does (rule 8); `main` hands over after the message loop, off the engine.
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
