//! `e2e --probe-taskbar`: which taskbar mechanism Explorer honours (gates G0–G10, then a VERDICT).

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, IServiceProvider,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
    UIA_ControlTypePropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, VK_ESCAPE, VK_LWIN,
};
use windows::Win32::UI::Shell::{
    ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, ITaskbarList2, SHAppBarMessage,
    SHQueryUserNotificationState, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GetCursorPos,
    GetWindowLongPtrW, HWND_TOPMOST, LWA_ALPHA, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
    SET_WINDOW_POS_FLAGS, SW_SHOWNOACTIVATE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
    TranslateMessage, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BSTR, GUID, HRESULT, IUnknown, Interface, VARIANT, w};
use wingspan::dock::{DWELL, HIDE_AFTER, Marked, journal_line, parse_journal};
use wingspan::layout::ScreenId;

use crate::checks::*;
use crate::driver::{empty_scratch, guarded, note, record_panics, shell_pid};
use crate::input::*;
use crate::scenarios_life::restart_shell;
use crate::taskbar::{
    Screen, Taskbar, bottom_edge, left, primary, screens, shown, taskbar_on, topmost,
};
use crate::windows::*;

/// How often a change is looked for, and how long at most.
const STEP: Duration = Duration::from_millis(10);
const LIMIT: Duration = Duration::from_secs(2);
/// Re-marks after an Explorer restart: every `REMARK_EVERY`, for `REMARK_FOR` at most.
const REMARK_EVERY: Duration = Duration::from_secs(5);
const REMARK_FOR: Duration = Duration::from_secs(120);
/// The renamed driver every helper window runs in.
const HELPER_EXE: &str = "e2e-probe-fs.exe";

/// `--probe-taskbar` with no step runs the gates; `glue` proves `wingspan::taskbar`; the rest are child steps.
pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None => probe(None),
        Some("only") => match args.get(1) {
            Some(ids) => probe(Some(ids.split(',').map(str::to_owned).collect())),
            None => {
                println!("e2e --probe-taskbar: only needs gate ids, e.g. only G4f,G6");
                1
            }
        },
        Some(step @ ("mark" | "unmark")) => child_step(step == "mark", args.get(1)),
        Some("glue") => glue(),
        Some("hide-and-exit") => hide_and_exit(args.get(1), args.get(2)),
        Some(other) => {
            println!(
                "e2e --probe-taskbar: unknown step {other:?}; steps: only <ids> | mark|unmark <hwnd> | glue | hide-and-exit <hwnd> <device>"
            );
            1
        }
    }
}

/// Marks or unmarks, then exits with no clean-up: the object is never released.
fn child_step(on: bool, hwnd: Option<&String>) -> i32 {
    let Some(raw) = hwnd.map(String::as_str).and_then(parse_handle) else {
        println!("e2e --probe-taskbar: mark|unmark needs a window handle");
        return 1;
    };
    // SAFETY: COM on this thread for the rest of the process.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let marked = new_list().and_then(|list| {
        // SAFETY: a live object; a stale handle only makes the call fail.
        let done = unsafe { list.MarkFullscreenWindow(HWND(raw as *mut c_void), BOOL::from(on)) };
        std::mem::forget(list);
        done.map_err(|e| format!("MarkFullscreenWindow: {e}"))
    });
    match marked {
        Ok(()) => {
            println!("child: MarkFullscreenWindow({raw:#x}, {on}) ok");
            0
        }
        Err(e) => {
            println!("child: {e}");
            1
        }
    }
}

fn parse_handle(text: &str) -> Option<isize> {
    match text.strip_prefix("0x") {
        Some(hex) => isize::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn new_list() -> Result<ITaskbarList2, String> {
    // SAFETY: plain COM calls on an initialised thread.
    unsafe {
        let list: ITaskbarList2 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("TaskbarList: {e}"))?;
        list.HrInit().map_err(|e| format!("HrInit: {e}"))?;
        Ok(list)
    }
}

/// One taskbar's two readings.
#[derive(Clone, Copy, Default)]
struct Bar {
    found: bool,
    shown: bool,
    top: bool,
}

/// Both taskbars at one moment, primary first.
#[derive(Clone, Copy)]
struct Look([Bar; 2]);

impl Look {
    fn shown(&self, s: usize) -> bool {
        self.0[s].found && self.0[s].shown
    }

    fn lowered(&self, s: usize) -> bool {
        self.0[s].found && !self.0[s].shown
    }
}

/// A gate's line: pass, fail, or a reading only.
#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Pass,
    Fail,
    Value,
}

fn judged(pass: bool) -> Outcome {
    if pass { Outcome::Pass } else { Outcome::Fail }
}

/// The time something took, or `never` within the poll.
fn ms(took: Option<u128>) -> String {
    took.map_or_else(|| "never".to_owned(), |t| format!("{t}ms"))
}

/// Whether a state held for a whole period, else when it broke.
fn held(broke: Option<u128>) -> String {
    broke.map_or_else(|| "held".to_owned(), |t| format!("broke@{t}ms"))
}

fn short(device: &str) -> String {
    device.trim_start_matches(r"\\.\").to_owned()
}

fn middle(r: RECT) -> POINT {
    POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    }
}

/// M9-R2's raise: topmost, shown, no activation, asynchronous.
fn raise(bar: HWND) -> String {
    raise_with(bar, SWP_ASYNCWINDOWPOS)
}

/// The raise with extra flags (`SWP_ASYNCWINDOWPOS`, or none for the synchronous reading).
fn raise_with(bar: HWND, extra: SET_WINDOW_POS_FLAGS) -> String {
    // SAFETY: z-order only; a stale handle just fails.
    let done = unsafe {
        SetWindowPos(
            bar,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | extra,
        )
    };
    format!("{done:?}")
}

/// M9-R2's lower: just below `window`, which drops topmost.
fn lower(bar: HWND, window: HWND) -> String {
    // SAFETY: as above.
    let done = unsafe {
        SetWindowPos(
            bar,
            window,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    };
    format!("{done:?}")
}

fn right_click_at(point: POINT) {
    move_to(point);
    thread::sleep(Duration::from_millis(150));
    send(
        &[mouse(MOUSEEVENTF_RIGHTDOWN), mouse(MOUSEEVENTF_RIGHTUP)],
        "right-click",
    );
}

/// The foreground window's exe and class, as `dock::keeps_taskbar` takes them.
fn foreground_app() -> String {
    describe(foreground())
}

fn notification_state() -> String {
    // SAFETY: plain query.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) => {
            let name = match state.0 {
                1 => "QUNS_NOT_PRESENT",
                2 => "QUNS_BUSY",
                3 => "QUNS_RUNNING_D3D_FULL_SCREEN",
                4 => "QUNS_PRESENTATION_MODE",
                5 => "QUNS_ACCEPTS_NOTIFICATIONS",
                6 => "QUNS_QUIET_TIME",
                7 => "QUNS_APP",
                _ => "unknown",
            };
            format!("{name}({})", state.0)
        }
        Err(e) => format!("error {e}"),
    }
}

/// A taskbar button as UI Automation lists it.
struct Button {
    name: String,
    id: String,
    rect: RECT,
}

/// A thread in a single-threaded apartment that makes every COM call: marks, cloaks, UIA.
struct Com {
    jobs: mpsc::Sender<Job>,
}

type Job = Box<dyn FnOnce(&mut Shell) + Send>;

/// The COM thread's state: the `ITaskbarList2` it marks through.
struct Shell {
    list: Option<ITaskbarList2>,
}

impl Com {
    /// Never joined: a call stuck in a hung Explorer must not hold up the probe's exit.
    fn start() -> Com {
        let (jobs, received) = mpsc::channel::<Job>();
        thread::spawn(move || {
            // SAFETY: this thread's apartment, for as long as it runs.
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let mut shell = Shell { list: None };
            loop {
                match received.recv_timeout(STEP) {
                    Ok(job) => job(&mut shell),
                    Err(RecvTimeoutError::Timeout) => pump_waiting(),
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Com { jobs }
    }

    fn call<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Shell) -> T + Send + 'static,
    ) -> Result<T, String> {
        let (answer, answered) = mpsc::channel();
        self.jobs
            .send(Box::new(move |shell| {
                let _ = answer.send(f(shell));
            }))
            .map_err(|_| "the COM thread has ended".to_owned())?;
        answered
            .recv_timeout(Duration::from_secs(30))
            .map_err(|e| format!("the COM thread did not answer: {e}"))
    }

    /// `fresh`: through a new `ITaskbarList2` (after an Explorer restart).
    fn mark(&self, window: HWND, on: bool, fresh: bool) -> Result<(), String> {
        let raw = window.0 as isize;
        self.call(move |shell| shell.mark(raw, on, fresh))?
    }

    fn cloak(&self, window: HWND, hide: bool) -> Result<(), String> {
        let raw = window.0 as isize;
        self.call(move |_| cloak(raw, hide))?
    }

    fn buttons(&self, bar: HWND) -> Result<Vec<Button>, String> {
        let raw = bar.0 as isize;
        self.call(move |_| buttons(raw))?
    }

    /// What UI Automation finds at a point, and whether it is a button.
    fn element_at(&self, point: POINT) -> Result<(bool, String), String> {
        let (x, y) = (point.x, point.y);
        self.call(move |_| element_at(POINT { x, y }))?
    }
}

impl Shell {
    fn mark(&mut self, raw: isize, on: bool, fresh: bool) -> Result<(), String> {
        if fresh || self.list.is_none() {
            self.list = Some(new_list()?);
        }
        let list = self.list.as_ref().ok_or("no TaskbarList")?;
        // SAFETY: a live object; a stale handle only makes the call fail.
        unsafe { list.MarkFullscreenWindow(HWND(raw as *mut c_void), BOOL::from(on)) }
            .map_err(|e| format!("MarkFullscreenWindow({on}): {e}"))
    }
}

/// Lets the apartment's hidden window answer while the thread waits for work.
fn pump_waiting() {
    let mut msg = MSG::default();
    // SAFETY: `msg` outlives each call.
    unsafe {
        while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

const CLSID_IMMERSIVE_SHELL: GUID = GUID::from_u128(0xC2F03A33_21F5_47FA_B4BB_156362A2F239);
const IID_VIEW_COLLECTION: GUID = GUID::from_u128(0x1841C6D7_4F9D_42C0_AF41_8747538F10E5);

/// Entry `index` of a COM object's vtable.
unsafe fn slot(this: *mut c_void, index: usize) -> *const c_void {
    // SAFETY: the caller passes a live COM object with at least `index + 1` entries.
    unsafe { *(*(this as *const *const *const c_void)).add(index) }
}

/// `IApplicationView::SetCloak` through the vtable values of `m8-spike.md` §5.
fn cloak(raw: isize, hide: bool) -> Result<(), String> {
    type GetViewForHwnd = unsafe extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT;
    type SetCloak = unsafe extern "system" fn(*mut c_void, u32, i32) -> HRESULT;
    // SAFETY: slot 6 of IApplicationViewCollection and slot 12 of IApplicationView, as measured.
    unsafe {
        let provider: IServiceProvider =
            CoCreateInstance(&CLSID_IMMERSIVE_SHELL, None, CLSCTX_LOCAL_SERVER)
                .map_err(|e| format!("ImmersiveShell: {e}"))?;
        let mut raw_collection = std::ptr::null_mut();
        (Interface::vtable(&provider).QueryService)(
            provider.as_raw(),
            &IID_VIEW_COLLECTION,
            &IID_VIEW_COLLECTION,
            &mut raw_collection,
        )
        .ok()
        .map_err(|e| format!("view collection: {e}"))?;
        let collection = IUnknown::from_raw(raw_collection);
        let get =
            std::mem::transmute::<*const c_void, GetViewForHwnd>(slot(collection.as_raw(), 6));
        let mut raw_view = std::ptr::null_mut();
        get(collection.as_raw(), HWND(raw as *mut c_void), &mut raw_view)
            .ok()
            .map_err(|e| format!("GetViewForHwnd: {e}"))?;
        if raw_view.is_null() {
            return Err("GetViewForHwnd: no view".to_owned());
        }
        let view = IUnknown::from_raw(raw_view);
        let set = std::mem::transmute::<*const c_void, SetCloak>(slot(view.as_raw(), 12));
        set(view.as_raw(), 1, if hide { 2 } else { 0 })
            .ok()
            .map_err(|e| format!("SetCloak: {e}"))
    }
}

fn automation() -> Result<IUIAutomation, String> {
    // SAFETY: plain COM call on an initialised thread.
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("UI Automation: {e}"))
}

fn text(name: windows::core::Result<BSTR>) -> String {
    name.map(|b| b.to_string()).unwrap_or_default()
}

fn buttons(bar: isize) -> Result<Vec<Button>, String> {
    let ua = automation()?;
    // SAFETY: plain UI Automation queries.
    unsafe {
        let buttons = ua
            .CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ButtonControlTypeId.0),
            )
            .map_err(|e| format!("button condition: {e}"))?;
        let root = ua
            .ElementFromHandle(HWND(bar as *mut c_void))
            .map_err(|e| format!("taskbar element: {e}"))?;
        let all = root
            .FindAll(TreeScope_Descendants, &buttons)
            .map_err(|e| format!("taskbar buttons: {e}"))?;
        let mut found = Vec::new();
        for i in 0..all.Length().unwrap_or(0) {
            if let Ok(e) = all.GetElement(i) {
                found.push(Button {
                    name: text(e.CurrentName()),
                    id: text(e.CurrentAutomationId()),
                    rect: e.CurrentBoundingRectangle().unwrap_or_default(),
                });
            }
        }
        Ok(found)
    }
}

fn element_at(point: POINT) -> Result<(bool, String), String> {
    let ua = automation()?;
    // SAFETY: plain UI Automation queries.
    unsafe {
        let e = ua
            .ElementFromPoint(point)
            .map_err(|e| format!("element at ({}, {}): {e}", point.x, point.y))?;
        let kind = e
            .CurrentControlType()
            .map_err(|e| format!("its type: {e}"))?;
        Ok((
            kind == UIA_ButtonControlTypeId,
            format!(
                "type {} {:?} [{}]",
                kind.0,
                text(e.CurrentName()),
                text(e.CurrentClassName())
            ),
        ))
    }
}

extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Click-through, topmost, non-activating, shown over `area` (as `anim.rs` makes it).
fn make_overlay(area: RECT) -> Result<HWND, String> {
    // SAFETY: a window of the calling thread; static class name; `overlay_proc` matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module: {e}"))?;
        let class = w!("e2e-probe-overlay");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TRANSPARENT
                | WS_EX_LAYERED
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOPMOST,
            class,
            w!("e2e probe overlay"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("create: {e}"))?;
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA);
        let _ = SetWindowPos(
            window,
            HWND_TOPMOST,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOACTIVATE,
        );
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        Ok(window)
    }
}

/// G6: the overlay over `area` for `up`, on its own thread; says its ex-style once shown.
fn overlay(
    area: RECT,
    up: Duration,
) -> (mpsc::Receiver<Result<u32, String>>, thread::JoinHandle<()>) {
    let (shown_tx, shown_rx) = mpsc::channel();
    let thread = thread::spawn(move || {
        let window = match make_overlay(area) {
            Ok(window) => window,
            Err(e) => {
                let _ = shown_tx.send(Err(e));
                return;
            }
        };
        // SAFETY: plain query on this thread's own window.
        let ex = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
        let _ = shown_tx.send(Ok(ex));
        let until = Instant::now() + up;
        while Instant::now() < until {
            pump_waiting();
            thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: this thread's own window.
        let _ = unsafe { DestroyWindow(window) };
    });
    (shown_rx, thread)
}

/// G0: two screens, both taskbars, all taskbars on, no auto-hide, both shown; else what is missing.
fn g0() -> Result<([Screen; 2], String), String> {
    let mut missing = Vec::new();
    let all = screens();
    if all.len() != 2 {
        missing.push(format!("{} screens, want 2", all.len()));
    }
    let main = primary();
    let side = all
        .into_iter()
        .find(|s| main.as_ref().is_none_or(|m| m.device != s.device));
    let (Some(main), Some(side)) = (main, side) else {
        missing.push("no primary and second screen".to_owned());
        return Err(missing.join("; "));
    };
    let main_bar = taskbar_on(&main.device).filter(|t| t.class == "Shell_TrayWnd");
    if main_bar.is_none() {
        missing.push(format!("no Shell_TrayWnd on {}", main.device));
    }
    let side_bar = taskbar_on(&side.device).filter(|t| t.class == "Shell_SecondaryTrayWnd");
    if side_bar.is_none() {
        missing.push(format!(
            "no Shell_SecondaryTrayWnd on {}: \"Show my taskbar on all displays\" is off",
            side.device
        ));
    }
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    // SAFETY: `data` is sized and outlives the call; ABM_GETSTATE only reads.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
    if state & ABS_AUTOHIDE != 0 {
        missing.push(format!("the taskbar auto-hides (state {state:#x})"));
    }
    if let (Some(a), Some(b)) = (&main_bar, &side_bar)
        && !wait_until(TIMEOUT, || shown(a) && shown(b))
    {
        missing.push(format!(
            "both taskbars shown: primary {}, second {}",
            shown(a),
            shown(b)
        ));
    }
    if !missing.is_empty() {
        return Err(missing.join("; "));
    }
    let detail = format!(
        "screens {} {:?} (primary, {:?}) and {} {:?} ({:?}); ABM_GETSTATE {state:#x}",
        short(&main.device),
        main.monitor,
        main_bar.map(|t| t.class),
        short(&side.device),
        side.monitor,
        side_bar.map(|t| t.class),
    );
    Ok(([main, side], detail))
}

/// Every gate, or with `only` just the groups holding those ids (a re-measure: no VERDICT).
fn probe(only: Option<Vec<String>>) -> i32 {
    if let Err(e) = empty_scratch() {
        println!("e2e: {e}");
        return 1;
    }
    // Before panics are kept quiet: a failed copy says why.
    let exe = renamed_driver(HELPER_EXE);
    record_panics();
    if let Err(e) = guarded(|| {
        on_fresh_thread(|| {
            reset();
        });
        Ok(())
    }) {
        println!("probe: reset: {e}");
    }
    let (screens, detail) = match g0() {
        Ok(found) => found,
        Err(missing) => {
            println!("GATE G0 both fail missing: {missing}");
            return 2;
        }
    };
    let mut p = Probe {
        names: [short(&screens[0].device), short(&screens[1].device)],
        screens,
        com: Com::start(),
        exe,
        label: "G0".to_owned(),
        outcomes: HashMap::new(),
        transient: Vec::new(),
        settled: Vec::new(),
        marked: Vec::new(),
        cloaked: Vec::new(),
        shrink: [None, None],
        remark: [None, None],
    };
    p.line("G0", None, Outcome::Pass, detail);
    type Gate = fn(&mut Probe, usize) -> Result<(), String>;
    let gates: [(&[&'static str], Gate); 14] = [
        (&["G1", "G1b"], Probe::g1),
        (&["G2", "G2e", "G2b"], Probe::g2),
        (&["G2c"], Probe::g2c),
        (&["G2d"], Probe::g2d),
        (&["G3", "G3b"], Probe::g3),
        (&["G4a", "G4b", "G4d"], Probe::g4),
        (&["G4c"], Probe::g4c),
        (&["G4f"], Probe::g4f),
        (&["G5"], Probe::g5),
        (&["G6"], Probe::g6),
        (&["G7", "G7b", "G7c"], Probe::g7),
        (&["G10"], Probe::g10),
        // Just before G8, whose restarts undo whatever Start or the jump list leave behind.
        (&["G4e"], Probe::g4e),
        (&["G8"], Probe::g8),
    ];
    for s in 0..2 {
        for (ids, gate) in gates {
            if only
                .as_ref()
                .is_some_and(|o| !ids.iter().any(|id| o.iter().any(|w| w == id)))
            {
                continue;
            }
            // A fresh thread each: the desktop API's objects die with an Explorer restart (G8).
            on_fresh_thread(|| p.run_gate(ids, s, gate));
        }
    }
    p.g9();
    match only {
        None => p.verdict(),
        Some(ids) => println!("VERDICT not judged: a re-measure of {}", ids.join(",")),
    }
    on_fresh_thread(|| p.clean_up());
    0
}

/// The probe's state across gates.
struct Probe {
    /// Primary first.
    screens: [Screen; 2],
    names: [String; 2],
    com: Com,
    exe: PathBuf,
    /// The gate running now, for G9's notes.
    label: String,
    outcomes: HashMap<(&'static str, usize), Outcome>,
    /// G9: `shown` and `topmost` apart while a change was polled, and at settled moments.
    transient: Vec<String>,
    settled: Vec<String>,
    /// What the driver marked and cloaked, as raw handles, undone at each gate's end.
    marked: Vec<isize>,
    cloaked: Vec<isize>,
    /// G4f per screen: ms to shown after shrink + unmark, ms to lowered after back + mark.
    shrink: [Option<(Option<u128>, Option<u128>)>; 2],
    /// G8 per screen: the first re-mark that took, seconds after the new taskbar was first shown.
    remark: [Option<Option<u64>>; 2],
}

impl Probe {
    fn run_gate(
        &mut self,
        ids: &[&'static str],
        s: usize,
        gate: fn(&mut Probe, usize) -> Result<(), String>,
    ) {
        self.label = format!("{}/{}", ids[0], self.names[s]);
        let outcome = guarded(|| gate(self, s));
        for &id in ids {
            if !self.outcomes.contains_key(&(id, s)) {
                let why = match &outcome {
                    Err(e) => format!("error: {e}"),
                    Ok(()) => "not reached".to_owned(),
                };
                self.line(id, Some(s), Outcome::Fail, why);
            }
        }
        self.clean_up();
    }

    /// Unmarks and uncloaks what the driver touched, closes every helper, and leaves both taskbars topmost.
    fn clean_up(&mut self) {
        for raw in std::mem::take(&mut self.cloaked) {
            let _ = self.com.cloak(HWND(raw as *mut c_void), false);
        }
        for raw in std::mem::take(&mut self.marked) {
            let _ = self.com.mark(HWND(raw as *mut c_void), false, false);
        }
        if let Err(e) = guarded(|| {
            reset();
            Ok(())
        }) {
            note(format!("{}: clean-up: {e}", self.label));
        }
        let found = |p: &Probe| (0..2).all(|s| taskbar_on(&p.screens[s].device).is_some());
        if !wait_until(Duration::from_secs(90), || found(self)) {
            note(format!("{}: clean-up: a taskbar is missing", self.label));
        }
        let normal = |p: &Probe| {
            (0..2)
                .all(|s| taskbar_on(&p.screens[s].device).is_some_and(|t| shown(&t) && topmost(&t)))
        };
        if !wait_until(Duration::from_secs(3), || normal(self)) {
            for s in 0..2 {
                if let Some(t) = taskbar_on(&self.screens[s].device).filter(|t| !topmost(t)) {
                    let call = raise(t.hwnd);
                    note(format!(
                        "{}: clean-up: raised {}'s taskbar back to topmost ({call})",
                        self.label, self.names[s]
                    ));
                }
            }
            if !wait_until(Duration::from_secs(3), || normal(self)) {
                let look = self.look();
                note(format!(
                    "{}: clean-up: taskbars not back to normal: {}",
                    self.label,
                    self.readings(&look)
                ));
            }
        }
        move_to(middle(self.screens[0].monitor));
    }

    fn look(&mut self) -> Look {
        let mut bars = [Bar::default(); 2];
        for (s, bar) in bars.iter_mut().enumerate() {
            if let Some(t) = taskbar_on(&self.screens[s].device) {
                *bar = Bar {
                    found: true,
                    shown: shown(&t),
                    top: topmost(&t),
                };
            }
        }
        let look = Look(bars);
        self.apart(&look, "", false);
        look
    }

    /// G9: notes each taskbar whose `shown` and `topmost` disagree.
    fn apart(&mut self, look: &Look, what: &str, settled: bool) {
        for (s, bar) in look.0.iter().enumerate() {
            if bar.found && bar.shown != bar.top {
                let seen = format!(
                    "{}{what} {} shown={} top={}",
                    self.label, self.names[s], bar.shown as u8, bar.top as u8
                );
                let list = if settled {
                    &mut self.settled
                } else {
                    &mut self.transient
                };
                if !list.contains(&seen) {
                    list.push(seen);
                }
            }
        }
    }

    /// A reading 300 ms after a change, kept for G9 as settled.
    fn settle(&mut self, what: &str) {
        thread::sleep(Duration::from_millis(300));
        let look = self.look();
        self.apart(&look, &format!(" {what}"), true);
    }

    fn readings(&self, look: &Look) -> String {
        (0..2)
            .map(|s| {
                let b = look.0[s];
                if b.found {
                    format!(
                        "{} shown={} top={}",
                        self.names[s], b.shown as u8, b.top as u8
                    )
                } else {
                    format!("{} missing", self.names[s])
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Prints `GATE <id> <screen> pass|fail|value <detail> | <readings>`.
    fn line(&mut self, id: &'static str, s: Option<usize>, outcome: Outcome, detail: String) {
        let look = self.look();
        self.apart(&look, &format!(" {id} line"), true);
        let word = match outcome {
            Outcome::Pass => "pass",
            Outcome::Fail => "fail",
            Outcome::Value => "value",
        };
        let screen = s.map_or("both", |s| self.names[s].as_str());
        println!(
            "GATE {id} {screen} {word} {detail} | {}",
            self.readings(&look)
        );
        self.outcomes.insert((id, s.unwrap_or(9)), outcome);
    }

    fn passed(&self, id: &'static str, s: usize) -> bool {
        self.outcomes.get(&(id, s)) == Some(&Outcome::Pass)
    }

    /// Polls every [`STEP`] until `limit` after `since`: the ms since `since` when `cond` held.
    fn within(
        &mut self,
        since: Instant,
        limit: Duration,
        cond: impl Fn(&Look) -> bool,
    ) -> Option<u128> {
        loop {
            let late = since.elapsed() >= limit;
            let look = self.look();
            if cond(&look) {
                return Some(since.elapsed().as_millis());
            }
            if late {
                return None;
            }
            thread::sleep(STEP);
        }
    }

    /// Polls for all of `period`: the first ms at which `cond` failed, if it did.
    fn breaks(&mut self, period: Duration, cond: impl Fn(&Look) -> bool) -> Option<u128> {
        let since = Instant::now();
        while since.elapsed() < period {
            let look = self.look();
            if !cond(&look) {
                return Some(since.elapsed().as_millis());
            }
            thread::sleep(STEP);
        }
        let look = self.look();
        self.apart(&look, " held", true);
        None
    }

    fn bar(&self, s: usize) -> Result<Taskbar, String> {
        taskbar_on(&self.screens[s].device)
            .ok_or_else(|| format!("no taskbar on {}", self.names[s]))
    }

    /// A helper in the renamed driver, activated by a click.
    fn helper(&self, title: &str, flags: &[&str]) -> TestWindow {
        TestWindow::open_helper(
            title,
            &Helper {
                exe: Some(&self.exe),
                flags,
                no_wait: true,
                ..Default::default()
            },
        )
    }

    /// Captioned, its visible frame on S's `rcMonitor`.
    fn full(&self, s: usize, title: &str) -> TestWindow {
        let frame = frame_arg(self.screens[s].monitor);
        self.helper(&format!("{title} {}", self.names[s]), &["--frame", &frame])
    }

    /// Borderless, its window rect on S's `rcMonitor`.
    fn borderless(&self, s: usize, title: &str) -> TestWindow {
        let frame = frame_arg(self.screens[s].monitor);
        self.helper(
            &format!("{title} {}", self.names[s]),
            &["--borderless", "--frame", &frame],
        )
    }

    /// Captioned, 640×420 inside S's work area.
    fn plain(&self, s: usize, title: &str) -> TestWindow {
        let work = self.screens[s].work;
        let rect = RECT {
            left: work.left + 160,
            top: work.top + 120,
            right: work.left + 800,
            bottom: work.top + 540,
        };
        self.helper(
            &format!("{title} {}", self.names[s]),
            &["--frame", &frame_arg(rect)],
        )
    }

    fn mark(&mut self, window: HWND, on: bool) -> Result<(), String> {
        let raw = window.0 as isize;
        self.marked.retain(|&m| m != raw);
        if on {
            self.marked.push(raw);
        }
        self.com.mark(window, on, false)
    }

    fn cloak(&mut self, window: HWND, hide: bool) -> Result<(), String> {
        let raw = window.0 as isize;
        self.cloaked.retain(|&c| c != raw);
        if hide {
            self.cloaked.push(raw);
        }
        self.com.cloak(window, hide)
    }

    /// Marks `window` and waits for S to lower: the set-up of most gates.
    fn marked_and_lowered(&mut self, s: usize, window: HWND) -> Result<u128, String> {
        let at = Instant::now();
        self.mark(window, true)?;
        let low = self.within(at, LIMIT, |l| l.lowered(s));
        self.settle("marked");
        low.ok_or_else(|| format!("set-up: {} not lowered 2 s after the mark", self.names[s]))
    }

    /// Runs `e2e --probe-taskbar <step> <hwnd>`: exit code, output, whether S lowered while it ran, when it ended.
    fn child(
        &mut self,
        step: &str,
        window: HWND,
        s: usize,
    ) -> Result<(Option<i32>, String, bool, Instant), String> {
        let exe = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
        let mut child = Command::new(&exe)
            .args([
                "--probe-taskbar",
                step,
                &format!("{:#x}", window.0 as usize),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start the child: {e}"))?;
        let started = Instant::now();
        let mut lowered = false;
        let code = loop {
            if let Some(status) = child.try_wait().map_err(|e| format!("child: {e}"))? {
                break status.code();
            }
            if started.elapsed() > Duration::from_secs(30) {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            lowered |= self.look().lowered(s);
            thread::sleep(STEP);
        };
        let ended = Instant::now();
        let mut out = String::new();
        if let Some(mut pipe) = child.stdout.take() {
            let _ = pipe.read_to_string(&mut out);
        }
        Ok((code, out.trim().to_owned(), lowered, ended))
    }

    fn g1(&mut self, s: usize) -> Result<(), String> {
        let o = 1 - s;
        let _fs = self.borderless(s, "e2e probe G1");
        let at = Instant::now();
        let low = self.within(at, LIMIT, |l| l.lowered(s));
        let other = self.look().shown(o);
        self.settle("borderless");
        let pass = low.is_some_and(|t| t <= 1000) && other;
        self.line(
            "G1",
            Some(s),
            judged(pass),
            format!(
                "borderless at rcMonitor: lowered={} other_shown={}",
                ms(low),
                other as u8
            ),
        );
        let _plain = self.plain(o, "e2e probe G1b");
        let broke = self.breaks(LIMIT, |l| l.lowered(s));
        self.line(
            "G1b",
            Some(s),
            judged(low.is_some() && broke.is_none()),
            format!(
                "a helper on the other screen took the foreground: S lowered {}",
                held(broke)
            ),
        );
        Ok(())
    }

    fn g2(&mut self, s: usize) -> Result<(), String> {
        let o = 1 - s;
        let fs = self.full(s, "e2e probe G2");
        let native = self.within(Instant::now(), Duration::from_secs(1), |l| l.lowered(s));
        let at = Instant::now();
        let marked = self.mark(fs.hwnd(), true);
        let low = self.within(at, LIMIT, |l| l.lowered(s));
        let other = self.look().shown(o);
        self.settle("marked");
        // Explorer's own reveal over a full-screen window, for M9-R3's edge.
        move_to(bottom_edge(&self.screens[s]));
        let edge = self.within(Instant::now(), Duration::from_secs(1), |l| l.shown(s));
        move_to(middle(self.screens[s].monitor));
        if edge.is_some() {
            self.within(Instant::now(), LIMIT, |l| l.lowered(s));
        }
        let at = Instant::now();
        let unmarked = self.mark(fs.hwnd(), false);
        let back = self.within(at, LIMIT, |l| l.shown(s));
        self.settle("unmarked");
        let pass = native.is_none()
            && marked.is_ok()
            && unmarked.is_ok()
            && low.is_some_and(|t| t <= 1000)
            && other
            && back.is_some_and(|t| t <= 1000);
        self.line(
            "G2",
            Some(s),
            judged(pass),
            format!(
                "captioned at rcMonitor: lowered_before_mark={} mark={:?} lowered={} other_shown={} edge_hover_reveals={} unmark={:?} shown={}",
                ms(native),
                marked,
                ms(low),
                other as u8,
                ms(edge),
                unmarked,
                ms(back)
            ),
        );

        self.marked_and_lowered(s, fs.hwnd())?;
        let again = self.mark(fs.hwnd(), true);
        let at = Instant::now();
        let once = self.mark(fs.hwnd(), false);
        let back = self.within(at, LIMIT, |l| l.shown(s));
        self.line(
            "G2e",
            Some(s),
            judged(again.is_ok() && once.is_ok() && back.is_some()),
            format!(
                "marked twice, unmarked once: mark={again:?} unmark={once:?} shown={}",
                ms(back)
            ),
        );

        self.marked_and_lowered(s, fs.hwnd())?;
        let _plain = self.plain(o, "e2e probe G2b");
        let broke = self.breaks(LIMIT, |l| l.lowered(s));
        self.line(
            "G2b",
            Some(s),
            judged(broke.is_none()),
            format!(
                "marked, a helper on the other screen took the foreground: S lowered {}",
                held(broke)
            ),
        );
        Ok(())
    }

    fn g2c(&mut self, s: usize) -> Result<(), String> {
        let o = 1 - s;
        let a = self.full(s, "e2e probe G2c");
        let b = self.full(o, "e2e probe G2c");
        let at = Instant::now();
        let first = self.mark(a.hwnd(), true);
        let second = self.mark(b.hwnd(), true);
        let both = self.within(at, LIMIT, |l| l.lowered(s) && l.lowered(o));
        self.settle("both marked");
        self.line(
            "G2c",
            Some(s),
            judged(first.is_ok() && second.is_ok() && both.is_some()),
            format!(
                "captioned on both screens, S marked first: marks {first:?} {second:?}, both lowered={}",
                ms(both)
            ),
        );
        Ok(())
    }

    fn g2d(&mut self, s: usize) -> Result<(), String> {
        let small = self.plain(s, "e2e probe G2d");
        let at = Instant::now();
        let marked = self.mark(small.hwnd(), true);
        let low = self.within(at, LIMIT, |l| l.lowered(s));
        self.line(
            "G2d",
            Some(s),
            Outcome::Value,
            format!(
                "640x420 marked: mark={marked:?} lowered={} (size-independent mark: {})",
                ms(low),
                if low.is_some() { "yes" } else { "no" }
            ),
        );
        Ok(())
    }

    fn g3(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G3");
        self.marked_and_lowered(s, fs.hwnd())?;
        let before = self.look().lowered(s);
        let at = Instant::now();
        let cloaked = self.cloak(fs.hwnd(), true);
        let back = self.within(at, LIMIT, |l| l.shown(s));
        self.settle("cloaked");
        let mut then = String::new();
        if back.is_none() {
            // A reading only, after the measurement: does activating another window on S show it.
            let _second = self.plain(s, "e2e probe G3 second");
            let shown = self.within(Instant::now(), LIMIT, |l| l.shown(s));
            then = format!("; then a second helper on S activated: shown={}", ms(shown));
        }
        let detail = format!(
            "marked one cloaked while in front (S lowered just before: {}): cloak={cloaked:?} shown={}{then}",
            before as u8,
            ms(back)
        );
        if before {
            let passed = cloaked.is_ok() && back.is_some_and(|t| t <= 1000);
            self.line("G3", Some(s), judged(passed), detail);
        } else {
            let why = format!("not measurable: S was not lowered before the cloak; {detail}");
            self.line("G3", Some(s), Outcome::Value, why);
        }
        let uncloaked = self.cloak(fs.hwnd(), false);
        fs.activate();
        let at = Instant::now();
        let low = self.within(at, LIMIT, |l| l.lowered(s));
        self.line(
            "G3b",
            Some(s),
            Outcome::Value,
            format!(
                "uncloaked ({uncloaked:?}) and activated, no new mark: lowered again={}",
                ms(low)
            ),
        );
        Ok(())
    }

    /// G4a/G4b (and G4c's same steps): raise, hold 3 s; lower, hold 3 s, click inside, hold 1 s.
    fn raise_then_lower(
        &mut self,
        s: usize,
        fs: &TestWindow,
    ) -> Result<[(bool, String); 2], String> {
        let bar = self.bar(s)?.hwnd;
        let at = Instant::now();
        let call = raise(bar);
        let up = self.within(at, LIMIT, |l| l.shown(s));
        let up_held = up.and_then(|_| self.breaks(Duration::from_secs(3), |l| l.shown(s)));
        // A reading only: whether the same raise without SWP_ASYNCWINDOWPOS takes.
        let mut sync = String::new();
        let mut sync_up = None;
        if up.is_none() {
            let at = Instant::now();
            let call = raise_with(bar, SET_WINDOW_POS_FLAGS(0));
            sync_up = self.within(at, LIMIT, |l| l.shown(s));
            let top = self.look().0[s].top;
            sync = format!(
                " (synchronous raise {call}: shown={} top={})",
                ms(sync_up),
                top as u8
            );
        }
        let raised = (
            up.is_some_and(|t| t <= 100) && up_held.is_none(),
            format!(
                "raised ({call}): shown={} for 3 s with no input: {}{sync}",
                ms(up),
                held(up_held)
            ),
        );
        if up.is_none() && sync_up.is_none() {
            let why = "lower not measured: the taskbar was never raised".to_owned();
            return Ok([raised, (false, why)]);
        }
        let via = if up.is_some() {
            ""
        } else {
            " (from the synchronous raise)"
        };
        let at = Instant::now();
        let call = lower(bar, fs.hwnd());
        let down = self.within(at, LIMIT, |l| l.lowered(s));
        let down_held = down.and_then(|_| self.breaks(Duration::from_secs(3), |l| l.lowered(s)));
        click_at(fs.client_middle());
        let clicked = down.and_then(|_| self.breaks(Duration::from_secs(1), |l| l.lowered(s)));
        let lowered = (
            down.is_some_and(|t| t <= 100) && down_held.is_none() && clicked.is_none(),
            format!(
                "lowered below it{via} ({call}): lowered={} for 3 s: {} after a click inside it: {}",
                ms(down),
                held(down_held),
                held(clicked)
            ),
        );
        Ok([raised, lowered])
    }

    fn g4(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G4");
        self.marked_and_lowered(s, fs.hwnd())?;
        let [(a, a_detail), (b, b_detail)] = self.raise_then_lower(s, &fs)?;
        self.line("G4a", Some(s), judged(a), format!("marked: {a_detail}"));
        self.line("G4b", Some(s), judged(b), format!("marked: {b_detail}"));

        let bar = self.bar(s)?;
        let (up, raised) = self.raise_any(s, bar.hwnd);
        if up.is_none() {
            self.line(
                "G4d",
                Some(s),
                Outcome::Value,
                format!("not measured: the taskbar could not be raised ({raised})"),
            );
        } else {
            let mut spot = None;
            for dx in [200, 260, 140, 320, 100, 380] {
                let point = POINT {
                    x: bar.rect.left + dx,
                    y: (bar.rect.top + bar.rect.bottom) / 2,
                };
                let (button, what) = self.com.element_at(point).unwrap_or_else(|e| (false, e));
                if !button {
                    spot = Some((point, what));
                    break;
                }
            }
            let (point, what) = spot.ok_or("no empty spot on the taskbar")?;
            click_at(point);
            thread::sleep(Duration::from_millis(300));
            let after_click = foreground_app();
            move_to(middle(self.screens[s].monitor));
            let at = Instant::now();
            let call = lower(bar.hwnd, fs.hwnd());
            let down = self.within(at, LIMIT, |l| l.lowered(s));
            let again = self.within(Instant::now(), Duration::from_secs(3), |l| l.shown(s));
            self.line(
                "G4d",
                Some(s),
                Outcome::Value,
                format!(
                    "{raised}; clicked empty taskbar at ({}, {}) [{what}], foreground then {after_click}; pointer to the middle, lowered ({call})={}; raised again by Explorer within 3 s: {}",
                    point.x,
                    point.y,
                    ms(down),
                    ms(again)
                ),
            );
        }

        Ok(())
    }

    /// G4e: the jump list and Start from S's taskbar, then whether Explorer's rule still lowers S.
    fn g4e(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G4");
        self.marked_and_lowered(s, fs.hwnd())?;
        let bar = self.bar(s)?;
        let (up, raised) = self.raise_any(s, bar.hwnd);
        let over = if up.is_some() {
            format!("over the marked window ({raised})")
        } else {
            self.mark(fs.hwnd(), false)?;
            let back = self.within(Instant::now(), LIMIT, |l| l.shown(s));
            format!(
                "not raisable over the marked window ({raised}); read on the normal taskbar, unmarked (shown {})",
                ms(back)
            )
        };
        let jump = self.open_from_taskbar(s, false)?;
        if up.is_some() {
            self.raise_any(s, bar.hwnd);
        }
        let start = self.open_from_taskbar(s, true)?;
        let mut after = self.borderless(s, "e2e probe G4e after");
        let still = self.within(Instant::now(), Duration::from_secs(2), |l| l.lowered(s));
        after.close();
        self.line(
            "G4e",
            Some(s),
            Outcome::Value,
            format!(
                "{over}; jump list: {jump}; Start: {start}; then a borderless window lowered S: {}",
                ms(still)
            ),
        );
        Ok(())
    }

    /// Raises S's taskbar by M9-R2's call, else synchronously: ms until shown, and how it went.
    fn raise_any(&mut self, s: usize, bar: HWND) -> (Option<u128>, String) {
        let at = Instant::now();
        let call = raise(bar);
        if let Some(t) = self.within(at, LIMIT, |l| l.shown(s)) {
            return (Some(t), format!("raise {call}: shown={t}ms"));
        }
        let at = Instant::now();
        let sync = raise_with(bar, SET_WINDOW_POS_FLAGS(0));
        let up = self.within(at, LIMIT, |l| l.shown(s));
        (
            up,
            format!(
                "raise {call}: shown=never; synchronous raise {sync}: shown={}",
                ms(up)
            ),
        )
    }

    /// G4e: opens the helper's jump list or Start from S's taskbar, says what took the foreground.
    fn open_from_taskbar(&mut self, s: usize, start: bool) -> Result<String, String> {
        let bar = self.bar(s)?;
        let shown_before = self.look().shown(s);
        let buttons = self.com.buttons(bar.hwnd)?;
        let stem = HELPER_EXE.trim_end_matches(".exe");
        let title = format!("e2e probe G4 {}", self.names[s]);
        let wanted = buttons.iter().find(|b| {
            if start {
                b.id == "StartButton" || b.name == "Start"
            } else {
                b.name.contains(&title) || b.name.contains(stem)
            }
        });
        let before = foreground();
        let how = match wanted {
            Some(b) if start => {
                click_at(middle(b.rect));
                format!("click on UIA button {:?}", b.name)
            }
            Some(b) => {
                right_click_at(middle(b.rect));
                format!("right-click on UIA button {:?}", b.name)
            }
            None if start => {
                chord(&[VK_LWIN]);
                "Win key (no Start button found by UIA)".to_owned()
            }
            None => {
                let names: Vec<&str> = buttons.iter().map(|b| b.name.as_str()).collect();
                return Ok(format!("no button for the helper; buttons {names:?}"));
            }
        };
        let changed = wait_until(Duration::from_secs(3), || foreground() != before);
        thread::sleep(Duration::from_millis(300));
        let app = foreground_app();
        let look = self.look();
        chord(&[VK_ESCAPE]);
        wait_until(Duration::from_secs(3), || !start_menu_open());
        thread::sleep(Duration::from_millis(300));
        move_to(middle(self.screens[s].monitor));
        Ok(format!(
            "taskbar shown={} then {how}: foreground {} {app}, taskbar shown={} top={}",
            shown_before as u8,
            if changed { "became" } else { "stayed" },
            look.0[s].shown as u8,
            look.0[s].top as u8
        ))
    }

    fn g4c(&mut self, s: usize) -> Result<(), String> {
        let fs = self.borderless(s, "e2e probe G4c");
        let low = self.within(Instant::now(), LIMIT, |l| l.lowered(s));
        if low.is_none() {
            return Err("set-up: the borderless helper did not lower S".to_owned());
        }
        let [(a, a_detail), (b, b_detail)] = self.raise_then_lower(s, &fs)?;
        self.line(
            "G4c",
            Some(s),
            judged(a && b),
            format!("borderless, no mark: {a_detail}; {b_detail}"),
        );
        Ok(())
    }

    fn g4f(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G4f");
        self.marked_and_lowered(s, fs.hwnd())?;
        let r = fs.rect();
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        let at = Instant::now();
        fs.place(r.left, r.top, width, height - 1);
        let unmarked = self.mark(fs.hwnd(), false);
        let up = self.within(at, LIMIT, |l| l.shown(s));
        self.settle("shrunk");
        let at = Instant::now();
        fs.place(r.left, r.top, width, height);
        let marked = self.mark(fs.hwnd(), true);
        let down = self.within(at, LIMIT, |l| l.lowered(s));
        self.shrink[s] = Some((up, down));
        self.line(
            "G4f",
            Some(s),
            Outcome::Value,
            format!(
                "bottom 1 px up + unmark ({unmarked:?}): shown={}; back + mark ({marked:?}): lowered={}",
                ms(up),
                ms(down)
            ),
        );
        Ok(())
    }

    fn g5(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G5");
        self.marked_and_lowered(s, fs.hwnd())?;
        let marked = notification_state();
        let at = Instant::now();
        self.mark(fs.hwnd(), false)?;
        let back = self.within(at, LIMIT, |l| l.shown(s));
        let unmarked = notification_state();
        self.line(
            "G5",
            Some(s),
            Outcome::Value,
            format!(
                "SHQueryUserNotificationState marked={marked} unmarked={unmarked} (shown again {})",
                ms(back)
            ),
        );
        Ok(())
    }

    /// Shows the overlay over S for 1 s; whether S stayed as `cond` says during it and 1 s after.
    fn under_overlay(
        &mut self,
        s: usize,
        cond: impl Fn(&Look) -> bool + Copy,
    ) -> Result<(u32, Option<u128>), String> {
        let (shown_rx, thread) = overlay(self.screens[s].monitor, Duration::from_secs(1));
        let ex = shown_rx
            .recv_timeout(TIMEOUT)
            .map_err(|e| format!("overlay: {e}"))??;
        let broke = self.breaks(Duration::from_secs(2), cond);
        let _ = thread.join();
        Ok((ex, broke))
    }

    fn g6(&mut self, s: usize) -> Result<(), String> {
        let mut fs = self.full(s, "e2e probe G6");
        self.marked_and_lowered(s, fs.hwnd())?;
        let (ex, over_full) = self.under_overlay(s, |l| l.lowered(s))?;
        self.mark(fs.hwnd(), false)?;
        fs.close();
        let _plain = self.plain(s, "e2e probe G6 plain");
        let back = self.within(Instant::now(), LIMIT, |l| l.shown(s));
        let (_, over_plain) = self.under_overlay(s, |l| l.shown(s))?;
        self.line(
            "G6",
            Some(s),
            judged(ex == 0x082800A8 && over_full.is_none() && back.is_some() && over_plain.is_none()),
            format!(
                "overlay ex-style {ex:#010x} over S for 1 s: marked full screen stayed lowered {}; plain window only (shown {}): stayed shown {}",
                held(over_full),
                ms(back),
                held(over_plain)
            ),
        );
        Ok(())
    }

    fn g7(&mut self, s: usize) -> Result<(), String> {
        let o = 1 - s;
        let mut fs = self.full(s, "e2e probe G7");
        self.marked.push(fs.hwnd().0 as isize);
        let (code, out, during, ended) = self.child("mark", fs.hwnd(), s)?;
        let low = self.within(ended, LIMIT, |l| l.lowered(s));
        let outlives = low.and_then(|_| self.breaks(LIMIT, |l| l.lowered(s)));
        self.line(
            "G7",
            Some(s),
            Outcome::Value,
            format!(
                "child mark: exit={code:?} {out:?}; lowered while it ran={}; lowered after it exited={}; still lowered 2 s later: {}",
                during as u8,
                ms(low),
                if low.is_some() { held(outlives) } else { "n/a".to_owned() }
            ),
        );

        let mut how = "the child's mark";
        if !self.look().lowered(s) {
            self.marked_and_lowered(s, fs.hwnd())?;
            how = "the driver's mark (the child's did not last)";
        }
        let (code, out, _, ended) = self.child("unmark", fs.hwnd(), s)?;
        let back = self.within(ended, LIMIT, |l| l.shown(s));
        self.line(
            "G7b",
            Some(s),
            judged(code == Some(0) && back.is_some_and(|t| t <= 1000)),
            format!(
                "a second child unmarked {how}: exit={code:?} {out:?}; shown={} after it exited",
                ms(back)
            ),
        );
        let _ = self.mark(fs.hwnd(), false);
        fs.close();

        let plain = self.plain(s, "e2e probe G7c");
        self.within(Instant::now(), LIMIT, |l| l.shown(s) && l.shown(o));
        let (code, out, during, _) = self.child("unmark", plain.hwnd(), s)?;
        let broke = self.breaks(LIMIT, |l| l.shown(s) && l.shown(o));
        self.line(
            "G7c",
            Some(s),
            judged(code == Some(0) && !during && broke.is_none()),
            format!(
                "child unmarked a never-marked window: exit={code:?} {out:?}; both stayed shown {}",
                held(if during { Some(0) } else { broke })
            ),
        );
        Ok(())
    }

    fn g10(&mut self, s: usize) -> Result<(), String> {
        let o = 1 - s;
        let fs = self.full(s, "e2e probe G10");
        let native = self.look().lowered(s);
        let bar = self.bar(s)?.hwnd;
        let at = Instant::now();
        let call = lower(bar, fs.hwnd());
        let down = self.within(at, LIMIT, |l| l.lowered(s));
        let kept = down.and_then(|_| self.breaks(Duration::from_secs(5), |l| l.lowered(s)));
        let _here = self.plain(s, "e2e probe G10 S");
        let raised_here = self.within(Instant::now(), LIMIT, |l| l.shown(s));
        let _there = self.plain(o, "e2e probe G10 other");
        let raised_there = self.within(Instant::now(), LIMIT, |l| l.shown(s));
        self.line(
            "G10",
            Some(s),
            judged(!native && down.is_some() && kept.is_none()),
            format!(
                "unmarked captioned in front (lowered before: {}), taskbar put below it ({call}): lowered={} for 5 s: {}; raised by Explorer after a helper on S: {}; then after one on the other screen: {}",
                native as u8,
                ms(down),
                if down.is_some() { held(kept) } else { "n/a".to_owned() },
                ms(raised_here),
                ms(raised_there)
            ),
        );
        Ok(())
    }

    fn g8(&mut self, s: usize) -> Result<(), String> {
        let fs = self.full(s, "e2e probe G8");
        self.marked_and_lowered(s, fs.hwnd())?;
        let first = restart_shell()?;
        let kept = self.within(Instant::now(), LIMIT, |l| l.lowered(s));
        note(format!(
            "G8/{}: restart 1: {first}; lowered with no new mark: {}",
            self.names[s],
            ms(kept)
        ));

        self.com.mark(fs.hwnd(), true, true)?;
        if self
            .within(Instant::now(), Duration::from_secs(5), |l| l.lowered(s))
            .is_none()
        {
            return Err("set-up: not lowered before the second restart".to_owned());
        }
        let old = shell_pid();
        let restarting = thread::spawn(|| restart_shell().map(|back| back.to_string()));
        let device = self.screens[s].device.clone();
        // Ticks count from the new taskbar's first showing: a created, not yet shown one proves nothing.
        let appeared = wait_until(Duration::from_secs(120), || {
            shell_pid().is_some_and(|pid| Some(pid) != old)
                && taskbar_on(&device).is_some_and(|t| shown(&t))
        });
        let mut ticks = Vec::new();
        let mut took = None;
        if appeared {
            let back = Instant::now();
            let mut tick = Duration::ZERO;
            while tick <= REMARK_FOR {
                let at = back + tick;
                thread::sleep(at.saturating_duration_since(Instant::now()));
                if self.look().lowered(s) {
                    let what = format!("+{}s lowered before marking (not counted)", tick.as_secs());
                    ticks.push(what);
                    break;
                }
                let marked = self.com.mark(fs.hwnd(), true, true);
                let low = self.within(at, REMARK_EVERY - STEP * 5, |l| l.lowered(s));
                ticks.push(format!(
                    "+{}s mark={} lowered={}",
                    tick.as_secs(),
                    if marked.is_ok() {
                        "ok".to_owned()
                    } else {
                        format!("{marked:?}")
                    },
                    ms(low)
                ));
                if low.is_some() {
                    took = Some(tick.as_secs());
                    break;
                }
                tick += REMARK_EVERY;
            }
        }
        let second = restarting
            .join()
            .map_err(|_| "the restart thread panicked".to_owned())
            .and_then(|r| r);
        self.remark[s] = Some(took);
        self.line(
            "G8",
            Some(s),
            Outcome::Value,
            format!(
                "restart 1 ({first}): lowered with no new mark={}; restart 2 ({}): new taskbar {}; re-marks: [{}]; first that took: {}",
                ms(kept),
                second.unwrap_or_else(|e| e),
                if appeared { "shown" } else { "not shown within 120 s" },
                ticks.join(", "),
                took.map_or_else(|| "none".to_owned(), |t| format!("+{t}s"))
            ),
        );
        Ok(())
    }

    fn g9(&mut self) {
        self.label = "G9".to_owned();
        let detail = format!(
            "settled disagreements {}: [{}]; while polling {}: [{}]",
            self.settled.len(),
            self.settled.join("; "),
            self.transient.len(),
            self.transient.join("; ")
        );
        self.line("G9", None, Outcome::Value, detail);
    }

    /// M9-R1 and M9-R2 on the gates' outcomes.
    fn verdict(&self) {
        let both = |id| self.passed(id, 0) && self.passed(id, 1);
        let hide = if both("G2") && both("G2c") {
            "H1"
        } else if both("G10") {
            "H2"
        } else {
            "H3"
        };
        let quick = |t: Option<u128>| t.is_some_and(|t| t <= 200);
        let v3 = self
            .shrink
            .iter()
            .all(|t| t.is_some_and(|(up, down)| quick(up) && quick(down)));
        let reveal = if both("G4a") && both("G4b") && both("G4c") {
            "V1"
        } else if v3 {
            "V3"
        } else {
            "none"
        };
        let per_screen = if both("G1b") && both("G2b") {
            "yes"
        } else {
            "no"
        };
        let remark = match self.remark {
            [Some(Some(a)), Some(Some(b))] => a.max(b).to_string(),
            _ => "none".to_owned(),
        };
        // Only a settled "hidden while topmost" says the pointer misreads; topmost=0 over a bare taskbar is still seen.
        let signal = if self.settled.iter().any(|e| e.ends_with("shown=0 top=1")) {
            "topmost"
        } else {
            "pointer"
        };
        println!(
            "VERDICT hide={hide} reveal={reveal} per_screen={per_screen} explorer_remark_s={remark} signal={signal}"
        );
    }
}

/// `hide-and-exit` ends itself with this code, as a crash would end it.
const HIDE_AND_EXIT_CODE: u32 = 7;
/// The module's re-marks after `TaskbarCreated`: `tray::RETRY_EVERY` × `tray::RETRIES`.
const REMARKS: Duration = Duration::from_secs(60);
/// The longest GL9 waits for Explorer to settle after its restart.
const SETTLE_LIMIT: Duration = Duration::from_secs(180);

/// The glue probe's steps, in the order they print (GL9 needs the module running, GL8 stops it).
const GLUE_STEPS: [&str; 9] = [
    "GL1", "GL2", "GL3", "GL4", "GL5", "GL6", "GL7", "GL9", "GL8",
];

/// Hands every message to `wingspan::taskbar::handle` first, as wingspan's own window does.
extern "system" fn host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if wingspan::taskbar::handle(hwnd, msg, wparam) {
        return LRESULT(0);
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Top-level and never shown, as wingspan's window is, so `TaskbarCreated` reaches it.
fn make_host() -> Result<HWND, String> {
    // SAFETY: a window of the calling thread; static class name; `host_proc` matches WNDPROC.
    unsafe {
        let instance = GetModuleHandleW(None).map_err(|e| format!("module: {e}"))?;
        let class = w!("e2e-glue-host");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("e2e glue host"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            None,
            instance,
            None,
        )
        .map_err(|e| format!("host window: {e}"))
    }
}

/// Pumps (the module's timers run) until `cond` holds: the ms since `since`, or `None` after `limit`.
fn pumped_within(since: Instant, limit: Duration, mut cond: impl FnMut() -> bool) -> Option<u128> {
    loop {
        let late = since.elapsed() >= limit;
        pump_waiting();
        if cond() {
            return Some(since.elapsed().as_millis());
        }
        if late {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Pumps for all of `period`: the first ms at which `cond` failed, if it did.
fn pumped_breaks(period: Duration, mut cond: impl FnMut() -> bool) -> Option<u128> {
    let since = Instant::now();
    while since.elapsed() < period {
        pump_waiting();
        if !cond() {
            return Some(since.elapsed().as_millis());
        }
        thread::sleep(Duration::from_millis(5));
    }
    None
}

fn pump_for(period: Duration) {
    let _ = pumped_breaks(period, || true);
}

fn bar_lowered(device: &str) -> bool {
    taskbar_on(device).is_some_and(|t| !shown(&t))
}

fn bar_shown(device: &str) -> bool {
    taskbar_on(device).is_some_and(|t| shown(&t))
}

fn journal() -> Vec<Marked> {
    std::fs::read_to_string(wingspan::taskbar::journal_path())
        .map(|text| parse_journal(&text))
        .unwrap_or_default()
}

fn raw(w: &TestWindow) -> isize {
    w.hwnd().0 as isize
}

fn marked_of(w: &TestWindow) -> Marked {
    Marked {
        hwnd: raw(w),
        pid: window_pid(w.hwnd()),
        non_rude: 0,
    }
}

fn cursor() -> POINT {
    let mut point = POINT::default();
    // SAFETY: plain query into a POINT that outlives it.
    let _ = unsafe { GetCursorPos(&mut point) };
    point
}

/// Each edge within 1 px.
fn same_frame(a: RECT, b: RECT) -> bool {
    [
        (a.left, b.left),
        (a.top, b.top),
        (a.right, b.right),
        (a.bottom, b.bottom),
    ]
    .iter()
    .all(|(x, y)| (x - y).abs() <= 1)
}

/// `hide-and-exit <hwnd> <device>`: hides through the module, waits for the line and the lowering, then dies.
fn hide_and_exit(hwnd: Option<&String>, device: Option<&String>) -> i32 {
    let (Some(raw), Some(device)) = (hwnd.map(String::as_str).and_then(parse_handle), device)
    else {
        println!("e2e --probe-taskbar: hide-and-exit needs a window handle and a device name");
        return 1;
    };
    // The driver's log, in the driver's folder (its `TEMP` comes with this process).
    wingspan::log::init_appending();
    let host = match make_host() {
        Ok(host) => host,
        Err(e) => {
            println!("child: {e}");
            return 1;
        }
    };
    wingspan::taskbar::start(host);
    wingspan::taskbar::set_fullscreen(&ScreenId(device.clone()), Some(raw));
    let written = || journal().iter().any(|m| m.hwnd == raw);
    let done = pumped_within(Instant::now(), Duration::from_secs(30), || {
        written() && bar_lowered(device)
    });
    if done.is_none() {
        println!(
            "child: after 30 s: journal line {}, {device} lowered {}",
            written(),
            bar_lowered(device)
        );
        return 1;
    }
    println!("child: {raw:#x} marked on {device} and journaled; ending itself");
    // SAFETY: ends this process at once, as a crash would; nothing runs after it.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), HIDE_AND_EXIT_CODE) };
    1
}

/// `e2e --probe-taskbar glue`: `wingspan::taskbar` in this process, on this one thread, against Explorer.
fn glue() -> i32 {
    if let Err(e) = empty_scratch() {
        println!("e2e: {e}");
        return 1;
    }
    let exe = renamed_driver(HELPER_EXE);
    let folder = crate::driver::scratch().join("glue");
    let (local, temp) = (folder.join("local"), folder.join("temp"));
    for dir in [&local, &temp] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            println!("e2e: create {}: {e}", dir.display());
            return 1;
        }
    }
    let old_temp = std::env::var_os("TEMP");
    // SAFETY: no other thread runs yet; children inherit `LOCALAPPDATA` (the journal's home).
    unsafe {
        std::env::set_var("LOCALAPPDATA", &local);
        std::env::set_var("TEMP", &temp);
    }
    wingspan::log::init();
    // SAFETY: as above; the log file is open, and the driver's own folders stay where they were.
    unsafe {
        match &old_temp {
            Some(old) => std::env::set_var("TEMP", old),
            None => std::env::remove_var("TEMP"),
        }
    }
    // After the log's own panic hook.
    record_panics();
    if let Err(e) = guarded(|| {
        on_fresh_thread(|| {
            reset();
        });
        Ok(())
    }) {
        println!("glue: reset: {e}");
    }
    let mut g = match Glue::set_up(exe, temp) {
        Ok(g) => g,
        Err(e) => {
            for id in GLUE_STEPS {
                println!("FAIL {id}: set-up: {e}");
            }
            return GLUE_STEPS.len() as i32;
        }
    };
    let failures = g.run();
    g.clean_up();
    println!(
        "glue: {} passed, {failures} failed",
        GLUE_STEPS.len() as i32 - failures
    );
    failures
}

/// The glue probe's state.
struct Glue {
    /// Primary first, then the screen left of it.
    screens: [Screen; 2],
    ids: [ScreenId; 2],
    names: [String; 2],
    exe: PathBuf,
    /// The driver's own marks (GL7's C), not the module's.
    com: Com,
    driver_marked: Vec<isize>,
    /// The folder `wingspan.log` is in.
    temp: PathBuf,
    failures: i32,
    /// Steps that printed their line.
    judged: Vec<String>,
}

impl Glue {
    fn set_up(exe: PathBuf, temp: PathBuf) -> Result<Glue, String> {
        let main = primary().ok_or("no primary screen")?;
        let side = left().ok_or("no screen holds (-512, 384)")?;
        for s in [&main, &side] {
            if !wait_until(TIMEOUT, || bar_shown(&s.device)) {
                return Err(format!("{}'s taskbar is not shown", s.device));
            }
        }
        let mut data = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `data` is sized and outlives the call; ABM_GETSTATE only reads.
        let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
        if state & ABS_AUTOHIDE != 0 {
            return Err(format!("the taskbar auto-hides (state {state:#x})"));
        }
        let host = make_host()?;
        wingspan::taskbar::start(host);
        wingspan::taskbar::recover();
        Ok(Glue {
            ids: [ScreenId(main.device.clone()), ScreenId(side.device.clone())],
            names: [short(&main.device), short(&side.device)],
            screens: [main, side],
            exe,
            com: Com::start(),
            driver_marked: Vec::new(),
            temp,
            failures: 0,
            judged: Vec::new(),
        })
    }

    fn lowered(&self, s: usize) -> bool {
        bar_lowered(&self.screens[s].device)
    }

    fn shown(&self, s: usize) -> bool {
        bar_shown(&self.screens[s].device)
    }

    fn hide(&self, s: usize, w: Option<&TestWindow>) {
        wingspan::taskbar::set_fullscreen(&self.ids[s], w.map(raw));
    }

    /// Captioned, its visible frame on S's `rcMonitor` (as M8 places a full-screen window).
    fn full(&self, s: usize, title: &str) -> TestWindow {
        let frame = frame_arg(self.screens[s].monitor);
        self.helper(&format!("{title} {}", self.names[s]), &["--frame", &frame])
    }

    fn helper(&self, title: &str, flags: &[&str]) -> TestWindow {
        TestWindow::open_helper(
            title,
            &Helper {
                exe: Some(&self.exe),
                flags,
                no_wait: true,
                ..Default::default()
            },
        )
    }

    fn log_messages(&self) -> Vec<String> {
        std::fs::read_to_string(wingspan::log::path_in(&self.temp))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let line = line.trim_start();
                line.split_once(' ').map_or(line, |(_, msg)| msg).to_owned()
            })
            .collect()
    }

    fn recovered_lines(&self) -> Vec<String> {
        self.log_messages()
            .into_iter()
            .filter(|m| m.starts_with("taskbar: recovered"))
            .collect()
    }

    fn logged(&self, start: &str) -> usize {
        self.log_messages()
            .iter()
            .filter(|m| m.starts_with(start))
            .count()
    }

    /// Prints `PASS <id>` and a note, or `FAIL <id>: <reason>`.
    fn step(&mut self, id: &str, f: impl FnOnce(&mut Glue) -> Result<String, String>) {
        self.judged.push(id.to_owned());
        let mut detail = String::new();
        let outcome = guarded(|| {
            detail = f(self)?;
            Ok(())
        });
        match outcome {
            Ok(()) => {
                println!("PASS {id}");
                note(format!("{id}: {detail}"));
            }
            Err(e) => {
                println!("FAIL {id}: {e}");
                self.failures += 1;
            }
        }
    }

    fn run(&mut self) -> i32 {
        let opened = guarded(|| {
            let a = self.full(0, "e2e glue A");
            let b = self.full(1, "e2e glue B");
            self.steps(&a, &b);
            Ok(())
        });
        if let Err(e) = opened {
            for id in GLUE_STEPS
                .iter()
                .filter(|id| !self.judged.iter().any(|j| j == *id))
            {
                println!("FAIL {id}: not reached: {e}");
                self.failures += 1;
            }
        }
        self.failures
    }

    fn steps(&mut self, a: &TestWindow, b: &TestWindow) {
        self.step("GL1", |g| g.gl1(a));
        self.step("GL2", |g| g.gl2(a, b));
        self.step("GL3", |g| g.reveal(0, a));
        self.step("GL4", |g| g.reveal(1, b));
        self.step("GL5", |g| g.gl5());
        self.step("GL6", |g| g.gl6(b));
        self.step("GL7", |g| g.gl7());
        self.step("GL9", |g| g.gl9(a));
        self.step("GL8", |g| g.gl8(b));
    }

    fn gl1(&mut self, a: &TestWindow) -> Result<String, String> {
        let at = Instant::now();
        self.hide(0, Some(a));
        let low = pumped_within(at, TIMEOUT, || self.lowered(0));
        let other = self.shown(1);
        let lines = journal();
        let want = vec![marked_of(a)];
        ensure!(
            low.is_some(),
            "{}'s taskbar not lowered within {TIMEOUT:?}",
            self.names[0]
        );
        ensure!(other, "{}'s taskbar is not shown", self.names[1]);
        ensure!(lines == want, "journal {lines:?}, want {want:?}");
        Ok(format!(
            "lowered={} other shown, journal {lines:?}",
            ms(low)
        ))
    }

    fn gl2(&mut self, a: &TestWindow, b: &TestWindow) -> Result<String, String> {
        let at = Instant::now();
        self.hide(1, Some(b));
        let low = pumped_within(at, TIMEOUT, || self.lowered(1));
        let both = self.lowered(0) && self.lowered(1);
        let lines = journal();
        let want = vec![marked_of(a), marked_of(b)];
        ensure!(
            low.is_some() && both,
            "lowered: {} {}, {} {} (within {TIMEOUT:?})",
            self.names[0],
            self.lowered(0),
            self.names[1],
            self.lowered(1)
        );
        ensure!(lines == want, "journal {lines:?}, want {want:?}");
        Ok(format!(
            "lowered={} both lowered, journal {lines:?}",
            ms(low)
        ))
    }

    /// GL3/GL4: dwell on the bottom row shows S's taskbar; leaving lowers it; the window keeps its frame.
    fn reveal(&mut self, s: usize, w: &TestWindow) -> Result<String, String> {
        ensure!(self.lowered(s), "set-up: {} not lowered", self.names[s]);
        let frame = w.frame();
        let device = &self.screens[s].device;
        let (shows, overs) = (
            self.logged(&format!("taskbar: reveal screen={device}")),
            self.logged(&format!("taskbar: reveal over screen={device}")),
        );
        let edge = bottom_edge(&self.screens[s]);
        let at = Instant::now();
        move_to(edge);
        let early = pumped_within(at, Duration::from_millis(300), || self.shown(s));
        let pointer = cursor();
        let m = self.screens[s].monitor;
        ensure!(
            pointer.y == m.bottom - 1 && pointer.x >= m.left && pointer.x < m.right,
            "the pointer is at ({}, {}), not on {}'s bottom row (aimed at ({}, {}))",
            pointer.x,
            pointer.y,
            self.names[s],
            edge.x,
            edge.y
        );
        ensure!(
            early.is_none(),
            "shown {} after the pointer reached the bottom row, before the dwell",
            ms(early)
        );
        let up = pumped_within(at, DWELL + Duration::from_millis(500), || self.shown(s));
        ensure!(
            up.is_some(),
            "not shown {} ms after the pointer reached the bottom row",
            (DWELL + Duration::from_millis(500)).as_millis()
        );
        let away = Instant::now();
        move_to(middle(self.screens[s].monitor));
        let limit = HIDE_AFTER + Duration::from_millis(500);
        let down = pumped_within(away, limit, || self.lowered(s));
        ensure!(
            down.is_some(),
            "not lowered {} ms after the pointer left",
            limit.as_millis()
        );
        let after = w.frame();
        ensure!(
            same_frame(frame, after),
            "the window's frame changed: {frame:?} then {after:?}"
        );
        let (shows, overs) = (
            self.logged(&format!("taskbar: reveal screen={device}")) - shows,
            self.logged(&format!("taskbar: reveal over screen={device}")) - overs,
        );
        ensure!(
            shows == 1 && overs == 1,
            "logged reveal {shows} and reveal over {overs} times, want once each"
        );
        Ok(format!(
            "not shown by 300 ms; shown={} after the pointer reached the bottom row; lowered={} after it left; frame held {frame:?}",
            ms(up),
            ms(down)
        ))
    }

    fn gl5(&mut self) -> Result<String, String> {
        ensure!(self.lowered(0), "set-up: {} not lowered", self.names[0]);
        move_to(bottom_edge(&self.screens[0]));
        pump_for(Duration::from_millis(100));
        move_to(middle(self.screens[0].monitor));
        let broke = pumped_breaks(Duration::from_secs(1), || self.lowered(0));
        ensure!(
            broke.is_none(),
            "a 100 ms touch of the bottom row: not lowered at {}",
            ms(broke)
        );
        Ok("a 100 ms touch of the bottom row: lowered held for 1 s".to_owned())
    }

    fn gl6(&mut self, b: &TestWindow) -> Result<String, String> {
        let at = Instant::now();
        self.hide(0, None);
        let back = pumped_within(at, TIMEOUT, || self.shown(0));
        let want = vec![marked_of(b)];
        // The worker rewrites the journal just after the unmark.
        let rewritten = pumped_within(at, TIMEOUT, || journal() == want);
        let lines = journal();
        ensure!(
            back.is_some(),
            "{}'s taskbar not shown within {TIMEOUT:?}",
            self.names[0]
        );
        ensure!(
            self.lowered(1),
            "{}'s taskbar is no longer lowered",
            self.names[1]
        );
        ensure!(
            rewritten.is_some(),
            "journal {lines:?} {TIMEOUT:?} after, want {want:?}"
        );
        Ok(format!(
            "shown={}, journal {lines:?} after {}",
            ms(back),
            ms(rewritten)
        ))
    }

    /// A crash's leftover is undone, a stale line and a reused handle (wrong pid) are left alone.
    fn gl7(&mut self) -> Result<String, String> {
        let path = wingspan::taskbar::journal_path();
        let at = Instant::now();
        self.hide(1, None);
        let back = pumped_within(at, TIMEOUT, || self.shown(1) && !path.exists());
        ensure!(
            back.is_some() && !path.exists(),
            "set-up: {} shown {}, journal still there {}",
            self.names[1],
            self.shown(1),
            path.exists()
        );

        let mut d = self.full(0, "e2e glue D");
        let stale = marked_of(&d);
        d.close();
        let c = self.full(1, "e2e glue C");
        self.driver_marked.push(raw(&c));
        self.com.mark(c.hwnd(), true, false)?;
        let at = Instant::now();
        ensure!(
            pumped_within(at, TIMEOUT, || self.lowered(1)).is_some(),
            "set-up: the driver's mark of C did not lower {}",
            self.names[1]
        );
        let reused = Marked {
            pid: marked_of(&c).pid + 1,
            ..marked_of(&c)
        };
        let text = format!("{}\n{}\n", journal_line(stale), journal_line(reused));
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("journal folder: {e}"))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("write the stale lines: {e}"))?;

        let e = self.full(0, "e2e glue E");
        let (code, out) = self.hide_in_child(&e)?;
        let lines = journal();
        ensure!(
            code == Some(HIDE_AND_EXIT_CODE as i32),
            "the child ended with {code:?}, want {HIDE_AND_EXIT_CODE}: {out:?}"
        );
        ensure!(
            lines == vec![stale, reused, marked_of(&e)],
            "set-up: journal after the child {lines:?}"
        );
        ensure!(
            self.lowered(0),
            "set-up: {} not lowered after the child died",
            self.names[0]
        );

        let recovered = self.recovered_lines().len();
        let at = Instant::now();
        wingspan::taskbar::recover();
        let up = pumped_within(at, TIMEOUT, || self.shown(0));
        ensure!(
            up.is_some(),
            "{} not shown within {TIMEOUT:?} after recover()",
            self.names[0]
        );
        let broke = pumped_breaks(OBSERVE, || self.lowered(1));
        ensure!(
            broke.is_none(),
            "{} not lowered at {} after recover(): the wrong-pid line touched C",
            self.names[1],
            ms(broke)
        );
        ensure!(!path.exists(), "the journal is still there after recover()");
        let said = self
            .recovered_lines()
            .get(recovered..)
            .unwrap_or_default()
            .to_vec();
        ensure!(
            said == ["taskbar: recovered n=1"],
            "recover() logged {said:?}, want one `taskbar: recovered n=1`"
        );
        let known = [
            "taskbar: hide ",
            "taskbar: back ",
            "taskbar: reveal ",
            "taskbar: recovered n=",
        ];
        let odd: Vec<String> = self
            .log_messages()
            .into_iter()
            .filter(|m| !known.iter().any(|k| m.starts_with(k)))
            .collect();
        ensure!(odd.is_empty(), "the log has other lines: {odd:?}");

        self.com.mark(c.hwnd(), false, false)?;
        self.driver_marked.retain(|&m| m != raw(&c));
        let at = Instant::now();
        let free = pumped_within(at, TIMEOUT, || self.shown(1));
        ensure!(
            free.is_some(),
            "{} not shown after the driver unmarked C",
            self.names[1]
        );
        Ok(format!(
            "child: exit {code:?} {out:?}; after recover(): {} shown={}, {} lowered held {} ms (wrong pid left alone), journal gone, `recovered n=1`, no other log lines; C unmarked: shown={}",
            self.names[0],
            ms(up),
            self.names[1],
            OBSERVE.as_millis(),
            ms(free)
        ))
    }

    /// Runs `hide-and-exit` for `w` on the primary: its exit code and output.
    fn hide_in_child(&mut self, w: &TestWindow) -> Result<(Option<i32>, String), String> {
        let exe = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
        let mut child = Command::new(&exe)
            .args([
                "--probe-taskbar",
                "hide-and-exit",
                &format!("{:#x}", raw(w)),
                &self.screens[0].device,
            ])
            .env("TEMP", &self.temp)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start the child: {e}"))?;
        let started = Instant::now();
        let code = loop {
            if let Some(status) = child.try_wait().map_err(|e| format!("child: {e}"))? {
                break status.code();
            }
            if started.elapsed() > Duration::from_secs(60) {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            pump_for(Duration::from_millis(20));
        };
        let mut out = String::new();
        if let Some(mut pipe) = child.stdout.take() {
            let _ = pipe.read_to_string(&mut out);
        }
        Ok((code, out.trim().to_owned()))
    }

    /// An Explorer restart: the module marks again on `TaskbarCreated` and its retry ticks.
    fn gl9(&mut self, a: &TestWindow) -> Result<String, String> {
        let at = Instant::now();
        self.hide(0, Some(a));
        ensure!(
            pumped_within(at, TIMEOUT, || self.lowered(0)).is_some(),
            "set-up: {} not lowered",
            self.names[0]
        );
        let line = "taskbar: marked again after Explorer restarted";
        let before = self.logged(line);
        let old = shell_pid();
        let restarting = thread::spawn(|| restart_shell().map(|back| back.to_string()));
        let device = self.screens[0].device.clone();
        let mut created = None;
        let seen = |created: &mut Option<Instant>| {
            if created.is_none() && self.logged(line) > before {
                *created = Some(Instant::now());
            }
        };
        let appeared = pumped_within(Instant::now(), Duration::from_secs(120), || {
            seen(&mut created);
            shell_pid().is_some_and(|pid| Some(pid) != old) && taskbar_on(&device).is_some()
        });
        let new_bar = Instant::now();
        // `marked again` is when the module's 60 s of re-marks start; waited for till 60 s after Explorer settles.
        let mut settled_at: Option<Instant> = None;
        while appeared.is_some() && created.is_none() {
            pump_for(Duration::from_millis(50));
            seen(&mut created);
            if settled_at.is_none()
                && (restarting.is_finished() || new_bar.elapsed() > SETTLE_LIMIT)
            {
                settled_at = Some(Instant::now());
            }
            if settled_at.is_some_and(|t| t.elapsed() >= REMARKS) {
                break;
            }
        }
        // Lowered for good within 60 s of that line (a starting shell can leave its taskbar under A).
        let mut low = None;
        while let Some(c) = created.filter(|c| low.is_none() && c.elapsed() < REMARKS) {
            let Some(t) = pumped_within(c, REMARKS, || self.lowered(0)) else {
                break;
            };
            if pumped_breaks(OBSERVE, || self.lowered(0)).is_none() {
                low = Some(t);
            }
        }
        let until = new_bar + SETTLE_LIMIT;
        while !restarting.is_finished() && Instant::now() < until {
            pump_for(Duration::from_millis(50));
        }
        let settled = if restarting.is_finished() {
            restarting
                .join()
                .map_err(|_| "the restart thread panicked".to_owned())
                .and_then(|r| r)
                .unwrap_or_else(|e| e)
        } else {
            format!(
                "the restart did not settle within {} s",
                SETTLE_LIMIT.as_secs()
            )
        };
        let after_settling = pumped_breaks(OBSERVE, || self.lowered(0));
        let again = self.logged(line) - before;
        let line_at = created.map(|c| c.saturating_duration_since(new_bar).as_millis());
        ensure!(
            appeared.is_some(),
            "no new taskbar on {} within 120 s ({settled})",
            self.names[0]
        );
        ensure!(
            created.is_some(),
            "`{line}` not logged by 60 s after Explorer settled ({settled})",
        );
        ensure!(
            low.is_some(),
            "{} not lowered (for {} ms) within 60 s of `{line}`, which came {} after the new taskbar ({settled})",
            self.names[0],
            OBSERVE.as_millis(),
            ms(line_at)
        );
        ensure!(
            after_settling.is_none(),
            "{} not lowered at {} after Explorer settled ({settled})",
            self.names[0],
            ms(after_settling)
        );
        ensure!(again == 1, "`{line}` logged {again} times, want once");
        Ok(format!(
            "{settled}; new taskbar after {}; `marked again` {} after it; lowered again {} after that (held {} ms, and again once settled); logged once",
            ms(appeared),
            ms(line_at),
            ms(low),
            OBSERVE.as_millis()
        ))
    }

    fn gl8(&mut self, b: &TestWindow) -> Result<String, String> {
        let at = Instant::now();
        self.hide(1, Some(b));
        ensure!(
            pumped_within(at, Duration::from_secs(30), || self.lowered(1)).is_some(),
            "set-up: {} not lowered within 30 s",
            self.names[1]
        );
        let path = wingspan::taskbar::journal_path();
        let at = Instant::now();
        wingspan::taskbar::stop();
        let took = at.elapsed().as_millis();
        let back = pumped_within(at, TIMEOUT, || {
            self.shown(0) && self.shown(1) && !path.exists()
        });
        ensure!(
            back.is_some(),
            "after stop(): {} shown {}, {} shown {}, journal there {}",
            self.names[0],
            self.shown(0),
            self.names[1],
            self.shown(1),
            path.exists()
        );
        Ok(format!(
            "stop() took {took} ms; both shown and the journal gone {} after it began",
            ms(back)
        ))
    }

    /// Stops the module, takes back the driver's marks, closes every helper, both taskbars topmost.
    fn clean_up(&mut self) {
        wingspan::taskbar::stop();
        for raw in std::mem::take(&mut self.driver_marked) {
            let _ = self.com.mark(HWND(raw as *mut c_void), false, false);
        }
        if let Err(e) = guarded(|| {
            on_fresh_thread(|| {
                reset();
            });
            Ok(())
        }) {
            note(format!("glue: clean-up: {e}"));
        }
        let devices = [
            self.screens[0].device.clone(),
            self.screens[1].device.clone(),
        ];
        if !wait_until(Duration::from_secs(90), || {
            devices.iter().all(|d| taskbar_on(d).is_some())
        }) {
            note("glue: clean-up: a taskbar is missing");
        }
        let normal = || {
            devices
                .iter()
                .all(|d| taskbar_on(d).is_some_and(|t| shown(&t) && topmost(&t)))
        };
        if !wait_until(Duration::from_secs(5), normal) {
            for d in &devices {
                if let Some(t) = taskbar_on(d).filter(|t| !topmost(t)) {
                    note(format!(
                        "glue: clean-up: raised {d}'s taskbar back to topmost ({})",
                        raise(t.hwnd)
                    ));
                }
            }
            if !wait_until(Duration::from_secs(3), normal) {
                note("glue: clean-up: taskbars not back to normal");
            }
        }
        move_to(middle(self.screens[0].monitor));
    }
}
