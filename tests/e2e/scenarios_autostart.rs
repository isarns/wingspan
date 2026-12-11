//! The scenarios for start at login (PRD section 6): the first-run
//! question, the tray's tick, the installed copy and the `Run` value, the
//! hand-over from a downloaded copy to the installed one, and `--login`.
//!
//! Each wingspan gets a private `LOCALAPPDATA` (its installed copy lives
//! there), but the `Run` value is the user's real one: every scenario here
//! that may write it removes it again, even when it fails
//! ([`RunValueCleanup`]); the reset after each scenario fails one that
//! leaves it.
//!
//! The driver answers the first-run question as a user does: it clicks the
//! message box's `Yes` or `No` button.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETSTATE, FindWindowExW, GA_ROOT, GetAncestor, GetCursorPos, GetDlgItem, GetWindowRect,
    GetWindowTextW, IDCANCEL, IDNO, IDYES, IsWindow, IsWindowVisible, PostMessageW,
    SMTO_ABORTIFHUNG, SendMessageTimeoutW, SendMessageW, WM_COMMAND, WM_NULL, WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, w};
use wingspan::autostart::{
    self, QUESTION, QUESTION_TITLE, RUN_KEY, RUN_NAME, run_value, run_value_path, same_path,
};
use wingspan::settings::{RELOAD_EVERY, Settings};
use wingspan::tray::{CMD_CHECK_UPDATES_AUTO, CMD_START_AT_LOGIN};

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::scenarios_rules::*;
use crate::scenarios_tray::*;
use crate::windows::*;

/// Folders that stand for the user's downloads, made so far.
static DOWNLOADS: AtomicU32 = AtomicU32::new(0);

/// How long the driver watches for a first-run question that must not
/// come (the question comes right after `ready:`).
const NO_QUESTION_FOR: Duration = Duration::from_secs(5);

/// How long after its `ready:` line, as the driver sees it, the window that
/// was open before a `--login` start maximizes itself: well within
/// wingspan's opening grace, as a program putting back its remembered
/// state at sign-in.
const LOGIN_MAXIMIZE_AFTER: Duration = Duration::from_millis(300);

// ---------------------------------------------------------------- helpers

/// Removes the `Run` value when dropped, so a scenario that turns start at
/// login on leaves no real per-user state behind, even when it fails.
pub struct RunValueCleanup;

impl Drop for RunValueCleanup {
    fn drop(&mut self) {
        let _ = autostart::remove_run_value();
    }
}

/// The installed copy of the wingspan the scenario started last, in its
/// private `LOCALAPPDATA`.
pub fn installed() -> Result<PathBuf, String> {
    app_local()
        .map(|local| autostart::installed_under(&local))
        .ok_or_else(|| "no wingspan was started".to_owned())
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The `Run` value that starts the installed copy at `installed`.
pub fn wanted(installed: &Path) -> String {
    run_value(&text(installed))
}

/// Writes the user's `Run` value as another program (or an earlier
/// wingspan) would have.
pub fn set_run_value(value: &str) -> Result<(), String> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // SAFETY: `data` is a NUL-terminated UTF-16 string of the size passed.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(RUN_KEY),
            &HSTRING::from(RUN_NAME),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    }
    .ok()
    .map_err(|e| format!("set-up: write the Run value: {e}"))
}

/// Waits for the `Run` value to be `want` (`None`: no value). wingspan
/// copies the exe before it writes the value, which can wait for Windows
/// to scan the new file: hence the hand-over's generous limit.
pub fn run_value_is(want: Option<&str>) -> Result<(), String> {
    wait_for(HANDOVER_TIMEOUT, || {
        let now = autostart::registered();
        ensure!(
            now.as_deref() == want,
            "the Run value is {now:?}, want {want:?}"
        );
        Ok(())
    })
}

/// `copy` has exactly the bytes of `original`.
pub fn same_bytes(copy: &Path, original: &Path) -> Result<(), String> {
    let read = |path: &Path| fs::read(path).map_err(|e| format!("read {}: {e}", path.display()));
    let (a, b) = (read(copy)?, read(original)?);
    ensure!(
        a == b,
        "{} ({} bytes) is not a copy of {} ({} bytes)",
        copy.display(),
        a.len(),
        original.display(),
        b.len()
    );
    Ok(())
}

/// The process `pid` runs from `exe`.
fn runs_from(pid: u32, exe: &Path) -> Result<(), String> {
    let path = exe_path(pid);
    ensure!(
        same_path(&path, &text(exe)),
        "wingspan (pid {pid}) runs from {path:?}, not {}",
        exe.display()
    );
    Ok(())
}

/// The first-run questions on screen of the processes `pid` says yes to:
/// dialogs (`#32770`) titled `wingspan`.
fn questions(mut pid: impl FnMut(u32) -> bool) -> Vec<HWND> {
    let title = HSTRING::from(QUESTION_TITLE);
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a static class name and a title.
    while let Ok(next) = unsafe { FindWindowExW(HWND::default(), after, w!("#32770"), &title) } {
        after = next;
        // SAFETY: plain query.
        if unsafe { IsWindowVisible(next) }.as_bool() && pid(window_pid(next)) {
            found.push(next);
        }
    }
    found
}

/// The first-run question of process `pid`, if it shows.
fn question_of(pid: u32) -> Option<HWND> {
    questions(|p| p == pid).first().copied()
}

/// Waits for `app`'s first-run question; there must be only one.
fn question_shows(app: &App) -> Result<HWND, String> {
    let dialog = wait_for(READY_TIMEOUT, || {
        question_of(app.pid()).ok_or_else(|| "no first-run question shows".to_owned())
    })?;
    let shown = questions(|p| p == app.pid()).len();
    ensure!(shown == 1, "{shown} first-run questions show, want 1");
    Ok(dialog)
}

/// No first-run question of `app` shows for [`NO_QUESTION_FOR`].
fn no_question(app: &App) -> Result<(), String> {
    holds(NO_QUESTION_FOR, || {
        ensure!(
            question_of(app.pid()).is_none(),
            "the first-run question shows"
        );
        Ok(())
    })
}

fn window_text(window: HWND) -> String {
    let mut buffer = [0u16; 512];
    // SAFETY: the buffer's length goes with it.
    let len = unsafe { GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

/// What the question says: the text of its static controls with text.
fn question_text(dialog: HWND) -> String {
    let mut texts = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries over the dialog's children.
    while let Ok(next) = unsafe { FindWindowExW(dialog, after, w!("Static"), PCWSTR::null()) } {
        after = next;
        let text = window_text(next);
        if !text.is_empty() {
            texts.push(text.replace("\r\n", "\n"));
        }
    }
    texts.join("\n")
}

/// The question's button `id` (`IDYES`, `IDNO`), if it has one.
fn button(dialog: HWND, id: i32) -> Option<HWND> {
    // SAFETY: plain query.
    unsafe { GetDlgItem(dialog, id) }.ok()
}

/// Checks the question: titled `wingspan`, saying [`QUESTION`], with a
/// `Yes` and a `No` button and nothing else to press.
fn question_is_plain(dialog: HWND) -> Result<(), String> {
    let title = window_text(dialog);
    ensure!(title == QUESTION_TITLE, "the question is titled {title:?}");
    let said = question_text(dialog);
    ensure!(
        said == QUESTION,
        "the question says {said:?}, want {QUESTION:?}"
    );
    for (id, name) in [(IDYES.0, "Yes"), (IDNO.0, "No")] {
        let found = button(dialog, id).map(window_text);
        ensure!(
            found.as_deref().is_some_and(|t| t.replace('&', "") == name),
            "the {name} button is {found:?}"
        );
    }
    ensure!(
        button(dialog, IDCANCEL.0).is_none(),
        "the question has a Cancel button"
    );
    Ok(())
}

/// Answers the question as a user does: clicks its `Yes` (`yes`) or `No`
/// button, which must be on screen and uncovered; waits for it to close.
/// The click waits until the question's thread runs its message loop. If
/// the question is still open [`TIMEOUT`] later, the scenario fails: a
/// question that needs a second click is a finding. The button is then
/// clicked once more, only so that the question closes before the next
/// scenario, and the failure says what the screen looked like and whether
/// that second click closed it.
fn answer(dialog: HWND, yes: bool) -> Result<(), String> {
    let (id, name) = if yes {
        (IDYES.0, "Yes")
    } else {
        (IDNO.0, "No")
    };
    let pressed = button(dialog, id).ok_or_else(|| format!("no {name} button"))?;
    ensure!(
        wait_until(TIMEOUT, || {
            // SAFETY: a message with no pointers, with a timeout.
            unsafe {
                SendMessageTimeoutW(
                    dialog,
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    500,
                    None,
                )
            }
            .0 != 0
        }),
        "the question does not answer messages"
    );
    let at = middle(&rect_of(pressed)?);
    // SAFETY: plain queries.
    let on_top = unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) };
    ensure!(
        on_top == dialog,
        "the {name} button is covered by {}",
        describe(on_top)
    );
    // SAFETY: plain query; a stale handle answers false.
    let closed = || !unsafe { IsWindow(dialog) }.as_bool();
    let clicked = Instant::now();
    click_at(at);
    if wait_until(TIMEOUT, closed) {
        let took = clicked.elapsed();
        if took > Duration::from_secs(1) {
            note(format!(
                "the question closed {} ms after the click on {name}",
                took.as_millis()
            ));
        }
        return Ok(());
    }
    let mut cursor = POINT::default();
    // SAFETY: `cursor` outlives the call.
    let _ = unsafe { GetCursorPos(&mut cursor) };
    // SAFETY: a message with no pointers.
    let state = unsafe { SendMessageW(pressed, BM_GETSTATE, WPARAM(0), LPARAM(0)) }.0;
    let looked = format!(
        "a click on {name} at ({}, {}) did nothing within {:?}: foreground {}, cursor at ({}, {}), button state {state:#x}, question at {:?}",
        at.x,
        at.y,
        patient(TIMEOUT),
        foreground_text(),
        cursor.x,
        cursor.y,
        rect_of(dialog).map(|r| (r.left, r.top, r.right, r.bottom))
    );
    click_at(at);
    let second = if wait_until(TIMEOUT, closed) {
        "a second click closed it"
    } else {
        "a second click did not close it either"
    };
    Err(format!("{looked}; {second}"))
}

/// Where a window is on screen.
fn rect_of(window: HWND) -> Result<RECT, String> {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    unsafe { GetWindowRect(window, &mut rect) }.map_err(|e| format!("where {window:?} is: {e}"))?;
    Ok(rect)
}

/// wingspan's own defaults, but start at login `on`: what it writes at
/// its first run (there is no settings file, so `--animation` has no say).
fn at_login(on: bool) -> Settings {
    Settings {
        start_at_login: on,
        ..Settings::default()
    }
}

/// The driver's settings (see [`defaults`]), but start at login `on`:
/// what the scenarios that write their own settings file write.
pub fn written_at_login(on: bool) -> Settings {
    Settings {
        start_at_login: on,
        ..defaults()
    }
}

/// Checks the tray menu's `Start at login` tick (and the rest against
/// `settings`).
fn tick_shows(app: &App, settings: &Settings) -> Result<(), String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).and_then(|(_, items)| menu_shows(&items, settings));
    close_menu(app)?;
    shown.map(|_| ())
}

// --------------------------------------------------------------- scenarios

/// No settings file (the first run): once wingspan is ready, one plain
/// question shows, titled `wingspan`, `Start wingspan when you sign in?`
/// with `You can change this later from the tray icon.` under it, and
/// only `Yes` and `No`. `No` (clicked): the settings file now exists with
/// `start_at_login = false`, no `Run` value; started again, wingspan asks
/// nothing.
pub fn first_run_asks_once(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    question_is_plain(dialog)?;
    ensure!(
        !app.settings_file().exists(),
        "the settings file exists before the answer"
    );
    answer(dialog, false)?;
    file_says(&app, &at_login(false))?;
    logs("first run: start at login? no")?;
    ensure!(
        autostart::registered().is_none(),
        "a Run value was written: {:?}",
        autostart::registered()
    );
    no_question(&app)?;
    app.quit();

    let app = App::start_again(&ctx.app);
    no_question(&app).map_err(|e| format!("started again: {e}"))?;
    let asked = lines_starting("first run");
    ensure!(asked.is_empty(), "started again: {asked:?}");
    app.quit();
    finish(&s)
}

/// `Yes` to the first-run question: the `Run` value is `run_value` of the
/// installed copy, which exists and has the exe's exact bytes; the
/// settings file says `start_at_login = true`; and wingspan hands over:
/// the wingspan running now is the installed copy (no question from it).
pub fn first_run_yes_enables(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let mut app = App::start_with(&ctx.app, None);
    let installed = installed()?;
    let dialog = question_shows(&app)?;
    answer(dialog, true)?;
    let handed = app.follow_handover()?;
    run_value_is(Some(&wanted(&installed)))?;
    same_bytes(&installed, &ctx.app)?;
    runs_from(app.pid(), &installed)?;
    file_says(&app, &at_login(true))?;
    no_question(&app).map_err(|e| format!("the installed copy: {e}"))?;
    let lines = log_lines();
    let yes = lines
        .iter()
        .position(|l| l == "first run: start at login? yes");
    let started = lines
        .iter()
        .position(|l| l.starts_with("hand-over: started "));
    ensure!(
        yes.is_some() && started > yes,
        "want the yes, then the hand-over: {lines:?}"
    );
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// `Yes` to the first-run question while a window has its own desktop (the
/// user went back home to answer): wingspan quits first, sending the window
/// home maximized (rule 8), and only then starts the installed copy, which
/// is then the one wingspan running (see `App::follow_handover`). The new
/// copy leaves the window alone: it was maximized before it started.
pub fn first_run_yes_hands_over_after_quit(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let mut app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    let w = TestWindow::open("e2e hand-over");
    if foreground() != w.hwnd() {
        w.activate();
    }
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("set-up: {e}"))?;
    go_to(s.home);
    answer(dialog, true)?;
    let handed = app.follow_handover()?;
    let leave = format!("leave {} reason=quit", log_id(&w));
    let lines = log_lines();
    let left = lines.iter().position(|l| l.starts_with(&leave));
    let started = lines
        .iter()
        .position(|l| l.starts_with("hand-over: started "));
    ensure!(
        left.is_some() && started > left,
        "want the window sent home (rule 8), then the installed copy started: {lines:?}"
    );
    settles(|| all_home_maximized(&s, &[("the window", &w)]))
        .map_err(|e| format!("after the hand-over: {e}"))?;
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// `No` to the first-run question is remembered: started again, no
/// question, the tick is off and there is no `Run` value; and that holds
/// after the settings file is edited by hand to leave `start_at_login`
/// out (any settings file means the first run is over).
pub fn first_run_no_is_remembered(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let app = App::start_with(&ctx.app, None);
    answer(question_shows(&app)?, false)?;
    file_says(&app, &at_login(false))?;
    let file = app.settings_file().to_owned();
    app.quit();

    let app = App::start_again(&ctx.app);
    no_question(&app).map_err(|e| format!("started again: {e}"))?;
    tick_shows(&app, &at_login(false)).map_err(|e| format!("started again: {e}"))?;
    ensure!(
        autostart::registered().is_none(),
        "started again: a Run value: {:?}",
        autostart::registered()
    );
    app.quit();

    fs::write(&file, "enabled = true\n").map_err(|e| format!("edit the settings file: {e}"))?;
    let app = App::start_again(&ctx.app);
    no_question(&app).map_err(|e| format!("after a hand edit: {e}"))?;
    let asked = lines_starting("first run");
    ensure!(asked.is_empty(), "after a hand edit: {asked:?}");
    app.quit();
    finish(&s)
}

/// While the first-run question is open, wingspan works: a window
/// maximized in front (the question is then no longer the foreground
/// window) gets its own desktop, and restored it comes home. The
/// question is still open; answered then, the file is written.
pub fn first_run_does_not_block_core(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    let w = TestWindow::open("e2e first run");
    if foreground() != w.hwnd() {
        w.activate();
    }
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("with the question open: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("with the question open: {e}"))?;
    ensure!(
        question_of(app.pid()) == Some(dialog),
        "the question is no longer open"
    );
    answer(dialog, false)?;
    file_says(&app, &at_login(false))?;
    app.quit();
    finish(&s)
}

/// A quit (`WM_CLOSE`) while the first-run question is open: wingspan is
/// gone within [`QUIT_WITHIN`], the question with it, and no settings file
/// is written (the question comes again at the next start).
pub fn first_run_quit_while_asking(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    let file = app.settings_file().to_owned();
    let pid = app.pid();
    let took = app.quit();
    ensure!(
        took < QUIT_WITHIN,
        "quit took {} ms, want under {} ms",
        took.as_millis(),
        QUIT_WITHIN.as_millis()
    );
    ensure!(!process_alive(pid), "process {pid} still exists");
    ensure!(
        // SAFETY: plain query; a stale handle answers false.
        !unsafe { IsWindow(dialog) }.as_bool(),
        "the question is still open"
    );
    ensure!(!file.exists(), "a settings file was written");
    let lines = log_lines();
    ensure!(
        lines.last().map(String::as_str) == Some("quit")
            && !lines
                .iter()
                .any(|l| l.starts_with("first run: start at login?")),
        "want no answer and `quit` last: {lines:?}"
    );
    note(format!("ended {} ms after WM_CLOSE", took.as_millis()));
    finish(&s)
}

/// `Start at login` from the menu: on, the installed copy is made (the
/// exe's bytes), the `Run` value starts it, the file and the tick say on,
/// and the same wingspan runs on (the menu hands nothing over). Off: the
/// value is gone, so is the installed copy (wingspan does not run from
/// it), and the file and the tick say off.
pub fn menu_toggles_start_at_login(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let installed = installed()?;
    let pid = app.pid();
    ensure!(
        autostart::registered().is_none() && !installed.exists(),
        "set-up: a Run value or an installed copy is there"
    );
    command(&app, CMD_START_AT_LOGIN)?;
    run_value_is(Some(&wanted(&installed)))?;
    same_bytes(&installed, &ctx.app)?;
    file_says(&app, &with(|x| x.start_at_login = true))?;
    logs("menu: start_at_login=true")?;
    tick_shows(&app, &with(|x| x.start_at_login = true)).map_err(|e| format!("on: {e}"))?;
    ensure!(
        app.is_running() && app.pid() == pid,
        "on: the wingspan started is no longer running"
    );

    command(&app, CMD_START_AT_LOGIN)?;
    run_value_is(None)?;
    ensure!(
        wait_until(TIMEOUT, || !installed.exists()),
        "off: the installed copy is still there"
    );
    file_says(&app, &with(|x| x.start_at_login = false))?;
    logs("menu: start_at_login=false")?;
    tick_shows(&app, &with(|x| x.start_at_login = false)).map_err(|e| format!("off: {e}"))?;
    app.quit();
    finish(&s)
}

/// A hand edit of `start_at_login` that a change from the menu takes
/// before the reload does (the command comes right after the edit, well
/// within the reload's settle of two to four seconds): the `Run` value
/// follows the edit all the same, and the menu's change is kept. The edit
/// says on: after the settle the value starts the installed copy, which is
/// made (the exe's bytes). It says off: the value is gone, and so is the
/// installed copy (wingspan does not run from it). The same wingspan runs
/// throughout (no hand-over).
pub fn hand_edit_of_start_at_login_moves_run_value(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    let installed = installed()?;
    let file = app.settings_file().to_owned();
    let pid = app.pid();
    ensure!(
        autostart::registered().is_none() && !installed.exists(),
        "set-up: a Run value or an installed copy is there"
    );
    let mut notes = Vec::new();
    for on in [true, false] {
        let word = if on { "on" } else { "off" };
        // The edit leaves `check_for_updates` as the menu left it; the
        // menu's command then turns it the other way.
        let edited = with(|x| {
            x.start_at_login = on;
            x.check_for_updates = on;
        });
        let menu = format!("menu: check_for_updates={}", !on);
        let menus_before = count(&menu);
        let wrote = Instant::now();
        fs::write(&file, wingspan::settings::render(&edited))
            .map_err(|e| format!("{word}: edit the settings file: {e}"))?;
        command(&app, CMD_CHECK_UPDATES_AUTO)?;
        wait_for(TIMEOUT, || {
            ensure!(count(&menu) > menus_before, "no log line {menu:?}");
            Ok(())
        })
        .map_err(|e| format!("{word}: {e}"))?;
        let handled = wrote.elapsed();
        // The reload reads a changed file at its second look that finds it
        // unchanged: never sooner than RELOAD_EVERY after the edit.
        ensure!(
            handled < RELOAD_EVERY,
            "{word}: set-up: the menu's change was seen {} ms after the edit, so the reload may have taken the edit first",
            handled.as_millis()
        );
        thread::sleep(
            (RELOAD_EVERY * 2 + Duration::from_millis(500)).saturating_sub(wrote.elapsed()),
        );
        let want = with(|x| {
            x.start_at_login = on;
            x.check_for_updates = !on;
        });
        file_says(&app, &want).map_err(|e| format!("{word}: {e}"))?;
        if on {
            run_value_is(Some(&wanted(&installed))).map_err(|e| format!("{word}: {e}"))?;
            same_bytes(&installed, &ctx.app).map_err(|e| format!("{word}: {e}"))?;
        } else {
            run_value_is(None).map_err(|e| format!("{word}: {e}"))?;
            ensure!(
                wait_until(TIMEOUT, || !installed.exists()),
                "{word}: the installed copy is still there"
            );
        }
        // The line the change made for the file writes last, just before
        // its thread is done (so the next round's change is not refused).
        let followed = wait_for(TIMEOUT, || {
            lines_starting(&format!("start at login: the settings file says {word}"))
                .pop()
                .ok_or_else(|| format!("{word}: no line saying the settings file says {word}"))
        })?;
        ensure!(
            app.is_running() && app.pid() == pid,
            "{word}: the wingspan started is no longer running"
        );
        notes.push(format!(
            "{word}: menu's change seen {} ms after the edit; {followed}",
            handled.as_millis()
        ));
    }
    note(notes.join("; "));
    app.quit();
    finish(&s)
}

/// Start at login turned on from a copy in a folder the user later cleans
/// (a download): the `Run` value starts the installed copy, which is still
/// there with the same bytes once that folder is gone; and the value's
/// command, run as Windows runs it at sign-in, starts that copy (with
/// `--login`, no hand-over).
pub fn autostart_points_at_installed_copy(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let downloads = scratch().join(format!(
        "downloads-{}",
        DOWNLOADS.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&downloads).map_err(|e| format!("set-up: {e}"))?;
    let download = downloads.join("wingspan.exe");
    fs::copy(&ctx.app, &download).map_err(|e| format!("set-up: copy the exe: {e}"))?;
    let app = App::start(&download);
    let installed = installed()?;
    command(&app, CMD_START_AT_LOGIN)?;
    run_value_is(Some(&wanted(&installed)))?;
    app.quit();
    // Windows may hold an exe for a moment after its process ended (seen
    // in the test VM: access denied right after the quit).
    wait_for(TIMEOUT, || {
        fs::remove_dir_all(&downloads).map_err(|e| format!("clean the downloads: {e}"))
    })?;

    let value = autostart::registered().ok_or("the Run value is gone")?;
    let exe = run_value_path(&value)
        .map(PathBuf::from)
        .ok_or_else(|| format!("the Run value {value:?} names no exe"))?;
    ensure!(
        same_path(&text(&exe), &text(&installed)),
        "the Run value starts {}, not the installed copy {}",
        exe.display(),
        installed.display()
    );
    same_bytes(&exe, &ctx.app)?;
    ensure!(
        value.ends_with(" --login"),
        "the Run value does not pass --login: {value:?}"
    );
    let app = App::start_again_args(&exe, &["--login"]);
    runs_from(app.pid(), &installed)?;
    let lines = log_lines();
    ensure!(
        lines.iter().any(|l| l.starts_with("at sign-in"))
            && !lines.iter().any(|l| l.starts_with("hand-over")),
        "want an `at sign-in` line and no hand-over: {lines:?}"
    );
    app.quit();
    finish(&s)
}

/// At the start the registry is made to match the settings file, with one
/// log line. The file says on and there is no `Run` value: it is written
/// (the installed copy made), and the copy started from elsewhere hands
/// over to it. The file says off and a `Run` value is there: it is
/// removed (and the installed copy, which does not run).
pub fn registry_follows_file_at_start(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let file = fresh_folders(Some(&wingspan::settings::render(&written_at_login(true))));
    let installed = installed()?;
    let mut app = App::launch_here(&ctx.app, &[]);
    let handed = app.follow_handover()?;
    run_value_is(Some(&wanted(&installed)))?;
    same_bytes(&installed, &ctx.app)?;
    runs_from(app.pid(), &installed)?;
    let said = lines_starting("start at login: ");
    ensure!(
        said.len() == 1 && said[0].starts_with("start at login: the settings file says on"),
        "want one line saying the file says on: {said:?}"
    );
    note(format!("{}; {}", said[0], handed.join("; ")));
    app.quit();

    fs::write(&file, wingspan::settings::render(&written_at_login(false)))
        .map_err(|e| format!("set-up: write the settings file: {e}"))?;
    set_run_value(&wanted(&installed))?;
    let app = App::start_again(&ctx.app);
    run_value_is(None)?;
    ensure!(
        !installed.exists(),
        "the installed copy is still there with start at login off"
    );
    let said = lines_starting("start at login: ");
    ensure!(
        said == ["start at login: the settings file says off; the Run value is removed"],
        "want one line saying the file says off: {said:?}"
    );
    ensure!(
        lines_starting("hand-over").is_empty(),
        "a hand-over with start at login off: {:?}",
        lines_starting("hand-over")
    );
    app.quit();
    finish(&s)
}

/// Start at login on and the installed copy running: the user runs the
/// downloaded copy again. It exits 0 within 2 s and changes nothing: the
/// installed copy runs on, its log is as it was, and it is the same file.
pub fn second_copy_still_exits_quietly(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    fresh_folders(Some(&wingspan::settings::render(&written_at_login(true))));
    let installed = installed()?;
    let mut app = App::launch_here(&ctx.app, &[]);
    app.follow_handover()?;
    runs_from(app.pid(), &installed)?;
    log_goes_quiet()?;
    let before = log_text();
    let copy = fs::read(&installed).map_err(|e| format!("read the installed copy: {e}"))?;

    let started = Instant::now();
    let mut second = launch(&ctx.app).map_err(|e| format!("start the download again: {e}"))?;
    let Some(status) = wait_for_exit(&mut second, Duration::from_secs(2)) else {
        let _ = second.kill();
        let _ = second.wait();
        return Err("the second copy still runs after 2 s".to_owned());
    };
    ensure!(
        status.code() == Some(0),
        "the second copy ended with {status}"
    );
    ensure!(app.is_running(), "the installed copy stopped");
    let after = log_text();
    ensure!(
        after.starts_with(&before)
            && !after[before.len()..]
                .lines()
                .any(|l| l.contains(" started") || l.contains("hand-over")),
        "the second copy wrote to the log: {:?}",
        log_lines()
    );
    ensure!(
        fs::read(&installed).ok() == Some(copy),
        "the installed copy changed"
    );
    run_value_is(Some(&wanted(&installed)))?;
    note(format!(
        "second copy ended after {} ms",
        started.elapsed().as_millis()
    ));
    app.quit();
    finish(&s)
}

/// Start at login on, but the installed copy is not wingspan (a stub file
/// with no version): the copy the user started copies itself over it,
/// starts it and exits; the installed copy, now the exe's exact bytes, is
/// what runs.
pub fn handover_replaces_older_installed_copy(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    fresh_folders(Some(&wingspan::settings::render(&written_at_login(true))));
    let installed = installed()?;
    let folder = installed
        .parent()
        .ok_or("the installed copy has no folder")?;
    fs::create_dir_all(folder).map_err(|e| format!("set-up: {e}"))?;
    fs::write(&installed, "an older wingspan\n").map_err(|e| format!("set-up: the stub: {e}"))?;
    set_run_value(&wanted(&installed))?;
    let mut app = App::launch_here(&ctx.app, &[]);
    let handed = app.follow_handover()?;
    same_bytes(&installed, &ctx.app)?;
    runs_from(app.pid(), &installed)?;
    ensure!(
        handed
            .iter()
            .any(|l| l.starts_with("hand-over: copied ") && l.ends_with("(it has no version)")),
        "want a line saying the copy was replaced: {handed:?}"
    );
    run_value_is(Some(&wanted(&installed)))?;
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// Started with `--login` (as the `Run` value starts it): a window that
/// was open before wingspan started, in front, maximizes itself
/// [`LOGIN_MAXIMIZE_AFTER`] after the `ready:` line, as a program putting
/// back its remembered state at sign-in. It is still opening for
/// wingspan, so it is left alone (`opened maximized`); maximized by hand
/// later, it enters as usual. (Without `--login` the same window enters at
/// once: `existing_window_can_be_entered_at_once`.)
pub fn login_start_leaves_opening_windows_alone(ctx: &Ctx) -> Result<(), String> {
    let s = Start::now();
    let w = TestWindow::open("e2e at login");
    fresh_folders(Some(&default_settings()));
    let mut app = App::launch_here(&ctx.app, &["--login"]);
    app.ready();
    let ready_seen = Instant::now();
    ensure!(
        foreground() == w.hwnd(),
        "set-up: the window is not in the foreground (foreground: {})",
        foreground_text()
    );
    thread::sleep(LOGIN_MAXIMIZE_AFTER.saturating_sub(ready_seen.elapsed()));
    maximize_by_api(&w);
    let id = log_id(&w);
    let opened = wait_for(TIMEOUT, || {
        logged("opened", &id)
            .pop()
            .ok_or_else(|| format!("no `opened maximized` line for {id}"))
    })?;
    left_alone(&s, &w, 0).map_err(|e| format!("at sign-in: {e}"))?;
    ensure!(
        !lines_starting("at sign-in").is_empty(),
        "no `at sign-in` line: {:?}",
        log_lines()
    );
    note(opened);
    still_enters(&s, &w)?;
    app.quit();
    finish(&s)
}

// ------------------------------------------------------------------ attach

/// What `--attach` does with the wingspan that runs already.
#[derive(Debug, Clone, Copy)]
pub enum Attach {
    /// A test window maximized enters; restored, it comes home.
    Maximize,
    /// The first-run question is answered yes; then the installed copy
    /// runs.
    AnswerYes,
    /// `Start at login` is picked in the menu.
    StartAtLogin,
}

/// The wingspan running now: its window and process id.
fn running() -> Result<(HWND, u32), String> {
    let window = app_window().ok_or("no wingspan runs")?;
    Ok((window, window_pid(window)))
}

/// `--attach`: works with the wingspan that runs (started at sign-in, say)
/// and the user's real folders, and resets nothing.
pub fn attach(action: Attach) -> Result<(), String> {
    real_folders();
    match action {
        Attach::Maximize => {
            let (_, pid) = running()?;
            note(format!("wingspan pid {pid} runs from {}", exe_path(pid)));
            for line in log_text().lines().filter(|l| {
                let msg = l.trim_start().split_once(' ').map_or("", |(_, m)| m);
                [
                    "wingspan ",
                    "at sign-in",
                    "idle:",
                    "ready:",
                    "tray: ",
                    "hand-over",
                ]
                .iter()
                .any(|start| msg.starts_with(start))
            }) {
                note(format!("log: {line}"));
            }
            let s = Start::now();
            let w = TestWindow::open("e2e attached");
            maximize_by_api(&w);
            entered(&w, s.home, &s.desktops)?;
            restore_by_api(&w);
            back_home(&w, s.home, &s.desktops, None)?;
            note(logged("enter", &log_id(&w)).join("; "));
            drop(w);
            finish(&s)
        }
        Attach::AnswerYes => {
            let dialog = wait_for(Duration::from_secs(90), || {
                questions(|pid| exe_name(pid).eq_ignore_ascii_case("wingspan.exe"))
                    .first()
                    .copied()
                    .ok_or_else(|| "no first-run question shows".to_owned())
            })?;
            note(format!("question of pid {}", window_pid(dialog)));
            question_is_plain(dialog)?;
            answer(dialog, true)?;
            let installed = autostart::installed_path();
            let (_, pid) = wait_for(HANDOVER_TIMEOUT, || {
                let (window, pid) = running()?;
                runs_from(pid, &installed)?;
                Ok((window, pid))
            })?;
            note(format!(
                "the installed copy runs (pid {pid}); Run value {:?}",
                autostart::registered()
            ));
            Ok(())
        }
        Attach::StartAtLogin => {
            let (window, _) = running()?;
            let before = autostart::is_enabled();
            let id = usize::from(CMD_START_AT_LOGIN);
            // SAFETY: posting to wingspan's window; no pointers.
            unsafe { PostMessageW(window, WM_COMMAND, WPARAM(id), LPARAM(0)) }
                .map_err(|e| format!("post the command: {e}"))?;
            ensure!(
                wait_until(TIMEOUT, || autostart::is_enabled() != before),
                "start at login is still {}",
                if before { "on" } else { "off" }
            );
            note(format!(
                "start at login is now {}; Run value {:?}",
                if before { "off" } else { "on" },
                autostart::registered()
            ));
            Ok(())
        }
    }
}
