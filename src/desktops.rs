//! Desktop steps on `winvd`: desktops go by GUID (indexes shift); every call blocks on Explorer.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, CloseHandle, HANDLE, HWND, LPARAM, TRUE};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
};
use windows::core::{GUID, HSTRING, PWSTR};

use crate::decide;
use crate::log;
use crate::settings;
use crate::switches::{self, Key, OnScreen, Press};

/// A tracked window's two desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    /// Where the window was when it was maximized.
    pub home: GUID,
    /// The desktop made for it, right of home.
    pub own: GUID,
}

/// A step that failed: which one, and the desktop API's error.
#[derive(Debug, Clone, PartialEq)]
pub struct StepError {
    pub step: &'static str,
    pub error: winvd::Error,
}

impl StepError {
    /// Explorer stopped, crashed or is starting: retry a moment later; nothing to conclude.
    pub fn shell_away(&self) -> bool {
        match &self.error {
            winvd::Error::ClassNotRegistered
            | winvd::Error::RpcServerNotAvailable
            | winvd::Error::ComObjectNotConnected => true,
            winvd::Error::ComError(code) => decide::shell_starting(code.0),
            _ => false,
        }
    }
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {:?}", self.step, self.error)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnterFailed {
    pub error: StepError,
    /// Why undoing the earlier steps failed too, if it did.
    pub undo: Option<StepError>,
    /// The new desktop (with the window's home) if removing it failed ([`remove_stray`]).
    pub stray: Option<Pair>,
}

fn step<T>(name: &'static str, result: winvd::Result<T>) -> Result<T, StepError> {
    result.map_err(|error| StepError { step: name, error })
}

/// Every desktop, left to right.
fn all_desktops() -> Result<Vec<GUID>, StepError> {
    step(
        "list desktops",
        winvd::get_desktops().and_then(|all| all.iter().map(|d| d.get_id()).collect()),
    )
}

/// When Windows cannot say, it is taken to exist, so nothing is given up on by mistake.
pub fn exists(desktop: GUID) -> bool {
    all_desktops().map_or(true, |ids| ids.contains(&desktop))
}

/// A desktop already gone (someone else removed it) counts as removed.
fn remove(desktop: GUID, fallback: GUID) -> Result<(), StepError> {
    match winvd::remove_desktop(desktop, fallback) {
        Ok(()) => Ok(()),
        Err(_) if all_desktops().is_ok_and(|ids| !ids.contains(&desktop)) => Ok(()),
        Err(error) => Err(StepError {
            step: "remove",
            error,
        }),
    }
}

/// Asked once per enter, first: the first desktop call after a pause can take tens of ms.
pub fn home_of(hwnd: HWND) -> Result<GUID, StepError> {
    step(
        "find home",
        winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id()),
    )
}

/// Made at the row's end ([`reorder`] moves it later); a step failing after the create undoes it.
pub fn enter(hwnd: HWND, app: &str, home: GUID) -> Result<Pair, EnterFailed> {
    let failed = |error: StepError| EnterFailed {
        error,
        undo: None,
        stray: None,
    };
    let created = step("create", winvd::create_desktop()).map_err(failed)?;
    let own = match step("create", created.get_id()) {
        Ok(own) => own,
        Err(e) => {
            // Without a GUID, the new desktop can still go by the handle `create_desktop` returned.
            let undo = step(
                "remove",
                winvd::remove_desktop(created, winvd::get_desktop(home)),
            );
            return Err(EnterFailed {
                undo: undo.err(),
                ..failed(e)
            });
        }
    };

    let placed = (|| {
        let name = decide::own_desktop_name(app);
        step("name", winvd::get_desktop(own).set_name(&name))?;
        step("move window", winvd::move_window_to_desktop(own, &hwnd))
    })();

    match placed {
        Ok(()) => Ok(Pair { home, own }),
        Err(e) => {
            let undo = remove(own, home).err();
            let stray = undo.is_some().then_some(Pair { home, own });
            Err(EnterFailed {
                error: e,
                undo,
                stray,
            })
        }
    }
}

/// Already gone or the last desktop counts as removed; an error other than `shell_away` is final.
pub fn remove_stray(pair: &Pair) -> Result<(), StepError> {
    let ids = all_desktops()?;
    if !ids.contains(&pair.own) {
        return Ok(());
    }
    match landing(pair, &ids) {
        Ok(fallback) => remove(pair.own, fallback),
        Err(_) => Ok(()),
    }
}

/// Every desktop, left to right, with its name (empty if unreadable).
fn named_desktops() -> Result<Vec<(GUID, String)>, StepError> {
    step(
        "list desktops",
        winvd::get_desktops().and_then(|all| {
            all.iter()
                .map(|d| Ok((d.get_id()?, d.get_name().unwrap_or_default())))
                .collect()
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swept {
    pub removed: u32,
    /// Why it ended early (Explorer away or starting): rerun once Explorer answers; caller logs it.
    pub put_off: Option<String>,
}

/// Rule 7's first half, sparing `keep`, one at a time, never the last ([`decide::next_leftover`]).
pub fn sweep_leftovers(keep: &[GUID]) -> Swept {
    let mut removed = 0;
    let mut passes_left = None;
    let put_off = |removed, why| Swept {
        removed,
        put_off: Some(why),
    };
    loop {
        let desktops = match named_desktops() {
            Ok(desktops) => desktops,
            Err(e) if e.shell_away() => return put_off(removed, e.to_string()),
            Err(e) => {
                log!("leftover sweep failed: {e}");
                break;
            }
        };
        // Each pass removes one: cap the passes at the starting count, whatever Windows reports.
        let left = passes_left.get_or_insert(desktops.len());
        if *left == 0 {
            break;
        }
        *left -= 1;
        let marks: Vec<(GUID, bool)> = desktops
            .iter()
            .map(|(id, name)| (*id, decide::is_own_desktop_name(name) && !keep.contains(id)))
            .collect();
        let Some((leftover, fallback)) = decide::next_leftover(&marks) else {
            break;
        };
        let name = desktops
            .iter()
            .find(|(id, _)| *id == leftover)
            .map(|(_, name)| name.trim_end_matches(decide::MARKER))
            .unwrap_or_default();
        if let Err(e) = step("remove", winvd::remove_desktop(leftover, fallback)) {
            if e.shell_away() {
                return put_off(removed, format!("desktop={leftover:?} name={name:?}: {e}"));
            }
            // Left for the next start (or quit): the next pass would pick the same desktop.
            log!(
                "leftover not removed desktop={leftover:?} name={name:?}: {:?}",
                e.error
            );
            break;
        }
        removed += 1;
        log!("leftover removed desktop={leftover:?} name={name:?} fallback={fallback:?}");
    }
    Swept {
        removed,
        put_off: None,
    }
}

/// The plan's first move only (Explorer has crashed after quick moves); true if more are planned.
pub fn reorder(pairs: &[Pair]) -> bool {
    let order = match all_desktops() {
        Ok(order) => order,
        Err(e) => {
            log!("reorder failed: {e}");
            return false;
        }
    };
    let pairs: Vec<(GUID, GUID)> = pairs.iter().map(|p| (p.home, p.own)).collect();
    let moves = decide::reorder_moves(&order, &pairs);
    let Some(&(own, to)) = moves.first() else {
        return false;
    };
    let started = Instant::now();
    if let Err(e) = winvd::move_desktop(own, to) {
        // Not retried; the windows stay tracked.
        log!("reorder failed own={own:?} to={to}: {e:?}");
        return false;
    }
    log!(
        "reorder own={own:?} to={to} ms={}",
        started.elapsed().as_millis()
    );
    moves.len() > 1
}

/// The desktop on screen.
fn current() -> Result<GUID, StepError> {
    step(
        "find current",
        winvd::get_current_desktop().and_then(|d| d.get_id()),
    )
}

/// After this, wingspan switches instantly instead (PRD section 5).
const SLIDE_TIMEOUT: Duration = Duration::from_millis(1000);

const POLL: Duration = Duration::from_millis(10);

fn arrives(desktop: GUID, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    loop {
        if current() == Ok(desktop) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(POLL);
    }
}

thread_local! {
    /// For the log of changes wingspan did not make; every switch and look is on the engine thread.
    static ON_SCREEN: RefCell<OnScreen<GUID>> = RefCell::new(OnScreen::default());
}

/// For [`switches::WATCH_AFTER_ENTER`] from now, [`look_at_screen`] reads the desktop on screen.
pub fn watch_after_enter() {
    ON_SCREEN.with_borrow_mut(|seen| seen.watch(Instant::now()));
}

/// Logs a change wingspan did not make, timed at its look: soon after the change, not at it.
pub fn look_at_screen() {
    let Some(after) = ON_SCREEN.with_borrow_mut(|seen| seen.look(Instant::now())) else {
        return;
    };
    let Ok(current) = current() else {
        return;
    };
    let Some((from, to)) = ON_SCREEN.with_borrow_mut(|seen| seen.read(current)) else {
        return;
    };
    let desktop = winvd::get_desktop(to);
    let at = desktop
        .get_index()
        .map_or_else(|_| "?".to_owned(), |i| (i + 1).to_string());
    let name = desktop.get_name().unwrap_or_default();
    let name = name.trim_end_matches(decide::MARKER);
    log!(
        "desktop changed to={to:?} at={at} name={name:?} from={from:?} after_enter_ms={} us={}: not by wingspan",
        after.as_millis(),
        log::micros()
    );
}

/// Slides only to a neighbour, else or if late it is instant; not logged as someone else's change.
pub fn switch_to(desktop: GUID, slide: bool) -> Result<(), StepError> {
    let started = Instant::now();
    let mut why_not = String::new();
    if slide {
        match slide_to(desktop) {
            Ok(()) => {
                ON_SCREEN.with_borrow_mut(|seen| seen.put(desktop));
                log!(
                    "switch to={desktop:?} path=slide ms={}",
                    started.elapsed().as_millis()
                );
                return Ok(());
            }
            Err(why) => why_not = format!(" slide={why}"),
        }
    }
    let switched = step("switch", winvd::switch_desktop(desktop));
    if switched.is_ok() {
        ON_SCREEN.with_borrow_mut(|seen| seen.put(desktop));
    }
    // Nothing after a switch starts before Windows reports it: removing a desktop mid-switch races.
    let late = switched.is_ok() && !arrives(desktop, ARRIVAL_TIMEOUT);
    log!(
        "switch to={desktop:?} path=instant ms={}{why_not}{}",
        started.elapsed().as_millis(),
        if late { " arrived=false" } else { "" }
    );
    switched
}

/// Keys handled after the timeout move the user a desktop further: one reason slide is not default.
fn slide_to(desktop: GUID) -> Result<(), &'static str> {
    let order = all_desktops().map_err(|_| "list_failed")?;
    let here = current().map_err(|_| "list_failed")?;
    let direction = switches::neighbour(&order, &here, &desktop).ok_or("not_adjacent")?;
    let held = held_modifiers();
    let keys = switches::slide_keys(direction, &held);
    let sent = press(&keys);
    if sent < keys.len() {
        if sent > 0 {
            // Windows took only part of the batch: a planned key would stay down, or a held one up.
            let undo = switches::undo_keys(&keys, sent, &held);
            let undone = press(&undo);
            log!(
                "slide keys: Windows took {sent} of {}; put back {undone} of {}",
                keys.len(),
                undo.len()
            );
        }
        return Err("input_refused");
    }
    if arrives(desktop, SLIDE_TIMEOUT) {
        Ok(())
    } else {
        Err("timeout")
    }
}

/// The virtual-key code, and whether Windows wants it marked extended.
fn virtual_key(key: Key) -> (VIRTUAL_KEY, bool) {
    match key {
        Key::LeftWin => (VK_LWIN, true),
        Key::RightWin => (VK_RWIN, true),
        Key::LeftCtrl => (VK_LCONTROL, false),
        Key::RightCtrl => (VK_RCONTROL, true),
        Key::LeftShift => (VK_LSHIFT, false),
        Key::RightShift => (VK_RSHIFT, false),
        Key::LeftAlt => (VK_LMENU, false),
        Key::RightAlt => (VK_RMENU, true),
        Key::LeftArrow => (VK_LEFT, true),
        Key::RightArrow => (VK_RIGHT, true),
        // 0xE8 is listed as unassigned among the virtual-key codes.
        Key::Unassigned => (VIRTUAL_KEY(0xE8), false),
    }
}

fn held_modifiers() -> Vec<Key> {
    Key::MODIFIERS
        .into_iter()
        .filter(|&key| {
            let (vk, _) = virtual_key(key);
            // SAFETY: plain query.
            let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
            // The high bit means "down now".
            state < 0
        })
        .collect()
}

/// One batch, so nothing comes between; returns how many Windows took (fewer on a locked desktop).
fn press(keys: &[(Key, Press)]) -> usize {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(key, press)| {
            let (vk, extended) = virtual_key(key);
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if press == Press::Up {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            }
        })
        .collect();
    if inputs.is_empty() {
        return 0;
    }
    // SAFETY: plain input call on a slice that outlives it.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    sent as usize
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// The own desktop was on screen, so [`leave`] went home.
    pub was_on_screen: bool,
    /// Every step that failed, as `"<step>: <error>"`.
    pub failed: Vec<String>,
    /// Explorer is away: the leave is not done; retry it whole (each step is a no-op once done).
    pub shell_away: bool,
    /// Removed here or gone already; false if its removal failed or was never reached.
    pub removed: bool,
}

/// Steps go on past a failure unless Explorer is away; only a user on the own desktop goes home.
pub fn leave(hwnd: Option<HWND>, pair: &Pair, slide: bool, switched: impl FnOnce()) -> Left {
    let mut left = Left {
        was_on_screen: false,
        failed: Vec::new(),
        shell_away: false,
        removed: false,
    };
    let mut fail = |e: StepError| {
        left.shell_away |= e.shell_away();
        left.failed.push(e.to_string());
    };
    let (home, own_exists) = match all_desktops() {
        Ok(ids) => match landing(pair, &ids) {
            Ok(home) => (home, ids.contains(&pair.own)),
            Err(e) => {
                // Home and the own desktop are both gone: nothing to undo.
                left.failed.push(e);
                left.removed = true;
                return left;
            }
        },
        Err(e) if e.shell_away() => {
            fail(e);
            return left;
        }
        Err(e) => {
            fail(e);
            (pair.home, true)
        }
    };
    let own = pair.own;

    if let Some(hwnd) = hwnd
        && let Err(e) = step("move window", winvd::move_window_to_desktop(home, &hwnd))
        // SAFETY: plain query. A window that closed meanwhile needs no moving.
        && unsafe { IsWindow(hwnd) }.as_bool()
    {
        fail(e);
    }
    let was_on_screen = match current() {
        Ok(current) => current == own,
        Err(e) => {
            fail(e);
            false
        }
    };
    if was_on_screen {
        match switch_to(home, slide) {
            Ok(()) => switched(),
            Err(e) => fail(e),
        }
    }
    let removed = !own_exists || remove(own, home).map_err(&mut fail).is_ok();
    left.was_on_screen = was_on_screen;
    left.removed = removed;
    left
}

/// How long wingspan waits for Windows to report a desktop on screen after an instant switch.
const ARRIVAL_TIMEOUT: Duration = Duration::from_millis(500);

/// Rule 6: home, else the own desktop's left neighbour (right if first), even before the reorder.
fn landing(pair: &Pair, ids: &[GUID]) -> Result<GUID, String> {
    if ids.contains(&pair.home) {
        return Ok(pair.home);
    }
    let own = ids
        .iter()
        .position(|id| *id == pair.own)
        .ok_or("find home: home and the own desktop are both gone")?;
    let neighbour = if own > 0 { own - 1 } else { own + 1 };
    ids.get(neighbour)
        .copied()
        .ok_or_else(|| "find home: home is gone and no other desktop is left".to_owned())
}

/// Whether the virtual-desktop API answers; `Ok` carries the desktop count.
pub fn api_ok() -> Result<u32, String> {
    winvd::get_desktop_count().map_err(|e| format!("{e:?}"))
}

/// A Store app's frame with no app in it yet goes by its title.
pub fn app_name(hwnd: HWND) -> String {
    let path = exe_path(hwnd);
    if path.is_none()
        && class_name(hwnd) == decide::STORE_FRAME_CLASS
        && let Some(title) = title(hwnd)
    {
        return title;
    }
    let description = path.as_deref().and_then(file_description);
    decide::app_label(description.as_deref(), path.as_deref())
}

fn class_name(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(buffer.get(..len.max(0) as usize).unwrap_or_default())
}

fn title(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 512];
    // SAFETY: plain query into a buffer that outlives it.
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    let title = String::from_utf16_lossy(buffer.get(..len.max(0) as usize).unwrap_or_default());
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

fn window_pid(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// See [`decide::app_process`]; children are only listed for a Store app's frame.
fn app_pid(hwnd: HWND) -> Option<u32> {
    let owner = window_pid(hwnd)?;
    let class = class_name(hwnd);
    let mut children: Vec<u32> = Vec::new();
    if class == decide::STORE_FRAME_CLASS {
        // SAFETY: `children` outlives the call, which runs `child_pid` on this thread only.
        unsafe {
            let _ = EnumChildWindows(hwnd, Some(child_pid), LPARAM(&raw mut children as isize));
        }
    }
    decide::app_process(&class, owner, &children)
}

unsafe extern "system" fn child_pid(child: HWND, pids: LPARAM) -> BOOL {
    // SAFETY: `app_pid` passes its `Vec<u32>`, alive and unborrowed during the call.
    let pids = unsafe { &mut *(pids.0 as *mut Vec<u32>) };
    pids.extend(window_pid(child));
    TRUE
}

/// `None` if Windows does not let wingspan look into the process, or a Store frame has no app yet.
pub fn exe_file_name(hwnd: HWND) -> Option<String> {
    exe_path(hwnd).map(|path| settings::file_name(&path).to_owned())
}

/// Its integrity level against wingspan's own (see [`decide::above`]).
pub fn runs_above(hwnd: HWND) -> Option<decide::Above> {
    decide::above(own_level(), owner_level(hwnd))
}

/// wingspan itself runs as administrator (see [`decide::elevated`]); from any thread.
pub fn runs_elevated() -> bool {
    decide::elevated(own_level())
}

/// See [`decide::update_allowed`]; from any thread.
pub fn may_update() -> bool {
    decide::update_allowed(own_level())
}

/// Read once.
fn own_level() -> Option<u32> {
    static OWN: OnceLock<Option<u32>> = OnceLock::new();
    // SAFETY: the pseudo handle of this process; it needs no closing.
    *OWN.get_or_init(|| integrity_level(unsafe { GetCurrentProcess() }))
}

/// `None` if opening the process or token is denied (measured: non-elevated reads elevated ones).
fn owner_level(hwnd: HWND) -> Option<u32> {
    let pid = window_pid(hwnd)?;
    // SAFETY: the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let level = integrity_level(process);
    // SAFETY: `process` is a handle we own.
    let _ = unsafe { CloseHandle(process) };
    level
}

/// The last part of the token's mandatory label (such as [`decide::MEDIUM`]).
fn integrity_level(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: `token` is closed below on every path.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    // u64 units keep the label (which starts with a pointer) aligned; label and SID take 28 bytes.
    let mut buffer = [0u64; 8];
    let mut len = 0;
    // SAFETY: the length passed is the buffer's real size in bytes.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut len,
        )
    };
    // SAFETY: `token` is a handle we own.
    let _ = unsafe { CloseHandle(token) };
    read.ok()?;
    // SAFETY: Windows filled the buffer with a TOKEN_MANDATORY_LABEL whose SID lies inside it.
    unsafe {
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last))
    }
}

/// Of the app it shows (see [`app_pid`]).
fn exe_path(hwnd: HWND) -> Option<String> {
    let pid = app_pid(hwnd)?;
    // SAFETY: the handle is closed below on every path.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = vec![0u16; 32_768];
    let mut len = buffer.len() as u32;
    // SAFETY: `len` is the buffer's real size in characters.
    let named = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: `process` is a handle we own.
    let _ = unsafe { CloseHandle(process) };
    named.ok()?;
    Some(String::from_utf16_lossy(buffer.get(..len as usize)?))
}

fn file_description(path: &str) -> Option<String> {
    version_string(path, "FileDescription")
}

/// A string (such as `ProductVersion`) from an exe's version resource.
pub fn version_string(path: &str, name: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: plain query on a NUL-terminated path.
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    // u32 units keep every value inside it aligned for reading as u16.
    let mut data = vec![0u32; size.div_ceil(4) as usize];
    // SAFETY: `data` holds at least `size` bytes.
    unsafe { GetFileVersionInfoW(&path, 0, size, data.as_mut_ptr().cast()) }.ok()?;

    // Each (language, code page) the resource lists, then US English/Unicode, which most exes use.
    let mut tables = Vec::new();
    if let Some(words) = query(&data, r"\VarFileInfo\Translation", true) {
        tables.extend(
            words
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[lang, cp]| (lang, cp)),
        );
    }
    tables.push((0x0409, 0x04b0));

    tables.into_iter().find_map(|(language, code_page)| {
        let key = format!(r"\StringFileInfo\{language:04x}{code_page:04x}\{name}");
        let text = String::from_utf16_lossy(query(&data, &key, false)?);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

/// Windows gives binary values' length in bytes (`len_in_bytes`) and strings' in characters.
fn query<'a>(data: &'a [u32], key: &str, len_in_bytes: bool) -> Option<&'a [u16]> {
    let key = HSTRING::from(key);
    let mut value = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` is a version resource from GetFileVersionInfoW; the result points into it.
    let found = unsafe { VerQueryValueW(data.as_ptr().cast(), &key, &mut value, &mut len) };
    if !found.as_bool() || value.is_null() || len == 0 {
        return None;
    }
    let units = if len_in_bytes { len / 2 } else { len } as usize;
    // SAFETY: Windows says `value` points at `units` UTF-16 units inside `data`.
    Some(unsafe { std::slice::from_raw_parts(value.cast::<u16>(), units) })
}
