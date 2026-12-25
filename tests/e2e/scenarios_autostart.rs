//! Start-at-login scenarios (PRD section 6); the `Run` value is the user's real one: removed again.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_GETSTATE, FindWindowExW, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetCursorPos, GetDlgItem,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextW, HWND_NOTOPMOST, IDCANCEL, IDNO, IDYES,
    IsWindow, IsWindowVisible, PostMessageW, SMTO_ABORTIFHUNG, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SendMessageTimeoutW, SendMessageW, SetWindowPos, WM_COMMAND, WM_NULL,
    WS_EX_TOPMOST, WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, w};
use wingspan::ask::TITLE;
use wingspan::autostart::{
    self, QUESTION, RUN_KEY, RUN_NAME, run_value, run_value_path, same_path,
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

/// How long the driver watches for a question that must not come (it comes right after `ready:`).
const NO_QUESTION_FOR: Duration = Duration::from_secs(5);

/// Well within wingspan's opening grace, as a program restoring its remembered state at sign-in.
const LOGIN_MAXIMIZE_AFTER: Duration = Duration::from_millis(300);

/// Removes the `Run` value when dropped, so no real per-user state survives a failing scenario.
pub struct RunValueCleanup;

impl Drop for RunValueCleanup {
    fn drop(&mut self) {
        let _ = autostart::remove_run_value();
    }
}

/// The installed copy of the scenario's last wingspan, in its private `LOCALAPPDATA`.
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

/// Writes the user's `Run` value as another program (or an earlier wingspan) would have.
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

/// wingspan copies the exe before writing the value, which can wait for a scan: a long limit.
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

/// Questions on screen (`#32770` titled `wingspan`) of the processes `pid` accepts.
fn questions(mut pid: impl FnMut(u32) -> bool) -> Vec<HWND> {
    let title = HSTRING::from(TITLE);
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

/// The question of process `pid`, if it shows.
pub fn question_of(pid: u32) -> Option<HWND> {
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

pub fn window_text(window: HWND) -> String {
    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer's length goes with it.
    let len = unsafe { GetWindowTextW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

/// What the question says: the text of its static controls with text.
pub fn question_text(dialog: HWND) -> String {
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
pub fn button(dialog: HWND, id: i32) -> Option<HWND> {
    // SAFETY: plain query.
    unsafe { GetDlgItem(dialog, id) }.ok()
}

/// Titled `wingspan`, topmost, saying [`QUESTION`], with only a `Yes` and a `No` button.
fn question_is_plain(dialog: HWND) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(dialog, GWL_EXSTYLE) } as u32;
        ensure!(
            style & WS_EX_TOPMOST.0 != 0,
            "the question is not topmost (extended style {style:#x})"
        );
        Ok(())
    })?;
    let title = window_text(dialog);
    ensure!(title == TITLE, "the question is titled {title:?}");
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

/// Made not topmost from outside, the question is put back on top by wingspan's timer, and said so.
fn put_back_on_top(dialog: HWND) -> Result<(), String> {
    // SAFETY: a z-order change of the question; no activation.
    unsafe {
        SetWindowPos(
            dialog,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    }
    .map_err(|e| format!("set-up: make the question not topmost: {e}"))?;
    wait_for(Duration::from_millis(500), || {
        // SAFETY: plain query.
        let style = unsafe { GetWindowLongPtrW(dialog, GWL_EXSTYLE) } as u32;
        ensure!(
            style & WS_EX_TOPMOST.0 != 0,
            "the question is not topmost again (extended style {style:#x})"
        );
        Ok(())
    })?;
    logs("question: it was not topmost; now it is")
}

/// Clicks `Yes` or `No` as a user does.
fn answer(dialog: HWND, yes: bool) -> Result<(), String> {
    if yes {
        click_button(dialog, IDYES.0, "Yes")
    } else {
        click_button(dialog, IDNO.0, "No")
    }
}

/// Clicks the button `id` as a user does; a question needing a second click fails (a finding).
pub fn click_button(dialog: HWND, id: i32, name: &str) -> Result<(), String> {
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
    press(pressed, at);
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
    press(pressed, at);
    let second = if wait_until(TIMEOUT, closed) {
        "a second click closed it"
    } else {
        "a second click did not close it either"
    };
    Err(format!("{looked}; {second}"))
}

/// As a hand clicks an inactive window's button: the pointer rests till it shows hot, then a press.
fn press(button: HWND, at: POINT) {
    /// `BM_GETSTATE`: the pointer is over the button.
    const BST_HOT: usize = 0x200;
    move_to(at);
    wait_until(Duration::from_secs(1), || {
        let mut state = 0;
        // SAFETY: a message with no pointers, with a timeout; `state` outlives the call.
        let answered = unsafe {
            SendMessageTimeoutW(
                button,
                BM_GETSTATE,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                500,
                Some(&mut state),
            )
        };
        answered.0 != 0 && state & BST_HOT != 0
    });
    send(&[mouse(MOUSEEVENTF_LEFTDOWN)], "click");
    thread::sleep(Duration::from_millis(50));
    send(&[mouse(MOUSEEVENTF_LEFTUP)], "click");
}

/// Where a window is on screen.
fn rect_of(window: HWND) -> Result<RECT, String> {
    let mut rect = RECT::default();
    // SAFETY: plain query; `rect` outlives it.
    unsafe { GetWindowRect(window, &mut rect) }.map_err(|e| format!("where {window:?} is: {e}"))?;
    Ok(rect)
}

/// wingspan's own defaults, start at login `on`: what its first run writes (no `--animation`).
fn at_login(on: bool) -> Settings {
    Settings {
        start_at_login: on,
        ..Settings::default()
    }
}

/// The driver's settings ([`defaults`]), start at login `on`, for scenarios writing their own.
pub fn written_at_login(on: bool) -> Settings {
    Settings {
        start_at_login: on,
        ..defaults()
    }
}

/// The tray menu's `Start at login` tick, and the rest against `settings`.
fn tick_shows(app: &App, settings: &Settings) -> Result<(), String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).and_then(|(_, items)| menu_shows(&items, settings));
    close_menu(app)?;
    shown.map(|_| ())
}

pub fn first_run_asks_once(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    question_is_plain(dialog)?;
    put_back_on_top(dialog)?;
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

/// wingspan quits first (rule 8), then starts the installed copy, which fills the window.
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
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("set-up: {e}"))?;
    answer(dialog, true)?;
    let handed = app.follow_handover()?;
    let lines = log_lines();
    let shown = lines.iter().position(|l| l.starts_with("show all: "));
    let started = lines
        .iter()
        .position(|l| l.starts_with("hand-over: started "));
    ensure!(
        shown.is_some() && started > shown,
        "want every window shown (rule 8), then the installed copy started: {lines:?}"
    );
    settles(|| {
        at_start(&s)?;
        back_from_full("the window", &w, old).map(|_| ())
    })
    .map_err(|e| format!("after the hand-over: {e}"))?;
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// Any settings file means the first run is over, even one without `start_at_login`.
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("with the question open: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("with the question open: {e}"))?;
    ensure!(
        question_of(app.pid()) == Some(dialog),
        "the question is no longer open"
    );
    answer(dialog, false)?;
    file_says(&app, &at_login(false))?;
    app.quit();
    finish(&s)
}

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

/// A folder where the installed copy goes: no copy can take its place.
fn block_installed_copy() -> Result<PathBuf, String> {
    let installed = installed()?;
    fs::create_dir_all(installed.join("in the way"))
        .map_err(|e| format!("set-up: block {}: {e}", installed.display()))?;
    Ok(installed)
}

/// One notification that starts with `text`, then the reason, then the step; the `Run` value stays `registered`, and wingspan goes on.
fn told_it_failed(app: &mut App, text: &str, registered: Option<&str>) -> Result<(), String> {
    let start = &format!("tray: notify \"{text}: ");
    wait_for(HANDOVER_TIMEOUT, || {
        let told = lines_starting(start);
        ensure!(
            told.len() == 1 && told[0].find(" (replace ") > Some(start.len()),
            "want one `{start}<reason> (replace …` line: {told:?}; {:?}",
            lines_starting("start at login: ")
        );
        Ok(())
    })?;
    run_value_is(registered)?;
    holds(OBSERVE, || {
        ensure!(app.is_running(), "wingspan ended");
        let quits = lines_starting("hand-over: ");
        ensure!(quits.is_empty(), "it hands over: {quits:?}");
        Ok(())
    })
}

const NOT_TURNED_ON: &str = "Could not turn on start at login";

/// The menu's start at login, refused by Windows, says so with the reason; so does the first-run yes below.
pub fn menu_start_at_login_failure_is_told(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let mut app = App::start(&ctx.app);
    let s = Start::now();
    block_installed_copy()?;
    command(&app, CMD_START_AT_LOGIN)?;
    told_it_failed(&mut app, NOT_TURNED_ON, None)?;
    tick_shows(&app, &with(|x| x.start_at_login = false))?;
    app.quit();
    finish(&s)
}

pub fn first_run_yes_failure_is_told(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let mut app = App::start_with(&ctx.app, None);
    block_installed_copy()?;
    answer(question_shows(&app)?, true)?;
    told_it_failed(&mut app, NOT_TURNED_ON, None)?;
    file_says(&app, &at_login(false))?;
    app.quit();
    finish(&s)
}

/// With a start at login from before, a yes that cannot renew it says that it stays on.
pub fn first_run_yes_failure_over_an_older_one_is_told(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let s = Start::now();
    let mut app = App::start_with(&ctx.app, None);
    let dialog = question_shows(&app)?;
    let value = wanted(&block_installed_copy()?);
    set_run_value(&value)?;
    answer(dialog, true)?;
    told_it_failed(
        &mut app,
        "Start at login stays on from before, but could not be renewed",
        Some(&value),
    )?;
    file_says(&app, &at_login(true))?;
    app.quit();
    finish(&s)
}

/// The menu's command comes right after the edit, well within the reload's 2 to 4 s settle.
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
        // The edit leaves `check_for_updates` as the menu left it; the command then flips it.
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
        // The reload reads a changed file at its second unchanged look: not before RELOAD_EVERY.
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
        // The change's thread writes this last, as it ends (so the next change is not refused).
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

/// A file that does not clearly say start_at_login changes nothing; UTF-16 after its mark is read.
pub fn settings_encoding_and_start_at_login(ctx: &Ctx) -> Result<(), String> {
    const UNCLEAN: &str =
        "start at login: the settings file is not clean UTF-8 or UTF-16 text; left as it is";
    const UNSAID: &str = "start at login: the settings file does not say on or off in a line wingspan can read; left as it is";
    let _cleanup = RunValueCleanup;
    let app = App::start(&ctx.app);
    let s = Start::now();
    let installed = installed()?;
    let file = app.settings_file().to_owned();
    app.write_settings(&wingspan::settings::render(&with(|x| {
        x.start_at_login = true;
    })))?;
    let value = wanted(&installed);
    run_value_is(Some(&value)).map_err(|e| format!("set-up: {e}"))?;
    ensure!(
        wait_until(TIMEOUT, || installed.exists()),
        "set-up: no installed copy"
    );
    let write =
        |bytes: &[u8]| fs::write(&file, bytes).map_err(|e| format!("write the settings file: {e}"));
    let kept = |what: &str, line: &str, before: usize| {
        wait_for(RELOAD_TIMEOUT, || {
            ensure!(count(line) > before, "no log line {line:?}");
            Ok(())
        })
        .and_then(|()| {
            holds(OBSERVE, || {
                let now = autostart::registered();
                ensure!(
                    now.as_deref() == Some(value.as_str()),
                    "the Run value is {now:?}, want {value:?}"
                );
                ensure!(installed.exists(), "the installed copy is gone");
                Ok(())
            })
        })
        .map_err(|e| format!("{what}: {e}"))
    };
    let off = wingspan::settings::render(&with(|x| x.start_at_login = false));
    let junk: Vec<u8> = (0..4096u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    for (what, bytes, line) in [
        (
            "a byte of another code page",
            [b"# \xC4rger\n".as_slice(), off.as_bytes()].concat(),
            UNCLEAN,
        ),
        (
            "start_at_login = yes",
            off.replace("start_at_login = false", "start_at_login = yes")
                .into_bytes(),
            UNSAID,
        ),
        (
            "no start_at_login line",
            off.replace("start_at_login = false\n", "").into_bytes(),
            UNSAID,
        ),
        (
            "UTF-16 without its mark",
            off.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            UNCLEAN,
        ),
        ("4 KiB of junk", junk.clone(), UNCLEAN),
    ] {
        let before = count(line);
        write(&bytes)?;
        kept(what, line, before)?;
    }

    // At a start (as at sign-in, from the installed copy): an empty file, then junk.
    app.quit();
    for (what, bytes, line) in [
        ("empty at a start", Vec::new(), UNSAID),
        ("junk at a start", junk, UNCLEAN),
    ] {
        write(&bytes)?;
        let again = App::start_again(&installed);
        kept(what, line, 0)?;
        again.quit();
    }

    // As Notepad saves "UTF-16 LE": read, so start at login goes off.
    let app = App::start_again(&installed);
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(off.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let line = app.write_settings_bytes(&utf16)?;
    run_value_is(None).map_err(|e| format!("UTF-16: {e}"))?;
    logs("start at login: the settings file says off; the Run value is removed")?;
    note(line);
    app.quit();
    finish(&s)
}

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
    // Windows may hold an exe a moment after its process ended (access denied after the quit).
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

/// Still opening for wingspan, so not entered; without `--login` it would enter at once.
pub fn login_start_does_not_enter_opening_windows(ctx: &Ctx) -> Result<(), String> {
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

/// What `--attach` does with the wingspan that runs already.
#[derive(Debug, Clone, Copy)]
pub enum Attach {
    /// A test window maximized enters; restored, it comes home.
    Maximize,
    /// The first-run question is answered yes; then the installed copy runs.
    AnswerYes,
    /// `Start at login` is picked in the menu.
    StartAtLogin,
}

/// The wingspan running now: its window and process id.
fn running() -> Result<(HWND, u32), String> {
    let window = app_window().ok_or("no wingspan runs")?;
    Ok((window, window_pid(window)))
}

/// Uses the running wingspan (started at sign-in, say) and the user's real folders; resets nothing.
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
            let old = w.frame();
            maximize_by_api(&w);
            full_screen(&w)?;
            leave_by_api(&w);
            left_full_screen(&w, old)?;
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
