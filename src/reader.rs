//! What a screen reader says of the open overview: the text of a hidden label, a live region to it, so nothing takes the focus.

use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{
    Assertive, CAccPropServices, IAccPropServices, LiveSetting_Property_GUID, NotifyWinEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, CreateWindowExW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_LIVEREGIONCHANGED,
    GetMessageW, MSG, OBJID_CLIENT, PostThreadMessageW, SetWindowTextW, WM_APP, WM_QUIT,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, VARIANT, w};

use crate::log;

/// Posted to the reader thread: [`TEXT`] changed.
const WM_SAY: u32 = WM_APP + 1;

/// The thread's id and handle, while it runs.
static THREAD: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

/// What the label is to say next; only the newest counts.
static TEXT: Mutex<String> = Mutex::new(String::new());

/// A thread of its own, so a screen reader's questions never hold up the overview. Without it nothing is said.
pub fn start() {
    let (sent, told) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("reader".to_owned())
        .spawn(move || run(sent));
    let error = match spawned {
        Ok(handle) => match told.recv() {
            Ok(Ok(id)) => {
                *THREAD.lock().unwrap_or_else(PoisonError::into_inner) = Some((id, handle));
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => "its thread ended".to_owned(),
        },
        Err(e) => format!("no thread: {e}"),
    };
    log!("reader: unavailable: {error}");
}

pub fn stop() {
    let thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some((id, handle)) = thread else {
        return;
    };
    // SAFETY: posting to the reader thread, which has a message queue.
    if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
        let _ = handle.join();
    }
}

/// Never waits for the screen reader; an empty text only clears the last one.
pub fn say(text: &str) {
    let thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner);
    let Some((id, _)) = &*thread else {
        return;
    };
    text.clone_into(&mut TEXT.lock().unwrap_or_else(PoisonError::into_inner));
    // SAFETY: as in `stop`; no pointers.
    let _ = unsafe { PostThreadMessageW(*id, WM_SAY, WPARAM(0), LPARAM(0)) };
}

fn run(ready: Sender<Result<u32, String>>) {
    // SAFETY: undone below; this thread handles messages, as such an apartment must.
    if let Err(e) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
        let _ = ready.send(Err(format!("CoInitializeEx: {e}")));
        return;
    }
    match label() {
        Ok(label) => {
            // Kept while the label lives. NVDA reads the label without it, Narrator does not.
            let live = live(label);
            if let Err(e) = &live {
                log!("reader: the label is not live: {e}");
            }
            // SAFETY: plain query.
            let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
            listen(label);
            // SAFETY: this thread's own window.
            let _ = unsafe { DestroyWindow(label) };
        }
        Err(e) => {
            let _ = ready.send(Err(format!("label: {e}")));
        }
    }
    // SAFETY: every interface was let go of above.
    unsafe { CoUninitialize() };
}

/// Never shown. Topmost: of windows not in front, NVDA takes events only from those.
fn label() -> windows::core::Result<HWND> {
    // SAFETY: plain calls with static strings.
    unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            GetModuleHandleW(None)?,
            None,
        )
    }
}

/// The label's changes are said at once.
fn live(label: HWND) -> windows::core::Result<IAccPropServices> {
    // SAFETY: plain calls about this thread's own window.
    unsafe {
        let services: IAccPropServices =
            CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER)?;
        services.SetHwndProp(
            label,
            OBJID_CLIENT.0 as u32,
            CHILDID_SELF,
            LiveSetting_Property_GUID,
            &VARIANT::from(Assertive.0),
        )?;
        Ok(services)
    }
}

fn listen(label: HWND) {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if !msg.hwnd.is_invalid() || msg.message != WM_SAY {
            // SAFETY: as above.
            unsafe { DispatchMessageW(&msg) };
            continue;
        }
        let text = TEXT.lock().unwrap_or_else(PoisonError::into_inner).clone();
        // SAFETY: this thread's own window; the event says its text changed.
        unsafe {
            if SetWindowTextW(label, &HSTRING::from(&text)).is_ok() && !text.is_empty() {
                let (object, child) = (OBJID_CLIENT.0, CHILDID_SELF as i32);
                NotifyWinEvent(EVENT_OBJECT_LIVEREGIONCHANGED, label, object, child);
            }
        }
    }
}
