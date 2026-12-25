//! Questions in a message box, each on a thread of its own; the one before old Windows desktops go.

/// Over every question.
pub const TITLE: &str = "wingspan";

/// Its buttons say [`CONTINUE`] and [`QUIT`]; it reads as well with `OK` and `Cancel`, should renaming them fail.
pub const FOLD_QUESTION: &str = "\
You have more than one Windows desktop. wingspan replaces Windows' virtual desktops with its own spaces, separate on each screen.

If you continue:
•  All your open windows stay open. Those on the other desktops go to wingspan's spaces.
•  The extra desktops and their names are removed. They do not come back when you quit wingspan.

If you quit now, your desktops and windows stay as they are.";

pub const CONTINUE: &str = "Continue";
pub const QUIT: &str = "Quit";

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::cell::Cell;

    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, IDCANCEL, IDOK,
        IsWindowVisible, KillTimer, MB_DEFBUTTON2, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND,
        MB_SYSTEMMODAL, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW, PostMessageW,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetDlgItemTextW, SetTimer, SetWindowPos, WM_APP,
        WS_EX_TOPMOST,
    };
    use windows::core::HSTRING;

    use super::{CONTINUE, FOLD_QUESTION, QUIT, TITLE};
    use crate::log;

    /// The answer about old desktops, posted by the asking thread: `wParam` 1 to continue, 0 to quit.
    pub const WM_FOLD: u32 = WM_APP + 9;

    /// A button's id and what it says instead of Windows' word.
    type Names = &'static [(MESSAGEBOX_RESULT, &'static str)];

    thread_local! {
        /// Buttons still to rename in this thread's box.
        static RENAME: Cell<Names> = const { Cell::new(&[]) };
        /// The log says once that the box was not topmost by itself.
        static TOLD: Cell<bool> = const { Cell::new(false) };
    }

    /// Waits for the answer: only on a thread made for it, whose one window is the box. The result is 0 if it cannot be shown.
    pub(crate) fn show(text: &str, style: MESSAGEBOX_STYLE, names: Names) -> MESSAGEBOX_RESULT {
        RENAME.set(names);
        // SAFETY: a thread timer; the box's modal loop runs `on_tick` on this thread.
        let timer = unsafe { SetTimer(HWND::default(), 0, 50, Some(on_tick)) };
        // Not MB_TOPMOST: it does nothing without the right to the foreground (measured).
        // SAFETY: plain calls; the strings outlive them; an ownerless box on this thread.
        let answer = unsafe {
            MessageBoxW(
                HWND::default(),
                &HSTRING::from(text),
                &HSTRING::from(TITLE),
                style | MB_SETFOREGROUND | MB_SYSTEMMODAL,
            )
        };
        if answer.0 == 0 {
            // Before the timer's end can change the last error.
            log!(
                "question: cannot be shown: {}",
                windows::core::Error::from_win32()
            );
        }
        // SAFETY: the timer set above, stopped once.
        let _ = unsafe { KillTimer(HWND::default(), timer) };
        answer
    }

    /// Something may take the question off the top while it is open: put back here.
    unsafe extern "system" fn on_tick(_: HWND, _: u32, _: usize, _: u32) {
        // SAFETY: plain call; `each_window` runs on this thread.
        let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(each_window), LPARAM(0)) };
    }

    /// The asking thread has only the box.
    unsafe extern "system" fn each_window(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: plain query.
        if !unsafe { IsWindowVisible(window) }.as_bool() {
            return TRUE;
        }
        for &(id, name) in RENAME.take() {
            // SAFETY: a button of this thread's own box; the text outlives the call.
            if let Err(e) = unsafe { SetDlgItemTextW(window, id.0, &HSTRING::from(name)) } {
                log!("question: a button keeps Windows' word, not {name}: {e}");
            }
        }
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
        if style & WS_EX_TOPMOST.0 == 0 {
            let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            // SAFETY: a z-order change of this thread's own window.
            let set = unsafe { SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, keep) };
            if !TOLD.replace(true) {
                match set {
                    Ok(()) => log!("question: it was not topmost; now it is"),
                    Err(e) => log!("question: it is not topmost and cannot be: {e}"),
                }
            }
        }
        TRUE
    }

    /// Before old desktops go: [`WM_FOLD`] brings `window` the answer. Unasked, the answer is to quit.
    pub(crate) fn ask_to_fold(window: HWND) {
        log!("desktops: more than one; asking before they become spaces");
        let target = window.0 as isize;
        let answer = move |yes: bool| {
            // SAFETY: posting to wingspan's window; no pointers; harmless if it is gone.
            let _ = unsafe {
                PostMessageW(
                    HWND(target as *mut _),
                    WM_FOLD,
                    WPARAM(usize::from(yes)),
                    LPARAM(0),
                )
            };
        };
        let asked = std::thread::Builder::new()
            .name("fold".to_owned())
            .spawn(move || {
                // Quit is the default: a key meant for another window removes nothing.
                let style = MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING;
                let names = &[(IDOK, CONTINUE), (IDCANCEL, QUIT)];
                answer(show(FOLD_QUESTION, style, names) == IDOK);
            });
        if let Err(e) = asked {
            log!("desktops: cannot ask: no thread: {e}");
            answer(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_says_what_goes_what_stays_and_how_to_back_out() {
        for says in [
            "open windows stay open",
            "extra desktops and their names are removed",
            "do not come back when you quit",
            "If you continue:",
            "If you quit now, your desktops and windows stay as they are.",
        ] {
            assert!(FOLD_QUESTION.contains(says), "{says:?}");
        }
    }
}
