//! The keeper: a second wingspan process that shows the journal's windows if wingspan ends without its quit.

use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    BOOLEAN, CloseHandle, ERROR_INVALID_PARAMETER, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEONLYONCE,
    WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    KillTimer, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, SetTimer, WM_APP,
};

use crate::decide::LATE_FOR;
use crate::spaces::{self, SHELL_RETRY_EVERY, SHELL_RETRY_FOR};
use crate::update::exit_code_text;
use crate::{autostart, log, titlebar};

/// `wingspan --keeper <pid>`: run as the keeper of that wingspan.
pub const KEEPER_ARG: &str = "--keeper";

/// The keeper ended while wingspan runs; posted by the wait's thread (ids: orchestration/ids.md).
pub const WM_KEEPER_ENDED: u32 = WM_APP + 51;

/// Starts a keeper that ended again, at most once a minute.
pub const RESPAWN_TIMER: usize = 34;
const RESPAWN_EVERY: Duration = Duration::from_secs(60);

/// How long a clean quit waits for the keeper it ended.
const END_WITHIN_MS: u32 = 1000;

/// `code 1`, `code 0xC0000409`: a process's exit code as the keeper's log lines give it.
fn code_text(code: i32) -> String {
    exit_code_text(code).replacen("exit ", "", 1)
}

/// The keeper process: waits for wingspan `parent` to end, then shows what its journal still lists; the exit code.
pub fn run(parent: u32) -> i32 {
    log::init_appending();
    let mut msg = MSG::default();
    // Input-idle at once: Windows' app-starting cursor stops waiting for a window that never comes.
    // SAFETY: `msg` outlives the call; nothing is removed from the (empty) queue.
    let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
    // SAFETY: plain call; the handle is closed below.
    let ended = match unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            false,
            parent,
        )
    } {
        // SAFETY: the handle just opened, closed once after the wait.
        Ok(process) => unsafe {
            WaitForSingleObject(process, INFINITE);
            let mut code = 0u32;
            let known = GetExitCodeProcess(process, &mut code).is_ok();
            let _ = CloseHandle(process);
            known.then(|| code_text(code as i32))
        },
        // It ended before the keeper looked.
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => None,
        Err(e) => {
            log!("keeper: cannot watch wingspan (pid {parent}): {e}");
            return 1;
        }
    };
    // Before any maximize, as at a start: a slow app takes both in order, and ends maximized.
    titlebar::recover();
    let (was, entries) = spaces::journal_now();
    if entries.is_empty() {
        // The taskbars' marks have a journal of their own.
        spaces::run_after_replay(&entries);
        return 0;
    }
    log!(
        "keeper: wingspan ended ({}); {} to show",
        ended.as_deref().unwrap_or("code unknown"),
        entries.len()
    );
    let since = Instant::now();
    let mut shell = None;
    let mut left = entries.clone();
    let mut shown = 0;
    loop {
        let done = spaces::replay(&left, &mut shell);
        shown += done.shown;
        left = done.rest;
        if left.is_empty() || since.elapsed() >= SHELL_RETRY_FOR {
            break;
        }
        thread::sleep(SHELL_RETRY_EVERY);
        // A wingspan started meanwhile replays the journal itself, and may hide these again.
        if spaces::journal_now().0 != was {
            log!("keeper: shown {shown}; a new wingspan has the rest");
            return 0;
        }
    }
    log!("keeper: shown {shown}");
    if !left.is_empty() {
        log!(
            "keeper: gave up on {} after {} s",
            left.len(),
            since.elapsed().as_secs()
        );
    }
    spaces::run_after_replay(&entries);
    // A cloak wingspan stopped waiting for may land after these answers: looked for before the journal lets go.
    let answered = Instant::now();
    while answered.elapsed() < LATE_FOR {
        thread::sleep(SHELL_RETRY_EVERY);
        if spaces::journal_now().0 != was {
            log!("keeper: a new wingspan has the journal");
            return 0;
        }
        let late = spaces::still_cloaked(&entries);
        if late.is_empty() {
            continue;
        }
        let done = spaces::replay(&late, &mut shell);
        log!("keeper: {} hidden late, {} shown", late.len(), done.shown);
        left.retain(|e| !late.iter().any(|x| x.hwnd == e.hwnd));
        left.extend(done.rest);
    }
    // What the shell would not show stays listed for the next start, which checks pid and cloak again.
    spaces::rewrite_journal(&was, &left);
    0
}

/// `wingspan --keeper <own pid>` from the exe this runs from; `None` (logged) if it does not start.
pub fn spawn() -> Option<Child> {
    let exe = autostart::current_exe()
        .map_err(|e| log!("keeper: not started: {e}"))
        .ok()?;
    let started = Command::new(exe)
        .arg(KEEPER_ARG)
        .arg(std::process::id().to_string())
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match started {
        Ok(child) => {
            log!("keeper: started (pid {})", child.id());
            Some(child)
        }
        Err(e) => {
            log!("keeper: not started: {e}");
            None
        }
    }
}

/// At a clean quit (the journal empty by then): ended at once, waited for up to a second.
pub fn end(mut child: Child) {
    let _ = child.kill();
    // SAFETY: the child's own process handle, valid while `child` lives.
    unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), END_WITHIN_MS) };
}

#[derive(Default)]
struct Keeping {
    window: HWND,
    child: Option<Child>,
    /// The thread-pool wait that posts [`WM_KEEPER_ENDED`].
    wait: Option<HANDLE>,
    spawned: Option<Instant>,
    timer: bool,
    stopped: bool,
}

thread_local! {
    static KEEPING: RefCell<Keeping> = RefCell::new(Keeping::default());
}

/// Starts the keeper and watches it; `WINGSPAN_TEST_NO_KEEPER=1` (the journal's own tests) starts none.
pub fn start(window: HWND) {
    if std::env::var_os("WINGSPAN_TEST_NO_KEEPER").is_some_and(|v| v == "1") {
        log!("keeper: not started: WINGSPAN_TEST_NO_KEEPER is set");
        return;
    }
    KEEPING.with_borrow_mut(|k| k.window = window);
    launch();
}

fn launch() {
    let window = KEEPING.with_borrow(|k| k.window);
    let Some(child) = spawn() else {
        return;
    };
    let mut wait = HANDLE::default();
    // SAFETY: the process handle lives in `KEEPING` till the wait is unregistered; the callback only posts.
    let watched = unsafe {
        RegisterWaitForSingleObject(
            &mut wait,
            HANDLE(child.as_raw_handle()),
            Some(ended),
            Some(window.0.cast_const()),
            INFINITE,
            WT_EXECUTEONLYONCE,
        )
    };
    if let Err(e) = &watched {
        log!("keeper: not watched: {e}; not started again if it ends");
    }
    KEEPING.with_borrow_mut(|k| {
        k.child = Some(child);
        k.wait = watched.ok().map(|()| wait);
        k.spawned = Some(Instant::now());
    });
}

unsafe extern "system" fn ended(window: *mut c_void, _timed_out: BOOLEAN) {
    // SAFETY: wingspan's window, passed as the context; posting works from any thread.
    let _ = unsafe { PostMessageW(HWND(window), WM_KEEPER_ENDED, WPARAM(0), LPARAM(0)) };
}

/// Never waits for a callback: it only posts, and a late post finds no child.
fn unregister(wait: Option<HANDLE>) {
    if let Some(wait) = wait {
        // SAFETY: a wait this registered, unregistered once.
        let _ = unsafe { UnregisterWaitEx(wait, HANDLE::default()) };
    }
}

/// `WM_KEEPER_ENDED`: the keeper died while wingspan runs; started again, at most once a minute.
pub fn on_ended() {
    let Some((mut child, wait, spawned, window)) = KEEPING.with_borrow_mut(|k| {
        let child = k.child.take()?;
        Some((child, k.wait.take(), k.spawned, k.window))
    }) else {
        return;
    };
    unregister(wait);
    let code = child
        .try_wait()
        .ok()
        .flatten()
        .and_then(|status| status.code())
        .map_or_else(|| "code unknown".to_owned(), code_text);
    let since = spawned.map_or(RESPAWN_EVERY, |at| at.elapsed());
    let after = RESPAWN_EVERY.saturating_sub(since);
    log!(
        "keeper: ended ({code}); started again in {} s",
        after.as_secs()
    );
    if after.is_zero() {
        launch();
        return;
    }
    // SAFETY: a window of this thread; its `WM_TIMER` comes through the message loop.
    let set = unsafe { SetTimer(window, RESPAWN_TIMER, after.as_millis() as u32, None) } != 0;
    if set {
        KEEPING.with_borrow_mut(|k| k.timer = true);
    } else {
        launch();
    }
}

/// [`RESPAWN_TIMER`]: a minute after the last start.
pub fn on_timer() {
    let (window, stopped) = KEEPING.with_borrow_mut(|k| {
        k.timer = false;
        (k.window, k.stopped)
    });
    // SAFETY: a timer this thread set on its own window.
    let _ = unsafe { KillTimer(window, RESPAWN_TIMER) };
    if !stopped && KEEPING.with_borrow(|k| k.child.is_none()) {
        launch();
    }
}

/// At a clean quit: ended, unless the journal still lists windows and no update needs wingspan's exe free.
pub fn stop(handing_over: bool) {
    let listed = spaces::journal_now().1.len();
    if listed > 0 && !handing_over {
        log!("keeper: left running for {listed} still listed");
        // Not ended: dropping the `Child` leaves the process to replay once wingspan is gone.
        let _ = forget();
        return;
    }
    if let Some(child) = forget() {
        end(child);
    }
}

/// No more respawns, waits or timers; the keeper, if any, handed back.
fn forget() -> Option<Child> {
    let (window, child, wait, timer) = KEEPING.with_borrow_mut(|k| {
        k.stopped = true;
        (
            k.window,
            k.child.take(),
            k.wait.take(),
            std::mem::take(&mut k.timer),
        )
    });
    if timer {
        // SAFETY: a timer this thread set on its own window.
        let _ = unsafe { KillTimer(window, RESPAWN_TIMER) };
    }
    unregister(wait);
    child
}
