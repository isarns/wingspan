//! Virtual-desktop steps on top of `winvd`: give a window its own desktop
//! next to home, and take it away again.
//!
//! Desktops are always named by GUID: indexes shift whenever a desktop is
//! created, moved or removed. Every `winvd` call is a blocking call into
//! Explorer on the calling thread.

use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
use windows::core::{GUID, HSTRING, PWSTR};

use crate::decide;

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

/// Gives `hwnd` its own desktop: creates it, moves it right of the window's
/// desktop (home), names it after `app` with the wingspan marker, and moves
/// the window there. Does not switch to it.
///
/// If any step after the create fails, the new desktop is removed again
/// (anything on it falls back to home), and the error names the step.
pub fn enter(hwnd: HWND, app: &str) -> Result<Pair, EnterFailed> {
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
        let target = step("reorder", index_of(home))? + 1;
        if step("reorder", index_of(own))? != target {
            step("reorder", winvd::move_desktop(own, target))?;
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

/// Makes `desktop` the one on screen (instantly).
pub fn switch_to(desktop: GUID) -> Result<(), String> {
    step("switch", winvd::switch_desktop(desktop))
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
/// `switched` runs right after the switch to home, before the removal, and
/// only if that switch was made and succeeded: what has to happen in the
/// moment after the switch (the focus) happens there.
///
/// Every step is tried even if an earlier one fails (removing the own
/// desktop moves the window home anyway). If the desktop list cannot be
/// read, it goes on as if home and the own desktop both still exist.
pub fn leave(hwnd: Option<HWND>, pair: &Pair, switched: impl FnOnce()) -> Left {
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

    if let Some(hwnd) = hwnd
        && let Err(e) = step("move window", winvd::move_window_to_desktop(home, &hwnd))
        // SAFETY: plain query. A window that closed meanwhile needs no moving.
        && unsafe { IsWindow(hwnd) }.as_bool()
    {
        failed.push(e);
    }
    let was_on_screen = match step(
        "find current",
        winvd::get_current_desktop().and_then(|d| d.get_id()),
    ) {
        Ok(current) => current == pair.own,
        Err(e) => {
            failed.push(e);
            false
        }
    };
    if was_on_screen {
        match switch_to(home) {
            Ok(()) => switched(),
            Err(e) => failed.push(e),
        }
    }
    if own_exists && let Err(e) = remove(pair.own, home) {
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
