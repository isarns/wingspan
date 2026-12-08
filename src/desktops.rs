//! Virtual-desktop steps on top of `winvd`: give a window its own desktop
//! next to home, and take it away again.
//!
//! Desktops are always named by GUID: indexes shift whenever a desktop is
//! created, moved or removed. Every `winvd` call is a blocking call into
//! Explorer on the calling thread.

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
use windows::core::{GUID, HSTRING, PWSTR};

use crate::decide;
use crate::log;
use crate::settings;
use crate::switches::{self, Key, Leave, Press};

/// A tracked window's two desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    /// Where the window was when it was maximized.
    pub home: GUID,
    /// The desktop made for it, right of home.
    pub own: GUID,
}

/// Why [`enter`] gave up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnterFailed {
    /// The step that failed and Windows' error: `"<step>: <error>"`.
    pub error: String,
    /// Why undoing the steps before it failed too, if it did.
    pub undo: Option<String>,
}

/// Labels a failed `winvd` call with the step it belongs to.
fn step<T>(name: &str, result: winvd::Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{name}: {e:?}"))
}

/// The desktop's position now. `winvd` looks a GUID up in the current
/// list every time; a `winvd::Desktop` from a listing or from
/// `create_desktop` would remember the index it had back then.
fn index_of(desktop: GUID) -> winvd::Result<u32> {
    winvd::get_desktop(desktop).get_index()
}

/// Every desktop, left to right.
fn all_desktops() -> Result<Vec<GUID>, String> {
    step(
        "list desktops",
        winvd::get_desktops().and_then(|all| all.iter().map(|d| d.get_id()).collect()),
    )
}

/// Whether the desktop still exists. When Windows cannot say, it is taken
/// to exist, so nothing is given up on by mistake.
pub fn exists(desktop: GUID) -> bool {
    all_desktops().map_or(true, |ids| ids.contains(&desktop))
}

/// Removes `desktop`, with `fallback` taking anything on it. A desktop that
/// is already gone (someone else removed it) counts as removed.
fn remove(desktop: GUID, fallback: GUID) -> Result<(), String> {
    match winvd::remove_desktop(desktop, fallback) {
        Ok(()) => Ok(()),
        Err(_) if all_desktops().is_ok_and(|ids| !ids.contains(&desktop)) => Ok(()),
        Err(e) => Err(format!("remove: {e:?}")),
    }
}

/// Gives `hwnd` its own desktop: creates it, if `reorder_now` moves it
/// right of the window's desktop (home) (otherwise it stays where Windows
/// puts it, at the end of the row; see [`reorder`]), names it after `app`
/// with the wingspan marker, and moves the window there. Does not switch
/// to it.
///
/// If any step after the create fails, the new desktop is removed again
/// (anything on it falls back to home), and the error names the step.
pub fn enter(hwnd: HWND, app: &str, reorder_now: bool) -> Result<Pair, EnterFailed> {
    let failed = |error: String, undo: Option<String>| EnterFailed { error, undo };
    let home = step(
        "find home",
        winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id()),
    )
    .map_err(|e| failed(e, None))?;
    let created = step("create", winvd::create_desktop()).map_err(|e| failed(e, None))?;
    let own = match step("create", created.get_id()) {
        Ok(own) => own,
        Err(e) => {
            // Without its GUID the new desktop can still be removed by the
            // handle `create_desktop` gave back.
            let undo = winvd::remove_desktop(created, winvd::get_desktop(home)).err();
            return Err(failed(e, undo.map(|u| format!("remove: {u:?}"))));
        }
    };

    let placed = (|| {
        if reorder_now {
            let target = step("reorder", index_of(home))? + 1;
            if step("reorder", index_of(own))? != target {
                let started = Instant::now();
                step("reorder", winvd::move_desktop(own, target))?;
                log!(
                    "reorder own={own:?} to={target} ms={}",
                    started.elapsed().as_millis()
                );
            }
        }
        let name = decide::own_desktop_name(app);
        step("name", winvd::get_desktop(own).set_name(&name))?;
        step("move window", winvd::move_window_to_desktop(own, &hwnd))
    })();

    match placed {
        Ok(()) => Ok(Pair { home, own }),
        Err(e) => Err(failed(e, remove(own, home).err())),
    }
}

/// The late reorder (`WINGSPAN_REORDER=late`): moves each given window's
/// own desktop right of its home where it is not there already (see
/// [`decide::reorder_moves`]); `pairs` are the desktops of the windows to
/// place, in the order the windows were entered. Each move is logged. A
/// failure is logged and ends the pass, as the moves after it were planned
/// on the order it would have made; nothing else depends on the order, so
/// the windows stay tracked and nothing is undone (no later pass tries
/// again: it places only windows entered after this pass).
pub fn reorder(pairs: &[Pair]) {
    let order = match all_desktops() {
        Ok(order) => order,
        Err(e) => {
            log!("reorder failed: {e}");
            return;
        }
    };
    let pairs: Vec<(GUID, GUID)> = pairs.iter().map(|p| (p.home, p.own)).collect();
    for (own, to) in decide::reorder_moves(&order, &pairs) {
        let started = Instant::now();
        if let Err(e) = winvd::move_desktop(own, to) {
            log!("reorder failed own={own:?} to={to}: {e:?}");
            return;
        }
        log!(
            "reorder own={own:?} to={to} ms={}",
            started.elapsed().as_millis()
        );
    }
}

/// The desktop on screen.
fn current() -> Result<GUID, String> {
    step(
        "find current",
        winvd::get_current_desktop().and_then(|d| d.get_id()),
    )
}

/// How long the slide may take to bring the target on screen before
/// wingspan switches instantly instead (PRD section 5).
const SLIDE_TIMEOUT: Duration = Duration::from_millis(1000);

/// How often a wait for a desktop to come on screen looks again.
const POLL: Duration = Duration::from_millis(10);

/// Waits up to `timeout` for `desktop` to be on screen.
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

/// Makes `desktop` the one on screen: with Windows' own slide if `slide`
/// and it is right next to the current one (see [`slide_to`]), otherwise,
/// or if the slide does not arrive in time, instantly. Logs which way it
/// went and how long it took.
pub fn switch_to(desktop: GUID, slide: bool) -> Result<(), String> {
    let started = Instant::now();
    let mut why_not = String::new();
    if slide {
        match slide_to(desktop) {
            Ok(()) => {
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
    // Nothing that follows a switch (the focus, removing the own desktop)
    // starts before Windows reports it, or a bounded while has passed: it
    // closes the race of removing a desktop Windows is still switching
    // away from. It is not the cure for the Explorer crash seen in M1:
    // with this wait the crash still came once in 100 runs of the
    // two-window scenario. The leading suspect is the reorder
    // (`move_desktop`) right after the create, which is why the default
    // is the late reorder (see `switches::Reorder`).
    let late = switched.is_ok() && !arrives(desktop, ARRIVAL_TIMEOUT);
    log!(
        "switch to={desktop:?} path=instant ms={}{why_not}{}",
        started.elapsed().as_millis(),
        if late { " arrived=false" } else { "" }
    );
    switched
}

/// Windows' own slide to `desktop` (PRD section 5, "Windows slide, how"):
/// if it is right next to the current desktop, presses `Win+Ctrl+arrow` for
/// the user, minding the modifier keys they hold (see
/// [`switches::slide_keys`]), and waits up to [`SLIDE_TIMEOUT`] for it to
/// come on screen. The error says why it did not happen, for the log.
///
/// Windows reports the target as current when its slide starts; the slide
/// itself then still plays. If the keys are handled only after the timeout
/// (after the instant switch), they move the user one desktop further:
/// nothing here can take them back, which is one reason the slide is not
/// the default.
fn slide_to(desktop: GUID) -> Result<(), &'static str> {
    let order = all_desktops().map_err(|_| "list_failed")?;
    let here = current().map_err(|_| "list_failed")?;
    let direction = switches::neighbour(&order, &here, &desktop).ok_or("not_adjacent")?;
    let held = held_modifiers();
    let keys = switches::slide_keys(direction, &held);
    let sent = press(&keys);
    if sent < keys.len() {
        if sent > 0 {
            // Windows took only part of the batch: some key the plan
            // pressed would stay down, or one the user holds would stay up.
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

/// The virtual-key code for a slide key, and whether Windows wants it
/// marked as an extended key.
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

/// The modifier keys that are down right now.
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

/// Sends `keys` as one batch of input, so nothing else comes in between;
/// returns how many of them Windows took (all of them, unless something
/// such as a locked desktop blocks input).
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

/// What [`leave`] found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// The own desktop was on screen, so [`leave`] went home.
    pub was_on_screen: bool,
    /// Every step that failed, as `"<step>: <error>"`.
    pub failed: Vec<String>,
}

/// Takes a window's own desktop away: puts the window (`Some`, when it
/// still exists) back on home, goes to home only if the own desktop is on
/// screen (a user looking at any other desktop stays there), and removes
/// the own desktop, with home taking anything left on it. If home is gone,
/// the desktop left of the own desktop stands in for it. An own desktop
/// that is already gone counts as removed.
///
/// With [`Leave::Steps`] it does that step by step, going home with the
/// slide if `slide`. With [`Leave::Remove`] it only removes the own
/// desktop, with home as the fallback, and Windows itself moves what is on
/// it home and, if the own desktop was on screen, goes home; wingspan then
/// checks both, and moves the window or goes home itself where Windows did
/// not. If the removal fails, it goes on step by step.
///
/// `switched` runs right after the switch to home, before the removal, and
/// only if that switch was made and succeeded: what has to happen in the
/// moment after the switch (the focus) happens there.
///
/// Every step is tried even if an earlier one fails (removing the own
/// desktop moves the window home anyway). If the desktop list cannot be
/// read, it goes on as if home and the own desktop both still exist.
pub fn leave(
    hwnd: Option<HWND>,
    pair: &Pair,
    how: Leave,
    slide: bool,
    switched: impl FnOnce(),
) -> Left {
    let mut failed = Vec::new();
    let (home, own_exists) = match all_desktops() {
        Ok(ids) => match landing(pair, &ids) {
            Ok(home) => (home, ids.contains(&pair.own)),
            Err(e) => {
                // Home and the own desktop are both gone: nothing to undo.
                failed.push(e);
                return Left {
                    was_on_screen: false,
                    failed,
                };
            }
        },
        Err(e) => {
            failed.push(e);
            (pair.home, true)
        }
    };

    if how == Leave::Remove && own_exists {
        match leave_by_removing(hwnd, pair.own, home, switched, &mut failed) {
            Ok(was_on_screen) => {
                return Left {
                    was_on_screen,
                    failed,
                };
            }
            Err((e, switched_back)) => {
                failed.push(e);
                return leave_by_steps(
                    hwnd,
                    pair.own,
                    home,
                    own_exists,
                    slide,
                    switched_back,
                    failed,
                );
            }
        }
    }
    leave_by_steps(hwnd, pair.own, home, own_exists, slide, switched, failed)
}

/// [`Leave::Remove`]: removes `own` with `home` as the fallback, makes
/// sure the window (if `Some`) is on home, and if `own` was on screen waits
/// for Windows to bring home on screen (switching there itself if Windows
/// does not in time), then runs `switched`. Returns whether `own` was on
/// screen; a step after the removal that fails is added to `failed`. If
/// the removal fails, `switched` is handed back, unused, for the steps
/// that follow.
fn leave_by_removing<F: FnOnce()>(
    hwnd: Option<HWND>,
    own: GUID,
    home: GUID,
    switched: F,
    failed: &mut Vec<String>,
) -> Result<bool, (String, F)> {
    let was_on_screen = match current() {
        Ok(current) => current == own,
        Err(e) => return Err((e, switched)),
    };
    let started = Instant::now();
    if let Err(e) = remove(own, home) {
        return Err((e, switched));
    }
    // Windows moves what was on the own desktop to the fallback. Checked
    // before the focus, which must find the window on home.
    if let Some(hwnd) = hwnd
        && let Err(e) = put_on(home, hwnd)
    {
        failed.push(e);
    }
    if was_on_screen {
        // Windows takes the user to the fallback as part of the removal.
        let arrived = arrives(home, ARRIVAL_TIMEOUT);
        log!(
            "switch to={home:?} path=remove ms={}{}",
            started.elapsed().as_millis(),
            if arrived { "" } else { " arrived=false" }
        );
        // If it does not, in time, wingspan goes home itself.
        let at_home = if arrived {
            Ok(())
        } else {
            switch_to(home, false)
        };
        match at_home {
            Ok(()) => switched(),
            Err(e) => failed.push(e),
        }
    }
    Ok(was_on_screen)
}

/// Makes sure `hwnd` is on `desktop`, moving it there if it is not (and
/// logging that). A window that closed meanwhile needs no moving.
fn put_on(desktop: GUID, hwnd: HWND) -> Result<(), String> {
    let on = winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id());
    if on == Ok(desktop) {
        return Ok(());
    }
    let moved = step("move window", winvd::move_window_to_desktop(desktop, &hwnd));
    // SAFETY: plain query.
    if moved.is_err() && !unsafe { IsWindow(hwnd) }.as_bool() {
        return Ok(());
    }
    if moved.is_ok() {
        log!(
            "move window hwnd={:#x} to={desktop:?}: it was on {on:?}",
            hwnd.0 as isize
        );
    }
    moved
}

/// How long wingspan waits for Windows to report a desktop on screen after
/// an instant switch, or after removing the own desktop that was on screen.
const ARRIVAL_TIMEOUT: Duration = Duration::from_millis(500);

/// [`Leave::Steps`]: the window home, home on screen if `own` is, `own`
/// removed; see [`leave`].
fn leave_by_steps(
    hwnd: Option<HWND>,
    own: GUID,
    home: GUID,
    own_exists: bool,
    slide: bool,
    switched: impl FnOnce(),
    mut failed: Vec<String>,
) -> Left {
    if let Some(hwnd) = hwnd
        && let Err(e) = step("move window", winvd::move_window_to_desktop(home, &hwnd))
        // SAFETY: plain query. A window that closed meanwhile needs no moving.
        && unsafe { IsWindow(hwnd) }.as_bool()
    {
        failed.push(e);
    }
    let was_on_screen = match current() {
        Ok(current) => current == own,
        Err(e) => {
            failed.push(e);
            false
        }
    };
    if was_on_screen {
        match switch_to(home, slide) {
            Ok(()) => switched(),
            Err(e) => failed.push(e),
        }
    }
    if own_exists && let Err(e) = remove(own, home) {
        failed.push(e);
    }
    Left {
        was_on_screen,
        failed,
    }
}

/// Where a leaving window goes: home if it still exists, else the desktop
/// left of its own desktop (or right of it, if the own desktop is first).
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

/// The name of the window's app, for its own desktop: see
/// [`decide::app_label`].
pub fn app_name(hwnd: HWND) -> String {
    let path = exe_path(hwnd);
    let description = path.as_deref().and_then(file_description);
    decide::app_label(description.as_deref(), path.as_deref())
}

/// The file name of the exe that owns the window (such as `game.exe`),
/// for the exclusion list; `None` if Windows does not say (a protected or
/// elevated process).
pub fn exe_file_name(hwnd: HWND) -> Option<String> {
    exe_path(hwnd).map(|path| settings::file_name(&path).to_owned())
}

/// Full path of the exe that owns the window.
fn exe_path(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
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

/// The FileDescription string from an exe's version resource.
fn file_description(path: &str) -> Option<String> {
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

    // Each (language, code page) the resource lists, then US English/Unicode,
    // which is what most exes use.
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
        let key = format!(r"\StringFileInfo\{language:04x}{code_page:04x}\FileDescription");
        let text = String::from_utf16_lossy(query(&data, &key, false)?);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

/// A value from a version resource as UTF-16 units. Windows reports the
/// length in bytes for binary values (`len_in_bytes`, e.g. the translation
/// table) and in characters for strings.
fn query<'a>(data: &'a [u32], key: &str, len_in_bytes: bool) -> Option<&'a [u16]> {
    let key = HSTRING::from(key);
    let mut value = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` is a version resource from GetFileVersionInfoW; the
    // result points into it, so it lives as long as `data`.
    let found = unsafe { VerQueryValueW(data.as_ptr().cast(), &key, &mut value, &mut len) };
    if !found.as_bool() || value.is_null() || len == 0 {
        return None;
    }
    let units = if len_in_bytes { len / 2 } else { len } as usize;
    // SAFETY: Windows says `value` points at `units` UTF-16 units inside `data`.
    Some(unsafe { std::slice::from_raw_parts(value.cast::<u16>(), units) })
}
