//! M8 gates: what Windows does with the shell's cloak, wingspan not started; run only when `--only` names them, each notes its numbers.

use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DWM_CLOAKED_SHELL;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::{
    GetCurrentThreadId, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    HWINEVENTHOOK, SetWinEventHook, UIA_ListItemControlTypeId, UnhookWinEvent,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LWIN, VK_MENU, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZESTART, FindWindowExW, GA_ROOT, GW_OWNER, GetAncestor, GetClientRect,
    GetWindow, GetWindowRect, GetWindowTextW, IsHungAppWindow, IsWindow, IsWindowVisible, IsZoomed,
    OBJID_WINDOW, PostMessageW, PostThreadMessageW, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, ShowWindowAsync, WINEVENT_OUTOFCONTEXT,
    WM_APP, WM_CLOSE, WM_QUIT, WindowFromPoint,
};
use windows::core::{HSTRING, PCWSTR, w};
use wingspan::cloak::Shell;
use wingspan::decide::{LATE_FOR, no_answer};
use wingspan::explorer;

use crate::checks::*;
use crate::driver::*;
use crate::input::*;
use crate::scenarios_core::snap_left;
use crate::scenarios_life::{ShellDown, hang_explorer, run_elevated};
use crate::windows::*;

/// What a follow gate counts as arriving with the action; later ones are noted as late.
const FOLLOW_WITHIN: Duration = Duration::from_secs(1);
/// How long a follow gate listens after its action (the VM can be slow).
const FOLLOW_WATCH: Duration = Duration::from_secs(3);
/// How soon a cloak or uncloak must read back.
const CLOAK_WAIT: Duration = Duration::from_secs(1);
/// A Store app's content window, a child of its `ApplicationFrameWindow`.
const CORE_WINDOW: &str = "Windows.UI.Core.CoreWindow";
const WINUI_CLASS: &str = "WinUIDesktopWin32WindowClass";
/// The shell's views: Alt+Tab and Task View.
const SHELL_VIEW: &str = "XamlExplorerHostIslandWindow";
/// `PrintWindow`: the window's DirectComposition content too.
const PW_RENDERFULLCONTENT: u32 = 2;
const ELEVATED: &str = "Elevated";
/// How long G1 retries a hide that finds no view.
const VIEW_WAIT: Duration = Duration::from_secs(4);
/// How long G1's Elevated window lives: past the gate's worst case (about 25 s on a loaded machine at patience 1); the gate's guard closes it sooner.
const ELEVATED_LIFE: Duration = Duration::from_secs(90);

pub fn is_gate(name: &str) -> bool {
    name.starts_with("gate_")
}

/// Every window a gate hid in this run, for [`sweep_gate_cloaks`].
static HIDDEN: Mutex<Vec<isize>> = Mutex::new(Vec::new());

/// The shell's cloak through one connection; when dropped, shows what it hid that is still hidden.
struct Cloaks {
    shell: Shell,
    hid: Vec<HWND>,
}

impl Cloaks {
    fn connect() -> Result<Cloaks, String> {
        let shell = Shell::connect().map_err(|e| format!("set-up: Shell::connect: {e}"))?;
        Ok(Cloaks {
            shell,
            hid: Vec::new(),
        })
    }

    fn hide(&mut self, hwnd: HWND) -> Result<(), String> {
        self.remember(hwnd);
        self.shell.hide(hwnd)
    }

    /// Once shown, the clean-up leaves it alone (a closed Store frame is cloaked by Windows).
    fn show(&mut self, hwnd: HWND) -> Result<(), String> {
        self.shell.show(hwnd)?;
        self.hid.retain(|&h| h != hwnd);
        HIDDEN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|&h| h != hwnd.0 as isize);
        Ok(())
    }

    /// Shown at the end even if another process hid it.
    fn remember(&mut self, hwnd: HWND) {
        if !self.hid.contains(&hwnd) {
            self.hid.push(hwnd);
        }
        let mut all = HIDDEN.lock().unwrap_or_else(PoisonError::into_inner);
        if !all.contains(&(hwnd.0 as isize)) {
            all.push(hwnd.0 as isize);
        }
    }

    /// A connection made after Explorer restarted.
    fn replace(&mut self, shell: Shell) {
        self.shell = shell;
    }
}

impl Drop for Cloaks {
    fn drop(&mut self) {
        for &hwnd in &self.hid {
            if let Some(shown) = show_if_hidden(Some(&self.shell), hwnd) {
                note(format!("clean-up: {shown}"));
            }
        }
    }
}

/// Shows `hwnd` if it exists shell-cloaked, through `shell` or else a fresh connection.
fn show_if_hidden(shell: Option<&Shell>, hwnd: HWND) -> Option<String> {
    // SAFETY: plain query.
    if !unsafe { IsWindow(hwnd) }.as_bool() || !cloaked_by_shell(hwnd) {
        return None;
    }
    let shown = shell
        .map_or_else(|| Err("no connection".to_owned()), |shell| shell.show(hwnd))
        .or_else(|_| Shell::connect().and_then(|fresh| fresh.show(hwnd)));
    Some(format!(
        "showed {} (still hidden by a gate): {shown:?}",
        describe(hwnd)
    ))
}

/// After the gates: no window they hid stays hidden, whatever went wrong.
pub fn sweep_gate_cloaks() {
    let hidden = std::mem::take(&mut *HIDDEN.lock().unwrap_or_else(PoisonError::into_inner));
    let shown: Vec<String> = hidden
        .into_iter()
        .filter_map(|raw| show_if_hidden(None, HWND(raw as *mut _)))
        .collect();
    if shown.is_empty() {
        println!("e2e: gates: sweep: no window left cloaked");
    }
    for line in shown {
        println!("e2e: gates: sweep: {line}");
    }
}

/// `--cloak-hold <hwnd>`: hides the window with the shell's cloak, says `cloaked`, waits to die.
pub fn cloak_hold(raw: isize) -> i32 {
    match Shell::connect().and_then(|shell| shell.hide(HWND(raw as *mut _)).map(|()| shell)) {
        Ok(_shell) => {
            println!("cloaked");
            loop {
                thread::sleep(Duration::from_secs(3600));
            }
        }
        Err(e) => {
            println!("cloak-hold: {e}");
            1
        }
    }
}

/// `--late-call <hwnd>` shows the window with the shell's cloak, as the keeper would; `--late-call drop` lets go of its connection a second after it said `connected`, and says how long that took.
pub fn late_call(what: &str) -> i32 {
    if what != "drop" {
        println!("asking");
    }
    let done = Shell::connect().and_then(|shell| {
        if what != "drop" {
            return shell.show(HWND(hwnd_value(what)? as *mut _));
        }
        println!("connected");
        thread::sleep(Duration::from_secs(1));
        let asked = Instant::now();
        drop(shell);
        println!("{} ms", asked.elapsed().as_millis());
        Ok(())
    });
    if let Err(e) = &done {
        println!("late-call: {e}");
    }
    i32::from(done.is_err())
}

/// What `WindowFromPoint` finds at `point`: the window there and its top-level window.
fn hit(point: POINT) -> (HWND, HWND) {
    // SAFETY: plain queries.
    unsafe {
        let at = WindowFromPoint(point);
        (at, GetAncestor(at, GA_ROOT))
    }
}

/// Whether `WindowFromPoint` at `point` finds `target` or a Store app's content window.
fn hits(target: HWND, point: POINT) -> bool {
    let (at, top) = hit(point);
    top == target || class_name(at) == CORE_WINDOW
}

fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: plain query into a RECT that outlives it.
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    rect
}

pub fn centre(rect: RECT) -> POINT {
    POINT {
        x: (rect.left + rect.right) / 2,
        y: (rect.top + rect.bottom) / 2,
    }
}

fn title_of(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed along with it.
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(len).unwrap_or(0)])
}

/// A window event as the log saw it arrive.
#[derive(Clone, Copy)]
pub struct Event {
    pub kind: u32,
    pub hwnd: isize,
    pub at: Instant,
}

static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32 {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Event {
                kind: event,
                hwnd: hwnd.0 as isize,
                at: Instant::now(),
            });
    }
}

/// Cloak, uncloak, foreground and minimize events from a hook thread, stamped as they arrive; one at a time.
pub struct WinEvents {
    thread: u32,
    pump: Option<JoinHandle<()>>,
}

impl WinEvents {
    pub fn start() -> Result<WinEvents, String> {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let (sent, received) = mpsc::channel();
        let pump = thread::spawn(move || {
            // SAFETY: `on_event` is a WINEVENTPROC; this thread pumps messages until told to quit.
            let hooks = unsafe {
                [
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        None,
                        Some(on_event),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    ),
                    SetWinEventHook(
                        EVENT_SYSTEM_MINIMIZESTART,
                        EVENT_SYSTEM_MINIMIZESTART,
                        None,
                        Some(on_event),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    ),
                    SetWinEventHook(
                        EVENT_OBJECT_CLOAKED,
                        EVENT_OBJECT_UNCLOAKED,
                        None,
                        Some(on_event),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT,
                    ),
                ]
            };
            let set = hooks.iter().all(|hook| !hook.is_invalid());
            // SAFETY: plain query.
            let _ = sent.send((unsafe { GetCurrentThreadId() }, set));
            if set {
                pump_messages();
            }
            for hook in hooks {
                // SAFETY: a hook this thread set (an invalid one just fails).
                let _ = unsafe { UnhookWinEvent(hook) };
            }
        });
        match received.recv_timeout(patient(TIMEOUT)) {
            Ok((thread, true)) => Ok(WinEvents {
                thread,
                pump: Some(pump),
            }),
            Ok((_, false)) => Err("set-up: SetWinEventHook failed".to_owned()),
            Err(e) => Err(format!("set-up: event log: {e}")),
        }
    }

    /// Everything from `since` on.
    pub fn since(&self, since: Instant) -> Vec<Event> {
        EVENTS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|event| event.at >= since)
            .copied()
            .collect()
    }
}

impl Drop for WinEvents {
    fn drop(&mut self) {
        if let Some(pump) = self.pump.take() {
            // SAFETY: posting to a thread of this driver.
            let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = pump.join();
        }
    }
}

/// What arrived for one window after an action, and how it was [`FOLLOW_WATCH`] later.
struct Followed {
    hwnd: HWND,
    uncloaked: Option<Duration>,
    foreground: Option<Duration>,
    still_cloaked: bool,
    foreground_now: HWND,
}

impl Followed {
    fn arrived(&self) -> bool {
        self.uncloaked.is_some() || self.foreground.is_some()
    }
}

impl std::fmt::Display for Followed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let when = |at: Option<Duration>| match at {
            Some(at) if at <= FOLLOW_WITHIN => format!("+{} ms", at.as_millis()),
            Some(at) => format!("+{} ms (late)", at.as_millis()),
            None => "none".to_owned(),
        };
        let now = if self.foreground_now == self.hwnd {
            "it".to_owned()
        } else {
            describe(self.foreground_now)
        };
        write!(
            f,
            "EVENT_OBJECT_UNCLOAKED {}, EVENT_SYSTEM_FOREGROUND {}; {} s later still shell-cloaked: {}, foreground: {now}",
            when(self.uncloaked),
            when(self.foreground),
            FOLLOW_WATCH.as_secs(),
            self.still_cloaked
        )
    }
}

/// Listens [`FOLLOW_WATCH`] from `since` for what arrives for `hwnd`.
fn follow(events: &WinEvents, hwnd: HWND, since: Instant) -> Followed {
    let until = since + patient(FOLLOW_WATCH);
    if let Some(left) = until.checked_duration_since(Instant::now()) {
        thread::sleep(left);
    }
    let seen = events.since(since);
    let first = |kind: u32| {
        seen.iter()
            .find(|event| event.kind == kind && event.hwnd == hwnd.0 as isize)
            .map(|event| event.at.duration_since(since))
    };
    Followed {
        hwnd,
        uncloaked: first(EVENT_OBJECT_UNCLOAKED),
        foreground: first(EVENT_SYSTEM_FOREGROUND),
        still_cloaked: cloaked_by_shell(hwnd),
        foreground_now: foreground(),
    }
}

/// Hides `hwnd` and waits for `DWMWA_CLOAKED` to say so.
fn hidden(cloaks: &mut Cloaks, hwnd: HWND, what: &str) -> Result<(), String> {
    cloaks
        .hide(hwnd)
        .map_err(|e| format!("set-up: hide {what}: {e}"))?;
    ensure!(
        wait_until(CLOAK_WAIT, || cloaked_by_shell(hwnd)),
        "set-up: hide {what} answered Ok but DWMWA_CLOAKED is {}",
        cloak_flags(hwnd)
    );
    Ok(())
}

fn names(elements: &[Element]) -> Vec<&str> {
    elements.iter().map(|e| e.name.as_str()).collect()
}

/// Its taskbar button: by its app's name (the taskbar groups by app), else by its title.
fn button_of(w: &TestWindow) -> Option<RECT> {
    taskbar_button(w.app()).or_else(|| taskbar_button(w.title()))
}

/// [`button_of`] within [`TIMEOUT`]; the error lists the buttons there are.
pub fn wait_for_button(w: &TestWindow) -> Result<RECT, String> {
    let mut button = None;
    if wait_until(TIMEOUT, || {
        button = button_of(w);
        button.is_some()
    }) {
        return Ok(button.unwrap_or_default());
    }
    Err(format!(
        "no taskbar button named {:?} or {:?}; buttons: {:?}",
        w.app(),
        w.title(),
        names(&taskbar_buttons())
    ))
}

/// Hides `w`, clicks its taskbar button, and listens (`front` takes the foreground first).
fn taskbar_click(
    cloaks: &mut Cloaks,
    w: &TestWindow,
    front: &TestWindow,
) -> Result<Followed, String> {
    if cloaked_by_shell(w.hwnd()) {
        let _ = cloaks.show(w.hwnd());
    }
    front.activate();
    hidden(cloaks, w.hwnd(), w.title())?;
    let button = wait_for_button(w)?;
    let events = WinEvents::start()?;
    let since = Instant::now();
    click_at(centre(button));
    Ok(follow(&events, w.hwnd(), since))
}

/// Esc while a shell view (Alt+Tab, Task View) has the foreground, when dropped.
pub struct ViewClosed;

impl Drop for ViewClosed {
    fn drop(&mut self) {
        for _ in 0..3 {
            if class_name(foreground()) != SHELL_VIEW {
                return;
            }
            chord(&[VK_ESCAPE]);
            wait_until(TIMEOUT, || class_name(foreground()) != SHELL_VIEW);
        }
    }
}

/// Alt held down until dropped.
pub struct AltHeld;

impl AltHeld {
    pub fn down() -> AltHeld {
        send(&[key(VK_MENU, false)], "Alt down");
        AltHeld
    }
}

impl Drop for AltHeld {
    fn drop(&mut self) {
        send(&[key(VK_MENU, true)], "Alt up");
    }
}

/// G1: the cloak of a normal process hides an elevated window.
pub fn gate_elevated_cloaks(_ctx: &Ctx) -> Result<(), String> {
    ensure!(
        find_test_window(ELEVATED).is_none(),
        "set-up: an Elevated window from an earlier run is still open"
    );
    let e2e = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    run_elevated(&format!(
        "start \"\" \"{}\" --window {ELEVATED} --self-activate --self-close-after-ms {}\r\n",
        e2e.display(),
        ELEVATED_LIFE.as_millis()
    ))?;
    // The driver cannot close it: the guard has it killed as administrator, else it closes itself.
    let _gone = ElevatedGone;
    let hwnd = wait_for(READY_TIMEOUT, || {
        find_test_window(ELEVATED).ok_or_else(|| "no Elevated window".to_owned())
    })
    .map_err(|e| format!("set-up: {e}"))?;
    let opened_at = Instant::now();
    // SAFETY: a message the window ignores; Windows refuses it from a non-elevated program.
    let posted = unsafe { PostMessageW(hwnd, WM_APP + 2, WPARAM(0), LPARAM(0)) };
    ensure!(
        posted.is_err(),
        "set-up: the Elevated window takes messages from the driver: it is not elevated"
    );
    ensure!(
        wait_until(TIMEOUT, || foreground() == hwnd),
        "set-up: the Elevated window did not take the foreground (foreground: {})",
        foreground_text()
    );
    let middle = centre(window_rect(hwnd));
    let mut cloaks = Cloaks::connect()?;
    // A new window's view may come a moment late: retry, and say how long it took.
    let asked = Instant::now();
    let mut tries = 0;
    let mut hid = Err(String::new());
    let mut first_error = None;
    wait_until(VIEW_WAIT, || {
        tries += 1;
        hid = cloaks.hide(hwnd);
        if let Err(e) = &hid {
            first_error.get_or_insert_with(|| e.clone());
            thread::sleep(Duration::from_millis(250));
        }
        hid.is_ok()
    });
    note(format!(
        "Explorer started {} ago; hide tried {tries} times in {} ms, first error: {}",
        shell_age().map_or("?".to_owned(), |age| format!("{} s", age.as_secs())),
        asked.elapsed().as_millis(),
        first_error.as_deref().unwrap_or("none")
    ));
    let cloaked = wait_until(CLOAK_WAIT, || cloaked_by_shell(hwnd));
    let flags = cloak_flags(hwnd);
    wait_until(CLOAK_WAIT, || hit(middle).1 != hwnd);
    let found = hit(middle).1;
    let shown = cloaks.show(hwnd);
    let back = wait_until(CLOAK_WAIT, || {
        cloak_flags(hwnd) == 0 && hit(middle).1 == hwnd
    });
    note(format!(
        "hide {hid:?}, DWMWA_CLOAKED {flags}, at its centre: {}; show {shown:?}, DWMWA_CLOAKED {}, at its centre: {}",
        describe(found),
        cloak_flags(hwnd),
        describe(hit(middle).1)
    ));
    // SAFETY: plain query.
    let alive = unsafe { IsWindow(hwnd) }.as_bool();
    ensure!(
        alive,
        "set-up: the Elevated window closed during the gate ({} s after it opened, life {} s): no verdict",
        opened_at.elapsed().as_secs(),
        ELEVATED_LIFE.as_secs()
    );
    ensure!(hid.is_ok(), "hide failed: {hid:?}");
    ensure!(
        cloaked,
        "hide answered Ok but DWMWA_CLOAKED is {flags}, not DWM_CLOAKED_SHELL"
    );
    ensure!(
        found != hwnd,
        "shell-cloaked, but WindowFromPoint at its centre still finds it"
    );
    ensure!(
        shown.is_ok() && back,
        "not visible again after show: {shown:?}, DWMWA_CLOAKED {}",
        cloak_flags(hwnd)
    );
    Ok(())
}

/// How long ago the shell's explorer.exe started.
fn shell_age() -> Option<Duration> {
    let pid = shell_pid()?;
    let (mut created, mut exited, mut kernel, mut user) = Default::default();
    // SAFETY: plain queries into locals that outlive them; the handle is closed here.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let asked = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(process);
        asked.ok()?;
    }
    // SAFETY: plain query.
    let now = unsafe { GetSystemTimeAsFileTime() };
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    // FILETIME counts 100 ns.
    Some(Duration::from_micros(
        ticks(now).saturating_sub(ticks(created)) / 10,
    ))
}

/// When dropped: has the Elevated window killed as administrator and waits till it is gone, at worst at the end of [`ELEVATED_LIFE`].
struct ElevatedGone;

impl Drop for ElevatedGone {
    fn drop(&mut self) {
        if let Some(window) = find_test_window(ELEVATED) {
            let _ = run_elevated(&format!("taskkill /f /pid {}\r\n", window_pid(window)));
        }
        wait_until(ELEVATED_LIFE + TIMEOUT, || {
            find_test_window(ELEVATED).is_none()
        });
    }
}

/// Hides `target` over `under` and shows it again: what is at its centre, where a click goes.
fn hides_and_clicks_through(
    cloaks: &mut Cloaks,
    target: HWND,
    under: &TestWindow,
    label: &str,
) -> Result<String, String> {
    let rect = window_rect(target);
    let middle = centre(rect);
    under.place(
        rect.left,
        rect.top,
        rect.right - rect.left,
        rect.bottom - rect.top,
    );
    // SAFETY: a z-order change of a test window: just under `target`, not activated.
    let _ = unsafe {
        SetWindowPos(
            under.hwnd(),
            target,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
    ensure!(
        wait_until(TIMEOUT, || hits(target, middle)),
        "set-up: {label} is not on top at its centre ({}, {}): {}",
        middle.x,
        middle.y,
        describe(hit(middle).1)
    );
    let clicks = under.clicks();
    let hid = cloaks.hide(target);
    let cloaked = wait_until(CLOAK_WAIT, || cloak_flags(target) != 0);
    let flags = cloak_flags(target);
    // SAFETY: plain query with a static class name.
    let core = unsafe {
        FindWindowExW(
            target,
            HWND::default(),
            &HSTRING::from(CORE_WINDOW),
            PCWSTR::null(),
        )
    }
    .ok()
    .map(|core| format!(" (its CoreWindow {})", cloak_flags(core)))
    .unwrap_or_default();
    wait_until(CLOAK_WAIT, || !hits(target, middle));
    let (at, top) = hit(middle);
    let still_hit = hits(target, middle);
    click_at(middle);
    let reached = wait_until(CLOAK_WAIT, || under.clicks() > clicks);
    let shown = cloaks.show(target);
    let back = wait_until(CLOAK_WAIT, || cloak_flags(target) == 0);
    let text = format!(
        "{label}: hide {hid:?}, DWMWA_CLOAKED {flags}{core}; at its centre: {} (top {}); a click there {} the window below; show {shown:?}, then DWMWA_CLOAKED {}",
        describe(at),
        describe(top),
        if reached { "reached" } else { "did not reach" },
        cloak_flags(target)
    );
    let mut problems = Vec::new();
    if let Err(e) = &hid {
        problems.push(format!("hide failed: {e}"));
    } else if !cloaked || flags != DWM_CLOAKED_SHELL {
        problems.push(format!("not shell-cloaked (DWMWA_CLOAKED {flags})"));
    }
    if still_hit {
        problems.push("WindowFromPoint still finds it".to_owned());
    }
    if !reached {
        problems.push("the click did not reach the window below".to_owned());
    }
    if shown.is_err() || !back {
        problems.push("not visible again after show".to_owned());
    }
    if problems.is_empty() {
        Ok(text)
    } else {
        Err(format!("{text}: {}", problems.join(", ")))
    }
}

/// A Store app's frame by its title, if shown.
fn store_frame(title: &str) -> Option<HWND> {
    // SAFETY: plain query with a static class name and a NUL-terminated title.
    let frame = unsafe {
        FindWindowExW(
            HWND::default(),
            HWND::default(),
            w!("ApplicationFrameWindow"),
            &HSTRING::from(title),
        )
    }
    .ok()?;
    // SAFETY: plain query.
    unsafe { IsWindowVisible(frame) }.as_bool().then_some(frame)
}

/// Shows and closes a Store app's frame when dropped, whatever the gate's outcome.
struct FrameClosed(&'static str);

impl Drop for FrameClosed {
    fn drop(&mut self) {
        if let Some(frame) = store_frame(self.0) {
            // A frame the host keeps for the next start must not come back hidden.
            show_if_hidden(None, frame);
            // SAFETY: posting to a window that exists; no pointers.
            let _ = unsafe { PostMessageW(frame, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            wait_until(TIMEOUT, || store_frame(self.0).is_none());
        }
    }
}

/// Runs `command` and waits for the Store frame titled `title`, with its app in it.
fn open_frame(title: &str, command: &[&str]) -> Result<HWND, String> {
    Command::new(command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("not testable: start {title}: {e}"))?;
    let frame = wait_for(TIMEOUT * 3, || {
        store_frame(title).ok_or_else(|| format!("not testable: no {title} window"))
    })?;
    // SAFETY: plain query with a static class name.
    let has_app = || {
        unsafe {
            FindWindowExW(
                frame,
                HWND::default(),
                &HSTRING::from(CORE_WINDOW),
                PCWSTR::null(),
            )
        }
        .is_ok()
    };
    if !wait_until(TIMEOUT * 3, has_app) {
        note(format!("{title}: no {CORE_WINDOW} in its frame yet"));
    }
    Ok(frame)
}

/// G2: Store apps (ApplicationFrameHost) hide and let clicks through.
pub fn gate_store_cloaks(_ctx: &Ctx) -> Result<(), String> {
    let under = TestWindow::open("Gate under");
    let mut cloaks = Cloaks::connect()?;
    let apps: [(&'static str, &[&str]); 2] = [
        ("Calculator", &["calc.exe"]),
        (
            "Settings",
            &["cmd", "/d", "/c", "start", "", "ms-settings:"],
        ),
    ];
    let mut failed = Vec::new();
    for (title, command) in apps {
        drop(FrameClosed(title));
        let _closed = FrameClosed(title);
        let outcome = open_frame(title, command)
            .and_then(|frame| hides_and_clicks_through(&mut cloaks, frame, &under, title));
        match outcome {
            Ok(text) => note(text),
            Err(e) => {
                note(&e);
                failed.push(e);
            }
        }
    }
    ensure!(failed.is_empty(), "{}", failed.join("; "));
    Ok(())
}

/// Shown top-level windows of class [`WINUI_CLASS`].
fn winui_windows() -> Vec<HWND> {
    let mut found = Vec::new();
    let mut after = HWND::default();
    // SAFETY: plain queries with a NUL-terminated class name.
    while let Ok(next) = unsafe {
        FindWindowExW(
            HWND::default(),
            after,
            &HSTRING::from(WINUI_CLASS),
            PCWSTR::null(),
        )
    } {
        after = next;
        // SAFETY: plain query.
        if unsafe { IsWindowVisible(next) }.as_bool() {
            found.push(next);
        }
    }
    found
}

/// Closes new WinUI windows and any app picker when dropped; holds those there before, and whether Photos ran before (it stays after its window closes).
struct WinUiClosed(Vec<HWND>, bool);

impl Drop for WinUiClosed {
    fn drop(&mut self) {
        for hwnd in winui_windows() {
            if self.0.contains(&hwnd) {
                continue;
            }
            show_if_hidden(None, hwnd);
            let pid = window_pid(hwnd);
            // SAFETY: posting to a window that exists; no pointers.
            let _ = unsafe { PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
            // SAFETY: plain query.
            if !wait_until(TIMEOUT, || !unsafe { IsWindow(hwnd) }.as_bool()) {
                taskkill(&["/f", "/pid", &pid.to_string()]);
            }
        }
        // Shown by `start ms-photos:` when Photos is missing.
        taskkill(&["/f", "/im", "OpenWith.exe"]);
        if !self.1 {
            taskkill(&["/f", "/im", "Photos.exe"]);
        }
    }
}

/// Whether a process of that file name runs.
fn running(image: &str) -> bool {
    Command::new("tasklist")
        .args(["/nh", "/fi", &format!("imagename eq {image}")])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .to_ascii_lowercase()
                .contains(&image.to_ascii_lowercase())
        })
}

fn taskkill(args: &[&str]) -> bool {
    Command::new("taskkill")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// A client area as `PrintWindow` drew it: 0xRRGGBB pixels, row by row from the top.
struct Picture {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

/// The colours of a strip of a picture: how many, and the first.
#[derive(PartialEq)]
struct Strip {
    colours: usize,
    first: u32,
}

impl Strip {
    fn of(picture: &Picture, rows: i32) -> Strip {
        let from = ((picture.height - rows).max(0) * picture.width) as usize;
        let strip = &picture.pixels[from..];
        let colours: HashSet<u32> = strip.iter().copied().collect();
        Strip {
            colours: colours.len(),
            first: strip.first().copied().unwrap_or(0),
        }
    }
}

impl std::fmt::Display for Strip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.colours == 1 {
            write!(f, "one colour #{:06X}", self.first)
        } else {
            write!(f, "{} colours", self.colours)
        }
    }
}

/// Its client area through `PrintWindow(PW_CLIENTONLY | PW_RENDERFULLCONTENT)`.
fn print_client(hwnd: HWND) -> Result<Picture, String> {
    let mut client = RECT::default();
    // SAFETY: plain query into a RECT that outlives it.
    unsafe { GetClientRect(hwnd, &mut client) }.map_err(|e| format!("client rect: {e}"))?;
    let (width, height) = (client.right, client.bottom);
    ensure!(
        width > 0 && height > 50,
        "client area {width}x{height} is too small"
    );
    let mut pixels = vec![0u32; (width * height) as usize];
    // SAFETY: GDI objects made here and freed here; `pixels` holds `height` rows of 32-bit pixels.
    let (printed, rows) = unsafe {
        let screen = GetDC(HWND::default());
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let old = SelectObject(dc, bitmap);
        let printed = PrintWindow(
            hwnd,
            dc,
            PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT),
        );
        SelectObject(dc, old);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let rows = GetDIBits(
            dc,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(dc);
        ReleaseDC(HWND::default(), screen);
        (printed.as_bool(), rows)
    };
    ensure!(printed, "PrintWindow failed");
    ensure!(rows == height, "GetDIBits read {rows} of {height} rows");
    for pixel in &mut pixels {
        *pixel &= 0x00FF_FFFF;
    }
    Ok(Picture {
        width,
        height,
        pixels,
    })
}

/// Sets its outer size without waiting on it; whether it took within [`TIMEOUT`].
fn resize(hwnd: HWND, width: i32, height: i32) -> Result<bool, String> {
    // SAFETY: an async move of another program's window: the driver never waits on it.
    unsafe {
        SetWindowPos(
            hwnd,
            HWND::default(),
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .map_err(|e| format!("resize: {e}"))?;
    Ok(wait_until(TIMEOUT, || {
        let now = window_rect(hwnd);
        now.right - now.left == width && now.bottom - now.top == height
    }))
}

/// The share of the bottom `rows` rows two same-sized pictures have alike, in percent.
fn bottom_alike(a: &Picture, b: &Picture, rows: i32) -> Option<usize> {
    if (a.width, a.height) != (b.width, b.height) {
        return None;
    }
    let from = ((a.height - rows).max(0) * a.width) as usize;
    let (a, b) = (&a.pixels[from..], &b.pixels[from..]);
    let alike = a.iter().zip(b).filter(|(x, y)| x == y).count();
    Some(alike * 100 / a.len().max(1))
}

/// Resized by 100 px while hidden, then shown: blank if the bottom 50 px are one colour 1 s later (research #1782), unless they are after a visible re-layout too; 3 s later is only reported.
fn repaints_after_hidden_resize(cloaks: &mut Cloaks, hwnd: HWND) -> Result<String, String> {
    let before = print_client(hwnd).map_err(|e| format!("before: {e}"))?;
    let rect = window_rect(hwnd);
    let (width, height) = (rect.right - rect.left + 100, rect.bottom - rect.top + 100);
    hidden(cloaks, hwnd, "the WinUI window")?;
    let resized = resize(hwnd, width, height)?;
    let shown = cloaks.show(hwnd);
    let back = wait_until(CLOAK_WAIT, || cloak_flags(hwnd) == 0);
    thread::sleep(Duration::from_secs(1));
    let soon = print_client(hwnd).map_err(|e| format!("1 s after: {e}"))?;
    thread::sleep(Duration::from_secs(2));
    let after = print_client(hwnd).map_err(|e| format!("3 s after: {e}"))?;
    // What a whole repaint at that size looks like: laid out again while visible.
    let relaid = resize(hwnd, width - 1, height)? && {
        thread::sleep(Duration::from_millis(500));
        resize(hwnd, width, height)?
    };
    thread::sleep(Duration::from_secs(1));
    let reference = print_client(hwnd).map_err(|e| format!("reference: {e}"))?;
    let _ = resize(hwnd, rect.right - rect.left, rect.bottom - rect.top);
    let (bottom_before, bottom_soon, bottom_after, bottom_reference) = (
        Strip::of(&before, 50),
        Strip::of(&soon, 50),
        Strip::of(&after, 50),
        Strip::of(&reference, 50),
    );
    let alike = |picture: &Picture| {
        bottom_alike(picture, &reference, 50)
            .map_or("not comparable (sizes differ)".to_owned(), |p| {
                format!("{p}% alike")
            })
    };
    let text = format!(
        "resized while hidden to {width}x{height}: {resized}; show {shown:?}, visible: {back}; client {}x{} before, {}x{} 1 s after show; whole client before: {}, 1 s after show: {}; bottom 50 px before: {bottom_before}, 1 s after show: {bottom_soon}, 3 s after (note only): {bottom_after}, after a visible re-layout at that size ({relaid}): {bottom_reference}; vs re-layout: 1 s {}, 3 s {}",
        before.width,
        before.height,
        soon.width,
        soon.height,
        Strip::of(&before, before.height),
        Strip::of(&soon, soon.height),
        alike(&soon),
        alike(&after),
    );
    ensure!(
        resized,
        "set-up: {text}: the resize while hidden did not take"
    );
    ensure!(
        shown.is_ok() && back,
        "{text}: not visible again after show"
    );
    ensure!(
        bottom_reference.colours > 1,
        "set-up: {text}: the re-laid-out window's bottom 50 px is one colour too, so one colour 1 s after show proves nothing"
    );
    ensure!(
        bottom_soon.colours > 1,
        "{text}: half blank: the bottom 50 px is one colour 1 s after show"
    );
    Ok(text)
}

/// Where G3 puts the Photos window first, on the main screen.
const PHOTOS: RECT = RECT {
    left: 120,
    top: 60,
    right: 840,
    bottom: 600,
};

/// A picture Windows 11 ships, so Photos shows something; else `ms-photos:` alone.
const PICTURES: [&str; 2] = [
    r"C:\Windows\Web\Wallpaper\Windows\img0.jpg",
    r"C:\Windows\Web\Screen\img100.jpg",
];

/// G3: a WinUI 3 window (Photos) hides, lets clicks through and repaints whole after a resize.
pub fn gate_winui_cloaks(_ctx: &Ctx) -> Result<(), String> {
    let under = TestWindow::open("Gate under");
    let before = winui_windows();
    let _closed = WinUiClosed(before.clone(), running("Photos.exe"));
    let opened = PICTURES
        .into_iter()
        .find(|picture| std::path::Path::new(picture).is_file())
        .unwrap_or("ms-photos:");
    note(format!("start {opened}"));
    Command::new("cmd")
        .args(["/d", "/c", "start", "", opened])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("not testable: start {opened}: {e}"))?;
    let mut window = None;
    if !wait_until(Duration::from_secs(30), || {
        window = winui_windows().into_iter().find(|w| !before.contains(w));
        window.is_some()
    }) {
        return Err(format!(
            "not testable: no shown top-level {WINUI_CLASS} window within 30 s of `start {opened}` (foreground: {})",
            foreground_text()
        ));
    }
    let window = window.unwrap_or_default();
    note(format!(
        "WinUI window: {} titled {:?}",
        describe(window),
        title_of(window)
    ));
    // SAFETY: plain query.
    if unsafe { IsZoomed(window) }.as_bool() {
        // SAFETY: an async show of another program's window.
        let _ = unsafe { ShowWindowAsync(window, SW_RESTORE) };
        // SAFETY: plain query.
        wait_until(TIMEOUT, || !unsafe { IsZoomed(window) }.as_bool());
    }
    // The same place every run (Photos keeps the size it closes at).
    // SAFETY: an async move of another program's window.
    let _ = unsafe {
        SetWindowPos(
            window,
            HWND::default(),
            PHOTOS.left,
            PHOTOS.top,
            PHOTOS.right - PHOTOS.left,
            PHOTOS.bottom - PHOTOS.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
    wait_until(TIMEOUT, || window_rect(window) == PHOTOS);
    // Its first paint, under emulation.
    thread::sleep(Duration::from_secs(2));
    let mut cloaks = Cloaks::connect()?;
    let mut failed = Vec::new();
    for outcome in [
        hides_and_clicks_through(&mut cloaks, window, &under, "Photos"),
        repaints_after_hidden_resize(&mut cloaks, window),
    ] {
        match outcome {
            Ok(text) => note(text),
            Err(e) => {
                note(&e);
                failed.push(e);
            }
        }
    }
    ensure!(failed.is_empty(), "{}", failed.join("; "));
    Ok(())
}

/// G4a: a taskbar click on a hidden window's button, then on a group's thumbnail.
pub fn gate_follow_taskbar(_ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver("gate-taskbar.exe");
    let w = TestWindow::open_helper(
        "Gate taskbar",
        &Helper {
            exe: Some(&exe),
            ..Default::default()
        },
    );
    let front = TestWindow::open("Gate front");
    let mut cloaks = Cloaks::connect()?;
    let single = taskbar_click(&mut cloaks, &w, &front)?;
    note(format!("its own button: {single}"));

    if cloaked_by_shell(w.hwnd()) {
        let _ = cloaks.show(w.hwnd());
    }
    // The group: the driver's two hidden windows, nothing else of the driver's.
    drop(front);
    let group = [
        TestWindow::open("Gate group 1"),
        TestWindow::open("Gate group 2"),
    ];
    for g in &group {
        hidden(&mut cloaks, g.hwnd(), g.title())?;
    }
    // Hidden, they no longer cover it.
    w.activate();
    let button = wait_for_button(&group[0])?;
    let mut thumbnail = None;
    for click in 1..=2 {
        click_at(centre(button));
        let listed = wait_until(TIMEOUT, || {
            thumbnail = shell_items()
                .into_iter()
                .filter(|item| item.name.starts_with("Gate group"))
                .min_by_key(|item| (item.rect.left, item.rect.top));
            thumbnail.is_some()
        });
        if listed {
            break;
        }
        let items = shell_items();
        let views = shell_views_text();
        chord(&[VK_ESCAPE]);
        let text = format!(
            "group button click {click}: no thumbnail named \"Gate group …\" (shell items {:?}; {views})",
            names(&items)
        );
        if click == 2 {
            return Err(format!("its own button: {single}; {text}"));
        }
        note(text);
        thread::sleep(Duration::from_secs(1));
    }
    let thumbnail = thumbnail.unwrap_or_else(|| unreachable!());
    let target = if thumbnail.name.starts_with(group[1].title()) {
        &group[1]
    } else {
        &group[0]
    };
    let events = WinEvents::start()?;
    let since = Instant::now();
    click_at(centre(thumbnail.rect));
    let grouped = follow(&events, target.hwnd(), since);
    note(format!(
        "group: first thumbnail {:?} ({} named, at {}, {}): {grouped}",
        thumbnail.name,
        target.title(),
        thumbnail.rect.left,
        thumbnail.rect.top
    ));
    ensure!(
        single.uncloaked.is_some() && grouped.uncloaked.is_some(),
        "no EVENT_OBJECT_UNCLOAKED on every path: its own button: {single}; group thumbnail: {grouped}"
    );
    Ok(())
}

/// The list items of the shell's views, named, in tree order.
fn list_items() -> Vec<String> {
    shell_items()
        .into_iter()
        .filter(|item| item.kind == UIA_ListItemControlTypeId.0)
        .map(|item| item.name)
        .collect()
}

/// Alt held, Tab once: Alt still held, and Alt+Tab's list once it names `title`; UI Automation reads it only the first time in an Explorer, later it is empty, with why.
pub fn alt_tab_to(title: &str) -> (AltHeld, String) {
    let alt = AltHeld::down();
    send(&[key(VK_TAB, false), key(VK_TAB, true)], "Tab");
    let mut list = Vec::new();
    let named = wait_until(TIMEOUT, || {
        list = list_items();
        list.iter().any(|name| name.starts_with(title))
    });
    let text = if named {
        format!("{list:?}")
    } else {
        format!("{list:?} (not read: {})", shell_views_text())
    };
    (alt, text)
}

/// G4b: `Alt+Tab` to a hidden window; then `Alt+Tab`, `Esc` with it selected.
pub fn gate_follow_alt_tab(_ctx: &Ctx) -> Result<(), String> {
    let mut h = TestWindow::open("Gate alt hidden");
    let mut front = TestWindow::open("Gate alt front");
    let events = WinEvents::start()?;
    let mut cloaks = Cloaks::connect()?;
    hidden(&mut cloaks, h.hwnd(), h.title())?;
    let closed = ViewClosed;
    let (alt, list) = alt_tab_to(h.title());
    let since = Instant::now();
    drop(alt);
    let picked = follow(&events, h.hwnd(), since);
    note(format!(
        "Alt+Tab list with Alt held: {list}; Alt up on the second (hidden) one: {picked}"
    ));

    if cloaked_by_shell(h.hwnd()) {
        let _ = cloaks.show(h.hwnd());
    }
    front.activate();
    hidden(&mut cloaks, h.hwnd(), h.title())?;
    let (alt, list) = alt_tab_to(h.title());
    let since = Instant::now();
    chord(&[VK_ESCAPE]);
    drop(alt);
    let escaped = follow(&events, h.hwnd(), since);
    let on_hidden = foreground() == h.hwnd() && cloaked_by_shell(h.hwnd());
    note(format!(
        "Alt+Tab, Esc with it selected (list {list}): {escaped}; focus on a hidden window: {on_hidden}"
    ));
    let verdict = if picked.arrived() {
        Ok(())
    } else {
        Err(format!(
            "Alt+Tab to the hidden window: neither event arrived: {picked}"
        ))
    };
    if cloaked_by_shell(h.hwnd()) {
        let _ = cloaks.show(h.hwnd());
    }
    drop(closed);
    with_clean_up(verdict, close_patiently(&mut [&mut front, &mut h]))
}

/// Room for a loaded machine to close a gate's own windows (times the driver's patience).
const CLEAN_UP_WAIT: Duration = Duration::from_secs(20);

/// Closes a gate's own windows; one still open is a set-up error naming it, never a verdict.
fn close_patiently(windows: &mut [&mut TestWindow]) -> Result<(), String> {
    let mut open = Vec::new();
    for window in windows.iter_mut() {
        let hwnd = window.hwnd();
        if !window.close_within(CLEAN_UP_WAIT) {
            // SAFETY: plain query.
            let hung = unsafe { IsHungAppWindow(hwnd) }.as_bool();
            open.push(format!("{:?} (hung: {hung})", window.title()));
        }
    }
    ensure!(
        open.is_empty(),
        "set-up: clean-up: still open {} s after WM_CLOSE: {}",
        patient(CLEAN_UP_WAIT).as_secs(),
        open.join(", ")
    );
    Ok(())
}

/// The gate's verdict, unless its clean-up failed: then a set-up error that still names the verdict.
fn with_clean_up(verdict: Result<(), String>, clean_up: Result<(), String>) -> Result<(), String> {
    match (verdict, clean_up) {
        (verdict, Ok(())) => verdict,
        (Ok(()), Err(e)) => Err(format!("{e} (the gate's own checks passed)")),
        (Err(failed), Err(e)) => Err(format!("{e} (the gate's own checks failed: {failed})")),
    }
}

/// G4c: does opening Task View uncloak a hidden foreground window; then a click on its thumbnail.
pub fn gate_follow_task_view(_ctx: &Ctx) -> Result<(), String> {
    let _other = TestWindow::open("Gate view other");
    let h = TestWindow::open("Gate view hidden");
    ensure!(
        foreground() == h.hwnd(),
        "set-up: the window to hide is not the foreground window ({})",
        foreground_text()
    );
    let events = WinEvents::start()?;
    let mut cloaks = Cloaks::connect()?;
    hidden(&mut cloaks, h.hwnd(), h.title())?;
    let _closed = ViewClosed;
    let opened = Instant::now();
    chord(&[VK_LWIN, VK_TAB]);
    thread::sleep(Duration::from_secs(1));
    let mut thumbnail = None;
    let listed = wait_until(TIMEOUT, || {
        thumbnail = shell_items()
            .into_iter()
            .find(|item| item.name.starts_with(h.title()));
        thumbnail.is_some()
    });
    thread::sleep(Duration::from_secs(1));
    let uncloaked: Vec<String> = events
        .since(opened)
        .iter()
        .filter(|event| event.kind == EVENT_OBJECT_UNCLOAKED)
        .map(|event| {
            format!(
                "+{} ms {}",
                event.at.duration_since(opened).as_millis(),
                describe(HWND(event.hwnd as *mut _))
            )
        })
        .collect();
    let by_opening = events
        .since(opened)
        .iter()
        .any(|event| event.kind == EVENT_OBJECT_UNCLOAKED && event.hwnd == h.hwnd().0 as isize)
        || !cloaked_by_shell(h.hwnd());
    note(format!(
        "Win+Tab alone: uncloaked while Task View opened: {uncloaked:?}; the hidden window uncloaked by it: {by_opening}"
    ));
    let Some(thumbnail) = thumbnail.filter(|_| listed) else {
        return Err(format!(
            "no Task View item named {:?}; list items: {:?}",
            h.title(),
            list_items()
        ));
    };
    let since = Instant::now();
    click_at(centre(thumbnail.rect));
    let clicked = follow(&events, h.hwnd(), since);
    note(format!("its thumbnail clicked: {clicked}"));
    ensure!(
        !by_opening,
        "opening Task View alone uncloaked the hidden window: {uncloaked:?}"
    );
    ensure!(
        clicked.arrived(),
        "clicking its thumbnail: neither event arrived: {clicked}"
    );
    Ok(())
}

/// Kills the process when dropped, if it still runs.
struct Holder(Child);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// G5: after the process that cloaked a window is killed, another process can uncloak it.
pub fn gate_other_process_uncloaks(_ctx: &Ctx) -> Result<(), String> {
    let w = TestWindow::open("Gate kill");
    let mut cloaks = Cloaks::connect()?;
    cloaks.remember(w.hwnd());
    let exe = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    let mut holder = Holder(
        Command::new(&exe)
            .arg("--cloak-hold")
            .arg(format!("{:#x}", w.hwnd().0 as usize))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("set-up: start the holder: {e}"))?,
    );
    let pid = holder.0.id();
    let (sent, received) = mpsc::channel();
    if let Some(out) = holder.0.stdout.take() {
        thread::spawn(move || {
            let first = BufReader::new(out).lines().next().and_then(Result::ok);
            let _ = sent.send(first);
        });
    }
    let said = received.recv_timeout(patient(READY_TIMEOUT)).ok().flatten();
    ensure!(
        said.as_deref() == Some("cloaked"),
        "set-up: the holder said {said:?}, not \"cloaked\""
    );
    ensure!(
        wait_until(CLOAK_WAIT, || cloaked_by_shell(w.hwnd())),
        "set-up: the holder's hide did not cloak it (DWMWA_CLOAKED {})",
        cloak_flags(w.hwnd())
    );
    let killed = taskkill(&["/f", "/pid", &pid.to_string()]);
    ensure!(
        wait_for_exit(&mut holder.0, patient(TIMEOUT)).is_some(),
        "the holder (pid {pid}) did not end after taskkill (taskkill ok: {killed})"
    );
    thread::sleep(Duration::from_secs(2));
    let after_kill = cloak_flags(w.hwnd());
    let shown = Shell::connect().and_then(|fresh| fresh.show(w.hwnd()));
    let visible = wait_until(CLOAK_WAIT, || cloak_flags(w.hwnd()) == 0);
    note(format!(
        "holder pid {pid} killed; 2 s later DWMWA_CLOAKED {after_kill} (still hidden: {}); the driver's fresh Shell::connect + show: {shown:?}, visible: {visible}",
        after_kill == DWM_CLOAKED_SHELL
    ));
    ensure!(
        shown.is_ok() && visible,
        "another process could not uncloak it: {shown:?}, DWMWA_CLOAKED {}",
        cloak_flags(w.hwnd())
    );
    Ok(())
}

/// G6: Explorer restarts with a window hidden: still hidden? listed? when can a new connection show it?
pub fn gate_explorer_restart(_ctx: &Ctx) -> Result<(), String> {
    let exe = renamed_driver("gate-explorer.exe");
    let w = TestWindow::open_helper(
        "Gate explorer",
        &Helper {
            exe: Some(&exe),
            ..Default::default()
        },
    );
    let front = TestWindow::open("Gate explorer front");
    let mut cloaks = Cloaks::connect()?;
    hidden(&mut cloaks, w.hwnd(), w.title())?;
    let down = ShellDown::kill()?;
    let killed = Instant::now();
    let restart = thread::spawn(move || down.start());
    let mut seen = Vec::new();
    let (mut taskbar, mut button, mut shown, mut fresh) = (None, None, None, None);
    let mut uncloaked_alone = None;
    let mut last_error = String::new();
    for second in 1..=120u64 {
        let at = killed + Duration::from_secs(second);
        if let Some(left) = at.checked_duration_since(Instant::now()) {
            thread::sleep(left);
        }
        if shown.is_none() && uncloaked_alone.is_none() && !cloaked_by_shell(w.hwnd()) {
            uncloaked_alone = Some(second);
            seen.push(format!(
                "+{second} s: no longer shell-cloaked by itself (DWMWA_CLOAKED {})",
                cloak_flags(w.hwnd())
            ));
        }
        if taskbar.is_none() && shell_pid().is_some() {
            taskbar = Some(second);
        }
        if taskbar.is_some() && button.is_none() && button_of(&w).is_some() {
            button = Some(second);
        }
        if shown.is_none() {
            match Shell::connect().and_then(|shell| shell.show(w.hwnd()).map(|()| shell)) {
                Ok(shell) => {
                    shown = Some(second);
                    fresh = Some(shell);
                    seen.push(format!("+{second} s: Shell::connect + show: Ok"));
                }
                Err(e) if e != last_error => {
                    seen.push(format!("+{second} s: {e}"));
                    last_error = e;
                }
                Err(_) => {}
            }
        }
        if shown.is_some() && button.is_some() {
            break;
        }
    }
    let back = restart
        .join()
        .unwrap_or_else(|_| Err("the restart panicked".to_owned()));
    let visible = shown.is_some() && wait_until(CLOAK_WAIT, || cloak_flags(w.hwnd()) == 0);
    note(format!(
        "Explorer killed; {}",
        back.as_ref().map_or_else(|e| e.clone(), |b| b.to_string())
    ));
    for line in &seen {
        note(line);
    }
    let second = |at: Option<u64>| at.map_or("never (120 s)".to_owned(), |s| format!("+{s} s"));
    note(format!(
        "taskbar back {}; its button listed {}; shell-cloaked till shown: {}; shown {} (visible: {visible})",
        second(taskbar),
        second(button),
        uncloaked_alone.is_none(),
        second(shown)
    ));
    let clicked = match fresh {
        Some(shell) => {
            cloaks.replace(shell);
            match taskbar_click(&mut cloaks, &w, &front) {
                Ok(followed) => followed.to_string(),
                Err(e) => e,
            }
        }
        None => "not tried: no connection worked".to_owned(),
    };
    note(format!(
        "hidden again, its new taskbar button clicked: {clicked}"
    ));
    back?;
    ensure!(
        shown.is_some(),
        "no Shell::connect + show worked within 120 s of the restart"
    );
    ensure!(
        visible,
        "show answered Ok {} but the window is still cloaked",
        second(shown)
    );
    Ok(())
}

/// How long Explorer hangs at most: past every limit of [`explorer::ask`].
const HANG: Duration = Duration::from_secs(6);

/// Explorer paused by a thread of its own, which lets it go on after [`HANG`] even if a call never comes back.
struct Hang {
    go_on_in: mpsc::Sender<Duration>,
    thread: JoinHandle<Result<Duration, String>>,
}

impl Hang {
    fn start() -> Result<Hang, String> {
        let (go_on_in, told) = mpsc::channel();
        let (say, paused) = mpsc::channel();
        let thread = thread::spawn(move || {
            let held = hang_explorer()?;
            let _ = say.send(());
            thread::sleep(told.recv_timeout(HANG).unwrap_or_default());
            held.resume()
        });
        let hang = Hang { go_on_in, thread };
        match paused.recv() {
            Ok(()) => Ok(hang),
            Err(_) => Err(hang.over().err().unwrap_or_default()),
        }
    }

    fn go_on_in(&self, wait: Duration) {
        let _ = self.go_on_in.send(wait);
    }

    /// Going on now, or when it was told; how long it hung.
    fn over(self) -> Result<Duration, String> {
        drop(self.go_on_in);
        self.thread
            .join()
            .map_err(|_| "the pause panicked".to_owned())?
    }
}

/// `gate` on a thread of its own, the only one here whose [`explorer::ask`] has a time limit.
pub fn with_a_limit(title: &str, gate: fn(HWND) -> Result<(), String>) -> Result<(), String> {
    let w = TestWindow::open(title);
    let mut cloaks = Cloaks::connect()?;
    cloaks.remember(w.hwnd());
    let raw = w.hwnd().0 as isize;
    let limited = thread::spawn(move || {
        explorer::guard_this_thread();
        gate(HWND(raw as *mut _))
    });
    limited
        .join()
        .map_err(|_| "the gate's thread panicked".to_owned())?
}

fn start_late_call(what: &str) -> Result<Holder, String> {
    let exe = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    Command::new(exe)
        .args(["--late-call", what])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map(Holder)
        .map_err(|e| format!("set-up: start the late call: {e}"))
}

/// G11: whether `CoCancelCall` ends a `SetCloak` while Explorer hangs, and whether the hide is made later; how long letting go of a connection takes.
pub fn gate_cancelled_hide(_ctx: &Ctx) -> Result<(), String> {
    with_a_limit("Gate cancelled hide", |hwnd| {
        let shell = Shell::connect()?;
        let view = shell.view(hwnd).map_err(|e| e.text)?;
        for round in 1..=5 {
            explorer::fresh();
            let hang = Hang::start()?;
            let asked = Instant::now();
            let answer = explorer::ask(|| view.set_cloak(true));
            let took = asked.elapsed();
            let hung = hang.over()?;
            let going = Instant::now();
            let made = wait_until(LATE_FOR, || cloaked_by_shell(hwnd));
            note(format!(
                "round {round}: SetCloak came back after {} ms: {answer:?}; Explorer hung {} ms; the hide was {}",
                took.as_millis(),
                hung.as_millis(),
                if made {
                    format!("made {} ms later", going.elapsed().as_millis())
                } else {
                    "not made".to_owned()
                }
            ));
            view.set_cloak(false).map_err(|e| e.text)?;
        }
        Ok(())
    })?;
    let mut call = start_late_call("drop")?;
    let out = call.0.stdout.take().ok_or("set-up: no output")?;
    let mut lines = BufReader::new(out).lines().map_while(Result::ok);
    let said = lines.next();
    ensure!(
        said.as_deref() == Some("connected"),
        "set-up: the late call said {said:?}"
    );
    let hang = Hang::start()?;
    let took = lines.next();
    let hung = hang.over()?;
    note(format!(
        "letting go of a connection took {took:?}; Explorer hung {} ms",
        hung.as_millis()
    ));
    Ok(())
}

/// G12: a hide given up, then the show, both waiting for Explorer: which one it makes last. The show comes from the same connection, then from another process, as the keeper's does.
pub fn gate_late_calls_in_order(_ctx: &Ctx) -> Result<(), String> {
    with_a_limit("Gate late calls", |hwnd| {
        let shell = Shell::connect()?;
        let view = shell.view(hwnd).map_err(|e| e.text)?;
        for (from, rounds) in [("the same connection", 20), ("another process", 10)] {
            let (mut hidden, mut late, mut asked) = (0, 0, Vec::new());
            for _ in 0..rounds {
                let mut in_time = true;
                explorer::fresh();
                let hang = Hang::start()?;
                let given_up = explorer::ask(|| view.set_cloak(true));
                ensure!(
                    matches!(&given_up, Some(Err(e)) if no_answer(e.code)),
                    "set-up: the hide was not given up: {given_up:?}"
                );
                if from == "another process" {
                    let started = Instant::now();
                    let mut call = start_late_call(&format!("{:#x}", hwnd.0 as usize))?;
                    // Time to start, and to ask.
                    let hangs_on = Duration::from_secs(2);
                    hang.go_on_in(hangs_on);
                    let out = call.0.stdout.take().ok_or("set-up: no output")?;
                    let said = BufReader::new(out).lines().map_while(Result::ok).next();
                    ensure!(
                        said.as_deref() == Some("asking"),
                        "set-up: the late call said {said:?}"
                    );
                    in_time = started.elapsed() < hangs_on;
                    asked.push(started.elapsed().as_millis());
                    let ended = wait_for_exit(&mut call.0, patient(READY_TIMEOUT));
                    ensure!(
                        ended.is_some_and(|code| code.success()),
                        "set-up: the show from another process: {ended:?}"
                    );
                } else {
                    hang.go_on_in(Duration::from_millis(500));
                    view.set_cloak(false).map_err(|e| e.text)?;
                }
                hang.over()?;
                thread::sleep(Duration::from_secs(1));
                late += u32::from(!in_time);
                if cloaked_by_shell(hwnd) {
                    hidden += u32::from(in_time);
                    view.set_cloak(false).map_err(|e| e.text)?;
                }
            }
            note(format!(
                "the show from {from}: hidden after its answer in {hidden} of {} rounds; {late} not counted, asked once Explorer went on; ms from start to question: {asked:?}",
                rounds - late
            ));
        }
        Ok(())
    })
}

/// G13: what Windows itself does at double-clicks on the title of a snapped window, no wingspan running.
pub fn gate_double_click_on_a_snapped_window(_ctx: &Ctx) -> Result<(), String> {
    let w = TestWindow::open("Gate snapped");
    let state = |when: &str| {
        thread::sleep(Duration::from_secs(1));
        let how = if w.is_maximized() { ", maximized" } else { "" };
        note(format!("{when}: {}{how}", rect_text(w.frame())));
    };
    state("opened");
    for round in 1..=2 {
        snap_left(&w)?;
        state(&format!("round {round}, snapped"));
        for click in ["first", "second"] {
            w.double_click_title();
            state(&format!("round {round}, {click} double-click"));
        }
    }
    Ok(())
}

/// G7: an owned window when its owner is hidden; does it have a view of its own?
pub fn gate_owned_window_cloaks(_ctx: &Ctx) -> Result<(), String> {
    let a = TestWindow::open("Gate owner A");
    let owner = format!("{:#x}", a.hwnd().0 as usize);
    let b = TestWindow::open_helper(
        "Gate owned B",
        &Helper {
            flags: &["--owned-by", &owner],
            ..Default::default()
        },
    );
    // SAFETY: plain query.
    let owned_by = unsafe { GetWindow(b.hwnd(), GW_OWNER) }.unwrap_or_default();
    ensure!(
        owned_by == a.hwnd(),
        "set-up: B's owner is {}, not A",
        describe(owned_by)
    );
    let b_middle = centre(window_rect(b.hwnd()));
    let mut cloaks = Cloaks::connect()?;
    let hid_a = cloaks.hide(a.hwnd());
    let a_hidden = wait_until(CLOAK_WAIT, || cloaked_by_shell(a.hwnd()));
    let b_hidden = wait_until(CLOAK_WAIT, || cloak_flags(b.hwnd()) != 0);
    let b_flags = cloak_flags(b.hwnd());
    let b_found = hit(b_middle).1 == b.hwnd();
    note(format!(
        "hide(A) {hid_a:?}, A DWMWA_CLOAKED {}; B DWMWA_CLOAKED {b_flags}, WindowFromPoint at B's centre finds B: {b_found}",
        cloak_flags(a.hwnd())
    ));
    let shown_a = cloaks.show(a.hwnd());
    let both_back = wait_until(CLOAK_WAIT, || {
        cloak_flags(a.hwnd()) == 0 && cloak_flags(b.hwnd()) == 0
    });
    let hid_b = cloaks.hide(b.hwnd());
    let b_alone = wait_until(CLOAK_WAIT, || cloaked_by_shell(b.hwnd()));
    note(format!(
        "show(A) {shown_a:?}, both visible: {both_back}; hide(B) on its own {hid_b:?}, B DWMWA_CLOAKED {}, A {}",
        cloak_flags(b.hwnd()),
        cloak_flags(a.hwnd())
    ));
    let shown_b = cloaks.show(b.hwnd());
    let b_back = wait_until(CLOAK_WAIT, || cloak_flags(b.hwnd()) == 0);
    ensure!(
        hid_a.is_ok() && a_hidden,
        "set-up: hide(A) {hid_a:?}, DWMWA_CLOAKED {}",
        cloak_flags(a.hwnd())
    );
    ensure!(
        shown_a.is_ok() && both_back && shown_b.is_ok() && b_back,
        "not both visible again: show(A) {shown_a:?}, show(B) {shown_b:?}"
    );
    ensure!(
        b_hidden || (hid_b.is_ok() && b_alone),
        "B stays visible with A hidden (DWMWA_CLOAKED {b_flags}) and hide(B) does not hide it: {hid_b:?}"
    );
    Ok(())
}
