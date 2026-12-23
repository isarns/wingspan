//! The shell's cloak: hides a window with no desktop switch; it stays in the taskbar and Alt+Tab.

use std::ffi::c_void;
use std::sync::Once;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWM_CLOAKED_SHELL, DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, CoCreateInstance, CoIncrementMTAUsage, IServiceProvider,
};
use windows::core::{GUID, HRESULT, IUnknown, Interface};

use crate::decide::NO_ANSWER;
use crate::explorer;

const CLSID_IMMERSIVE_SHELL: GUID = GUID::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
const IID_VIEW_COLLECTION: GUID = GUID::from_u128(0x1841C6D7_4F9D_42C0_AF41_8747538F10E5);
/// `IApplicationViewCollection::GetViewForHwnd` (3 `IUnknown` + 3 before it).
const GET_VIEW_FOR_HWND: usize = 6;
/// `IApplicationView::SetCloak` (3 `IUnknown` + 3 `IInspectable` + 6).
const SET_CLOAK: usize = 12;

static MTA: Once = Once::new();

/// The shell's view collection (`IApplicationViewCollection`), one per thread that calls it.
pub struct Shell {
    collection: IUnknown,
}

/// A window's view in the shell (`IApplicationView`).
pub struct View(IUnknown);

/// `this` must be a live COM object whose vtable has more than `index` entries.
unsafe fn slot(this: *mut c_void, index: usize) -> *const c_void {
    unsafe { *(*(this as *const *const *const c_void)).add(index) }
}

impl Shell {
    pub fn connect() -> Result<Shell, String> {
        Shell::try_connect().map_err(|f| f.text)
    }

    /// [`Shell::connect`] with the shell's code.
    pub(crate) fn try_connect() -> Result<Shell, Failed> {
        explorer::ask(Shell::connect_now).unwrap_or_else(|| Err(Failed::unasked()))
    }

    fn connect_now() -> Result<Shell, Failed> {
        let failed = |what: &'static str| {
            move |e: windows::core::Error| Failed {
                code: e.code().0,
                text: format!("{what}: {e}"),
            }
        };
        // SAFETY: plain call; the cookie is kept for the life of the process on purpose.
        MTA.call_once(|| {
            let _ = unsafe { CoIncrementMTAUsage() };
        });
        // SAFETY: plain COM calls; `out` is written by QueryService before use.
        unsafe {
            let provider: IServiceProvider =
                CoCreateInstance(&CLSID_IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER)
                    .map_err(failed("ImmersiveShell"))?;
            let mut out = std::ptr::null_mut();
            (Interface::vtable(&provider).QueryService)(
                provider.as_raw(),
                &IID_VIEW_COLLECTION,
                &IID_VIEW_COLLECTION,
                &mut out,
            )
            .ok()
            .map_err(failed("view collection"))?;
            Ok(Shell {
                collection: IUnknown::from_raw(out),
            })
        }
    }

    pub fn hide(&self, hwnd: HWND) -> Result<(), String> {
        self.set_cloak(hwnd, true).map_err(|f| f.text)
    }

    pub fn show(&self, hwnd: HWND) -> Result<(), String> {
        self.set_cloak(hwnd, false).map_err(|f| f.text)
    }

    /// [`Shell::hide`] or [`Shell::show`] with the shell's code, for retry and reconnect decisions.
    pub fn set_cloak(&self, hwnd: HWND, hidden: bool) -> Result<(), Failed> {
        explorer::ask(|| self.view(hwnd)?.set_cloak(hidden))
            .unwrap_or_else(|| Err(Failed::unasked()))
    }

    /// With no time limit of its own.
    pub fn view(&self, hwnd: HWND) -> Result<View, Failed> {
        type Get = unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT;
        // SAFETY: a slot fixed by the shell's interface (spike, 25H2/26H2); `out` checked before use.
        unsafe {
            let get: Get = std::mem::transmute(slot(self.collection.as_raw(), GET_VIEW_FOR_HWND));
            let mut out = std::ptr::null_mut();
            let found = get(self.collection.as_raw(), hwnd, &mut out);
            if found.is_err() || out.is_null() {
                return Err(Failed {
                    code: found.0,
                    text: format!("no view: {found:?}"),
                });
            }
            Ok(View(IUnknown::from_raw(out)))
        }
    }
}

impl View {
    /// With no time limit of its own.
    pub fn set_cloak(&self, hidden: bool) -> Result<(), Failed> {
        type Cloak = unsafe extern "system" fn(*mut c_void, u32, i32) -> HRESULT;
        // SAFETY: a slot fixed by the shell's interface (spike, 25H2/26H2).
        let done = unsafe {
            let set: Cloak = std::mem::transmute(slot(self.0.as_raw(), SET_CLOAK));
            set(self.0.as_raw(), 1, if hidden { 2 } else { 0 })
        };
        done.ok().map_err(|e| Failed {
            code: done.0,
            text: format!("SetCloak: {e}"),
        })
    }
}

/// A refused cloak or uncloak: the shell's `HRESULT` and what to log.
#[derive(Debug, Clone)]
pub struct Failed {
    pub code: i32,
    pub text: String,
}

impl Failed {
    /// Explorer did not answer a moment ago: no call was made.
    pub(crate) fn unasked() -> Failed {
        Failed {
            code: NO_ANSWER,
            text: "Explorer does not answer".to_owned(),
        }
    }
}

/// `DWMWA_CLOAKED` reads `DWM_CLOAKED_SHELL`: the shell hides it (our cloak, or another desktop).
pub fn is_shell_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: plain query; `cloaked` outlives it.
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4).is_ok()
            && cloaked == DWM_CLOAKED_SHELL
    }
}
