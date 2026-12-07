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
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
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

/// Labels a failed `winvd` call with the step it belongs to.
fn step<T>(name: &str, result: winvd::Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{name}: {e:?}"))
}

/// The desktop's position now. Asks Windows by GUID every time: a
/// `winvd::Desktop` from a listing remembers the index it had back then.
fn index_of(desktop: GUID) -> winvd::Result<u32> {
    winvd::get_desktop(desktop).get_index()
}

/// Gives `hwnd` its own desktop: creates it, moves it right of the window's
/// desktop (home), names it after `app` with the wingspan marker, and moves
/// the window there. Does not switch to it.
///
/// If any step after the create fails, the new desktop is removed again
/// (anything on it falls back to home) and the error names the step.
pub fn enter(hwnd: HWND, app: &str) -> Result<Pair, String> {
    let home = step(
        "find home",
        winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id()),
    )?;
    let own = step("create", winvd::create_desktop().and_then(|d| d.get_id()))?;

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
        Err(e) => match winvd::remove_desktop(own, home) {
            Ok(()) => Err(e),
            Err(undo) => Err(format!(
                "{e}; removing the new desktop failed too: {undo:?}"
            )),
        },
    }
}

/// Makes `desktop` the one on screen (instantly).
pub fn switch_to(desktop: GUID) -> Result<(), String> {
    step("switch", winvd::switch_desktop(desktop))
}

/// Takes a window's own desktop away: puts the window (if it still exists)
/// back on home, goes to home if its own desktop is on screen, and removes
/// its own desktop, with home taking anything left on it. If home is gone,
/// the desktop left of the own desktop stands in for it.
///
/// Every step is tried even if an earlier one fails (removing the own
/// desktop moves the window home anyway); the error lists all that failed.
pub fn leave(hwnd: Option<HWND>, pair: &Pair) -> Result<(), String> {
    let home = landing(pair)?;
    let mut failed = Vec::new();

    if let Some(hwnd) = hwnd
        && let Err(e) = step("move window", winvd::move_window_to_desktop(home, &hwnd))
    {
        failed.push(e);
    }
    match step(
        "find current",
        winvd::get_current_desktop().and_then(|d| d.get_id()),
    ) {
        Ok(current) if current == pair.own => {
            if let Err(e) = switch_to(home) {
                failed.push(e);
            }
        }
        Ok(_) => {}
        Err(e) => failed.push(e),
    }
    if let Err(e) = step("remove", winvd::remove_desktop(pair.own, home)) {
        failed.push(e);
    }

    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("; "))
    }
}

/// Where a leaving window goes: home if it still exists, else the desktop
/// left of its own desktop (or right of it, if the own desktop is first).
fn landing(pair: &Pair) -> Result<GUID, String> {
    let ids: Vec<GUID> = step(
        "list desktops",
        winvd::get_desktops().and_then(|all| all.iter().map(|d| d.get_id()).collect()),
    )?;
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
