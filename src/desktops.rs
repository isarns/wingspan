//! Desktop steps on `winvd`: desktops go by GUID (indexes shift); every call blocks on Explorer.

use std::sync::OnceLock;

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
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId,
};
use windows::core::{GUID, HSTRING, PWSTR};

use crate::decide;
use crate::log;
use crate::settings;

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

fn step<T>(name: &'static str, result: winvd::Result<T>) -> Result<T, StepError> {
    result.map_err(|error| StepError { step: name, error })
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
