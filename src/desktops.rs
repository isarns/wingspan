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
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsZoomed,
};
use windows::core::{GUID, HRESULT, HSTRING, PWSTR};

use crate::arrange::UNNAMED;
use crate::decide;
use crate::explorer;
use crate::layout::{Hwnd, OldDesktop};
use crate::settings;
use crate::spaces;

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
            winvd::Error::ComError(code) => {
                decide::shell_starting(code.0) || decide::no_answer(code.0)
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for StepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {:?}", self.step, self.error)
    }
}

fn step<T>(name: &'static str, call: impl FnOnce() -> winvd::Result<T>) -> Result<T, StepError> {
    explorer::ask(call)
        .unwrap_or_else(|| Err(winvd::Error::ComError(HRESULT(decide::NO_ANSWER))))
        .map_err(|error| StepError { step: name, error })
}

/// Every desktop, left to right, with its name (empty if unreadable).
fn named_desktops() -> Result<Vec<(GUID, String)>, StepError> {
    step("list desktops", || {
        winvd::get_desktops().and_then(|all| {
            all.iter()
                .map(|d| Ok((d.get_id()?, d.get_name().unwrap_or_default())))
                .collect()
        })
    })
}

/// The desktop on screen now.
pub fn current() -> Result<GUID, String> {
    step("current desktop", || {
        winvd::get_current_desktop().and_then(|d| d.get_id())
    })
    .map_err(|e| e.to_string())
}

/// True if the desktop still exists, or winvd cannot say.
pub fn exists(desktop: GUID) -> bool {
    named_desktops()
        .ok()
        .is_none_or(|all| all.iter().any(|(id, _)| *id == desktop))
}

/// Every desktop in Task View order with the counted windows on it (pinned ones skipped), and the current one's index.
pub fn old_desktops() -> Result<(Vec<OldDesktop>, usize), String> {
    let desktops = named_desktops().map_err(|e| e.to_string())?;
    let here = current()?;
    let at = desktops
        .iter()
        .position(|(id, _)| *id == here)
        .ok_or("the current desktop is not listed")?;
    let mut old: Vec<OldDesktop> = desktops
        .iter()
        .map(|(_, name)| OldDesktop {
            marked: decide::is_own_desktop_name(name),
            windows: Vec::new(),
        })
        .collect();
    if desktops.len() < 2 {
        return Ok((old, at));
    }
    let primary = spaces::primary().ok_or("no screen")?;
    // Counted anywhere first: winvd is asked only about those.
    for hwnd in spaces::top_level()
        .into_iter()
        .filter(|&h| spaces::counted(h, true))
    {
        let Some(on) = desktop_of(hwnd)? else {
            continue;
        };
        let Some(d) = desktops.iter().position(|(id, _)| *id == on) else {
            continue;
        };
        let elsewhere = d != at;
        if (!elsewhere && !spaces::counted(hwnd, false)) || (elsewhere && pinned(hwnd)?) {
            continue;
        }
        let screen = spaces::screen_of(hwnd).unwrap_or_else(|| primary.clone());
        // SAFETY: plain query.
        let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
        old[d].windows.push((hwnd.0 as Hwnd, screen, maximized));
    }
    Ok((old, at))
}

/// The desktop a window is on; `None` if it has none (no view); an `Err` if Explorer is away.
fn desktop_of(hwnd: HWND) -> Result<Option<GUID>, String> {
    match step("desktop of a window", || {
        winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id())
    }) {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.shell_away() => Err(e.to_string()),
        Err(_) => Ok(None),
    }
}

/// Shown on every desktop: it belongs to none of them. `Err` if Explorer does not answer.
fn pinned(hwnd: HWND) -> Result<bool, String> {
    let sure = |answer: winvd::Result<bool>| match answer {
        Err(winvd::Error::ComError(code)) if decide::no_answer(code.0) => {
            Err(winvd::Error::ComError(code))
        }
        other => Ok(other.unwrap_or(false)),
    };
    step("pinned", || {
        Ok(sure(winvd::is_pinned_window(hwnd))? || sure(winvd::is_pinned_app(hwnd))?)
    })
    .map_err(|e| e.to_string())
}

/// To `here`, the desktop on screen.
pub fn move_here(hwnd: HWND, here: GUID) -> Result<(), String> {
    step("move here", || winvd::move_window_to_desktop(here, &hwnd)).map_err(|e| e.to_string())
}

/// Every desktop but `keep`, whatever is left on them going to `keep`; how many went.
pub fn remove_others(keep: GUID) -> Result<usize, String> {
    let desktops = named_desktops().map_err(|e| e.to_string())?;
    let mut removed = 0;
    for (id, _) in desktops.into_iter().filter(|(id, _)| *id != keep) {
        step("remove", || winvd::remove_desktop(id, keep)).map_err(|e| e.to_string())?;
        removed += 1;
    }
    Ok(removed)
}

/// Whether the window is on `desktop` (pinned ones are on all); `None` if winvd cannot say.
pub fn is_on(hwnd: HWND, desktop: GUID) -> Option<bool> {
    let on = desktop_of(hwnd).ok()??;
    Some(on == desktop || pinned(hwnd).ok()?)
}

/// Whether the virtual-desktop API answers; `Ok` carries the desktop count.
pub fn api_ok() -> Result<u32, String> {
    step("count", winvd::get_desktop_count).map_err(|e| format!("{:?}", e.error))
}

/// The app's name for the log, which never holds a window's title.
pub fn app_name(hwnd: HWND) -> String {
    let Some(path) = exe_path(hwnd) else {
        return UNNAMED.to_owned();
    };
    decide::app_label(file_description(&path).as_deref(), Some(&path))
}

/// The app's name on screen: a Store app's frame with no app in it yet goes by its title.
pub fn shown_name(hwnd: HWND) -> String {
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

/// As Start names a Store app, whose exe has a poor name or none ("Notepad.exe", "CalculatorApp"); else [`shown_name`].
pub fn start_name(hwnd: HWND) -> String {
    store_name(hwnd).unwrap_or_else(|| shown_name(hwnd))
}

fn store_name(hwnd: HWND) -> Option<String> {
    let pid = app_pid(hwnd)?;
    let mut id = [0u16; 256];
    let mut len = id.len() as u32;
    // SAFETY: the handle is closed here; `len` is the buffer's real size in characters.
    let found = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let found = GetApplicationUserModelId(process, &mut len, PWSTR(id.as_mut_ptr()));
        let _ = CloseHandle(process);
        found
    };
    found.ok().ok()?;
    // `len` counts the closing NUL.
    let id = String::from_utf16_lossy(id.get(..len.checked_sub(1)? as usize)?);
    let path = HSTRING::from(format!(r"shell:AppsFolder\{id}"));
    // SAFETY: plain calls on the main thread's COM apartment; the name is copied, then freed once.
    let name = unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&path, None).ok()?;
        let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let text = name.to_string();
        CoTaskMemFree(Some(name.0.cast()));
        text.ok()?
    };
    (!name.trim().is_empty()).then_some(name)
}

pub(crate) fn class_name(hwnd: HWND) -> String {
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
pub fn exe_path(hwnd: HWND) -> Option<String> {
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
