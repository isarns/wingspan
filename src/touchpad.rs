//! The touchpad's swipes with three or four fingers: raw input parsed, a swipe recognised, what it asks for.

use crate::expose::Mode;
use crate::triggers::Chord;

/// HID usages of a precision touchpad's input report.
const DIGITIZER: u16 = 0x0D;
const GENERIC: u16 = 0x01;
const X: u16 = 0x30;
const Y: u16 = 0x31;
const TIP: u16 = 0x42;
const CONFIDENCE: u16 = 0x47;
const CONTACT_ID: u16 = 0x51;
const CONTACT_COUNT: u16 = 0x54;

/// How far the fingers go for a swipe, in mm.
const TRAVEL_MM: f32 = 15.0;

/// How much longer that way is than across it.
const STRAIGHT: f32 = 1.5;

/// No frame for this long: a new touch, as the one that lifted the fingers may be lost.
const SILENCE_MS: u32 = 500;

/// A pad whose report gives no size counts as this wide and high, in mm.
const USUAL_MM: (f32, f32) = (100.0, 60.0);

/// Under `HKEY_CURRENT_USER`: what Windows does with the swipes; only read, never written.
pub const SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad";

/// `…SlideEnabled` when each direction has a setting of its own.
const CUSTOM: u32 = 0xFFFF;

/// What the fingers did; its value is `WM_SWIPE`'s `wParam`.
#[repr(usize)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Left = 1,
    Right = 2,
    Up = 3,
    Down = 4,
}

impl Way {
    pub fn from_wparam(value: usize) -> Option<Way> {
        [Way::Left, Way::Right, Way::Up, Way::Down]
            .into_iter()
            .find(|way| *way as usize == value)
    }

    /// As the settings and the log name it.
    pub fn word(self) -> &'static str {
        match self {
            Way::Left => "Left",
            Way::Right => "Right",
            Way::Up => "Up",
            Way::Down => "Down",
        }
    }
}

/// As on a Mac: the spaces follow the fingers; up opens Mission Control, down App Exposé, and the way back closes them.
pub fn asks(way: Way, open: Option<Mode>) -> Option<Chord> {
    match (way, open) {
        (Way::Left, _) => Some(Chord::SpaceRight),
        (Way::Right, _) => Some(Chord::SpaceLeft),
        (Way::Up, None) | (Way::Down, Some(Mode::Mission)) => Some(Chord::Mission),
        (Way::Down, None) | (Way::Up, Some(Mode::AppWindows)) => Some(Chord::AppWindows),
        (Way::Up, Some(Mode::Mission)) | (Way::Down, Some(Mode::AppWindows)) => None,
    }
}

/// Windows has this swipe set to "Nothing"; a missing value is its default, which does something. `read` gives a value under [`SETTINGS_KEY`].
pub fn is_free(fingers: usize, way: Way, read: impl Fn(&str) -> Option<u32>) -> bool {
    let name = match fingers {
        3 => "ThreeFinger",
        4 => "FourFinger",
        _ => return false,
    };
    match read(&format!("{name}SlideEnabled")) {
        Some(CUSTOM) => read(&format!("{name}{}", way.word())) == Some(0),
        all => all == Some(0),
    }
}

/// One value a report holds, from `HIDP_VALUE_CAPS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Value {
    pub page: u16,
    pub usage: u16,
    /// Its link collection: one per finger.
    pub link: u16,
    pub logical: (i32, i32),
    pub physical: (i32, i32),
    pub unit: u32,
    pub exponent: u32,
}

impl Value {
    fn is(&self, page: u16, usage: u16) -> bool {
        (self.page, self.usage) == (page, usage)
    }

    /// Millimetres per step; `usual` is the whole range's length if the report gives none that can be.
    fn step(&self, usual: f32) -> Option<f32> {
        let range = |(low, high): (i32, i32)| (f64::from(high) - f64::from(low)) as f32;
        let steps = range(self.logical);
        if steps <= 0.0 {
            return None;
        }
        // Four bits with a sign.
        let exponent = match (self.exponent & 0xF) as i32 {
            e @ 0..=7 => e,
            e => e - 16,
        };
        let unit = match self.unit {
            0x11 => 10.0,
            0x13 => 25.4,
            _ => 0.0,
        };
        let length = range(self.physical) * unit * 10f32.powi(exponent);
        let sane = (20.0..=300.0).contains(&length);
        Some(if sane { length } else { usual } / steps)
    }
}

/// Where a finger's values are in a report.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slot {
    link: u16,
    x: f32,
    y: f32,
}

/// How to read one touchpad's reports.
#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    slots: Vec<Slot>,
    count: u16,
}

/// One finger in one frame, in mm from the pad's top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Finger {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    /// Touches, and the pad does not take it for a palm.
    pub down: bool,
}

impl Pad {
    /// `None` without a contact count or a finger's id and place.
    pub fn new(values: &[Value]) -> Option<Pad> {
        let count = values.iter().find(|v| v.is(DIGITIZER, CONTACT_COUNT))?.link;
        let mut slots: Vec<Slot> = values
            .iter()
            .filter(|v| v.is(DIGITIZER, CONTACT_ID))
            .filter_map(|id| {
                let step = |usage, usual| {
                    let of = |v: &&Value| v.link == id.link && v.is(GENERIC, usage);
                    values.iter().find(of)?.step(usual)
                };
                Some(Slot {
                    link: id.link,
                    x: step(X, USUAL_MM.0)?,
                    y: step(Y, USUAL_MM.1)?,
                })
            })
            .collect();
        slots.sort_by_key(|slot| slot.link);
        (!slots.is_empty()).then_some(Pad { slots, count })
    }

    pub fn slots(&self) -> usize {
        self.slots.len()
    }

    /// One report's contact count and slots. `value(link, page, usage)` and `buttons(link)` read it; `None` if it is not a touch report.
    pub fn report(
        &self,
        value: impl Fn(u16, u16, u16) -> Option<u32>,
        buttons: impl Fn(u16) -> Vec<u16>,
    ) -> Option<(usize, Vec<Finger>)> {
        let count = value(self.count, DIGITIZER, CONTACT_COUNT)?;
        let fingers = self.slots.iter().map(|slot| {
            let on = buttons(slot.link);
            Some(Finger {
                id: value(slot.link, DIGITIZER, CONTACT_ID)?,
                x: value(slot.link, GENERIC, X)? as f32 * slot.x,
                y: value(slot.link, GENERIC, Y)? as f32 * slot.y,
                down: on.contains(&TIP) && on.contains(&CONFIDENCE),
            })
        });
        Some((
            usize::try_from(count).ok()?,
            fingers.collect::<Option<_>>()?,
        ))
    }
}

/// Puts a frame together: its first report has the contact count, the ones that follow have 0.
#[derive(Debug, Default)]
pub struct Frames {
    wanted: usize,
    got: Vec<Finger>,
}

impl Frames {
    /// The fingers down, once the frame is whole.
    pub fn add(&mut self, count: usize, slots: &[Finger]) -> Option<Vec<Finger>> {
        if count > 0 {
            self.wanted = count;
            self.got.clear();
        }
        if self.wanted == 0 {
            return None;
        }
        let missing = self.wanted - self.got.len();
        self.got.extend(slots.iter().take(missing));
        if self.got.len() < self.wanted {
            return None;
        }
        self.wanted = 0;
        self.got.retain(|finger| finger.down);
        Some(std::mem::take(&mut self.got))
    }
}

/// Finds the swipe in one touchpad's frames.
#[derive(Debug, Default)]
pub struct Swipes {
    /// Where each finger was when the last of them came down.
    start: Vec<Finger>,
    /// One swipe a touch.
    done: bool,
    /// When the last frame came (`GetTickCount`).
    last: u32,
}

impl Swipes {
    /// `down`: the fingers on the pad at `now`. How many fingers swiped, and which way.
    pub fn frame(&mut self, now: u32, down: &[Finger]) -> Option<(usize, Way)> {
        let silent = now.wrapping_sub(self.last) > SILENCE_MS;
        self.last = now;
        if down.is_empty() || silent {
            self.start.clear();
            self.done = false;
        }
        let from = |f: &Finger| self.start.iter().find(|s| s.id == f.id);
        let Some(moves) = down
            .iter()
            .map(|f| from(f).map(|s| (f.x - s.x, f.y - s.y)))
            .collect::<Option<Vec<_>>>()
        else {
            self.start = down.to_vec();
            return None;
        };
        let fingers = self.start.len();
        if self.done || !matches!(fingers, 3 | 4) || moves.len() < 3 {
            return None;
        }
        let way = swiped(&moves)?;
        self.done = true;
        Some((fingers, way))
    }
}

/// Every finger went the same way, far enough together: a resting thumb is no swipe.
fn swiped(moves: &[(f32, f32)]) -> Option<Way> {
    let mean = |of: fn(&(f32, f32)) -> f32| moves.iter().map(of).sum::<f32>() / moves.len() as f32;
    let (x, y) = (mean(|m| m.0), mean(|m| m.1));
    let sideways = x.abs() > y.abs();
    let (along, across) = if sideways { (x, y) } else { (y, x) };
    let together = moves.iter().all(|m| {
        let own = if sideways { m.0 } else { m.1 };
        own * along.signum() >= TRAVEL_MM / 3.0
    });
    if along.abs() < TRAVEL_MM || along.abs() < across.abs() * STRAIGHT || !together {
        return None;
    }
    Some(match (sideways, along > 0.0) {
        (true, false) => Way::Left,
        (true, true) => Way::Right,
        (false, false) => Way::Up,
        (false, true) => Way::Down,
    })
}

#[cfg(windows)]
pub use self::windows_glue::*;

/// Its own thread; whatever fails here is logged and leaves every swipe to Windows.
#[cfg(windows)]
mod windows_glue {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Mutex, PoisonError};
    use std::thread::{self, JoinHandle};

    use windows::Win32::Devices::HumanInterfaceDevice::{
        HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetCaps, HidP_GetUsageValue,
        HidP_GetUsages, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
    };
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::{
        GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWHID, RAWINPUT, RAWINPUTDEVICE,
        RAWINPUTHEADER, RID_INPUT, RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA,
        RIM_TYPEHID, RegisterRawInputDevices,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GIDC_REMOVAL,
        GetMessageTime, GetMessageW, HWND_MESSAGE, MSG, PostMessageW, PostThreadMessageW,
        RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_INPUT, WM_INPUT_DEVICE_CHANGE,
        WM_QUIT, WNDCLASSW,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    use super::{DIGITIZER, Frames, Pad, SETTINGS_KEY, Swipes, Value, Way, is_free};
    use crate::log;

    /// The usage of a touchpad's reports.
    const TOUCH_PAD: u16 = 0x05;

    /// Posted to wingspan's window for a swipe Windows leaves alone; `wParam` is the [`Way`].
    pub const WM_SWIPE: u32 = WM_APP + 47;

    /// The thread's id (for `WM_QUIT`) and handle, while it runs.
    static THREAD: Mutex<Option<(u32, JoinHandle<()>)>> = Mutex::new(None);

    /// wingspan's window, which `WM_SWIPE` goes to.
    static WINDOW: AtomicIsize = AtomicIsize::new(0);

    thread_local! {
        /// The touchpads seen, by raw input handle; `None` for one whose reports cannot be read.
        static PADS: RefCell<HashMap<isize, Option<Device>>> = RefCell::new(HashMap::new());
    }

    /// One touchpad.
    struct Device {
        /// `HidP_*`'s description of its reports, aligned for it.
        preparsed: Vec<u64>,
        pad: Pad,
        frames: Frames,
        swipes: Swipes,
    }

    pub fn start(window: HWND) {
        WINDOW.store(window.0 as isize, Ordering::Relaxed);
        let (sent, told) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("touchpad".to_owned())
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
        log!("touchpad: unavailable: {error}");
    }

    pub fn stop() {
        let thread = THREAD.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some((id, handle)) = thread else {
            return;
        };
        // SAFETY: posting to the touchpad thread, which has a message queue.
        if unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_ok() {
            let _ = handle.join();
        }
    }

    fn run(ready: Sender<Result<u32, String>>) {
        let window = match listen() {
            Ok(window) => window,
            Err(e) => {
                let _ = ready.send(Err(format!("raw input: {e}")));
                return;
            }
        };
        // SAFETY: plain query.
        let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
        let mut msg = MSG::default();
        // SAFETY: `msg` outlives each call; the window is this thread's.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                DispatchMessageW(&msg);
            }
            let _ = DestroyWindow(window);
        }
    }

    /// A message-only window that gets every touchpad's reports, whichever window is in front.
    fn listen() -> windows::core::Result<HWND> {
        // SAFETY: plain calls; the class name is static and `on_message` matches WNDPROC.
        unsafe {
            let module = GetModuleHandleW(None)?;
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: module.into(),
                lpszClassName: w!("wingspan-touchpad"),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("wingspan-touchpad"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                module,
                None,
            )?;
            let touchpads = RAWINPUTDEVICE {
                usUsagePage: DIGITIZER,
                usUsage: TOUCH_PAD,
                dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                hwndTarget: window,
            };
            let size = size_of::<RAWINPUTDEVICE>() as u32;
            if let Err(e) = RegisterRawInputDevices(&[touchpads], size) {
                let _ = DestroyWindow(window);
                return Err(e);
            }
            Ok(window)
        }
    }

    extern "system" fn on_message(
        window: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_INPUT => on_input(HRAWINPUT(lparam.0 as *mut _)),
            // Its handle may be another device's later.
            WM_INPUT_DEVICE_CHANGE if wparam.0 as u32 == GIDC_REMOVAL => {
                PADS.with_borrow_mut(|pads| pads.remove(&lparam.0));
            }
            _ => {}
        }
        // SAFETY: default handling, which frees WM_INPUT's data.
        unsafe { DefWindowProcW(window, msg, wparam, lparam) }
    }

    fn on_input(input: HRAWINPUT) {
        let Some((device, size, reports)) = reports(input) else {
            return;
        };
        // SAFETY: plain query about the message being handled.
        let now = unsafe { GetMessageTime() } as u32;
        PADS.with_borrow_mut(|pads| {
            let made = pads.entry(device.0 as isize).or_insert_with(|| {
                let made = Device::new(device);
                match &made {
                    Some(d) => log!("touchpad: found, {} fingers a report", d.pad.slots()),
                    None => log!("touchpad: its reports cannot be read; swipes stay Windows'"),
                }
                made
            });
            let Some(made) = made else {
                return;
            };
            // `HidP_*` wants one report at a time, exactly as long as it is.
            for report in reports.chunks_exact(size) {
                if let Some((fingers, way)) = made.report(now, report) {
                    swipe(fingers, way);
                }
            }
        });
    }

    fn swipe(fingers: usize, way: Way) {
        let word = way.word();
        if !is_free(fingers, way, setting) {
            log!("touchpad: {fingers} fingers {word}: left to Windows, not set to Nothing");
            return;
        }
        log!("touchpad: {fingers} fingers {word}");
        let window = HWND(WINDOW.load(Ordering::Relaxed) as *mut _);
        // SAFETY: posting to wingspan's own window; no pointers.
        let _ = unsafe { PostMessageW(window, WM_SWIPE, WPARAM(way as usize), LPARAM(0)) };
    }

    /// The device, one report's length and all the reports of one `WM_INPUT`.
    fn reports(input: HRAWINPUT) -> Option<(HANDLE, usize, Vec<u8>)> {
        let header = size_of::<RAWINPUTHEADER>();
        let mut size = 0u32;
        // SAFETY: a size query; `size` outlives the call.
        unsafe { GetRawInputData(input, RID_INPUT, None, &mut size, header as u32) };
        let start = std::mem::offset_of!(RAWINPUT, data) + std::mem::offset_of!(RAWHID, bRawData);
        if (size as usize) < start {
            return None;
        }
        // Aligned for RAWINPUT, and never shorter than one.
        let mut buffer = vec![0u64; (size as usize).max(size_of::<RAWINPUT>()).div_ceil(8)];
        let data = Some(buffer.as_mut_ptr().cast());
        // SAFETY: `buffer` holds at least `size` bytes; both outlive the call.
        let got = unsafe { GetRawInputData(input, RID_INPUT, data, &mut size, header as u32) };
        if got == u32::MAX || (got as usize) < start {
            return None;
        }
        // SAFETY: `buffer` is aligned for RAWINPUT, as long as one at least, and Windows filled it.
        let raw = unsafe { &*buffer.as_ptr().cast::<RAWINPUT>() };
        if raw.header.dwType != RIM_TYPEHID.0 {
            return None;
        }
        // SAFETY: the type says it is the HID part.
        let hid = unsafe { raw.data.hid };
        let one = hid.dwSizeHid as usize;
        let all = one.checked_mul(hid.dwCount as usize)?;
        if one == 0 || all > got as usize - start {
            return None;
        }
        // SAFETY: `got` bytes were written, and `start + all` is not past them.
        let bytes =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>().add(start), all) };
        Some((raw.header.hDevice, one, bytes.to_vec()))
    }

    impl Device {
        fn new(device: HANDLE) -> Option<Device> {
            let mut size = 0u32;
            // SAFETY: a size query; `size` outlives the call.
            unsafe { GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, None, &mut size) };
            if size == 0 {
                return None;
            }
            let mut preparsed = vec![0u64; (size as usize).div_ceil(8)];
            let data = Some(preparsed.as_mut_ptr().cast());
            // SAFETY: `preparsed` holds `size` bytes; both outlive the call.
            let got =
                unsafe { GetRawInputDeviceInfoW(device, RIDI_PREPARSEDDATA, data, &mut size) };
            if got == u32::MAX || got == 0 {
                return None;
            }
            let pad = Pad::new(&values(described(&preparsed))?)?;
            Some(Device {
                preparsed,
                pad,
                frames: Frames::default(),
                swipes: Swipes::default(),
            })
        }

        fn report(&mut self, now: u32, report: &[u8]) -> Option<(usize, Way)> {
            let about = described(&self.preparsed);
            let value = |link, page, usage| {
                let mut value = 0u32;
                // SAFETY: the device's own description; `value` and `report` outlive the call.
                let status = unsafe {
                    HidP_GetUsageValue(HidP_Input, page, link, usage, &mut value, about, report)
                };
                (status == HIDP_STATUS_SUCCESS).then_some(value)
            };
            let buttons = |link| {
                let mut on = [0u16; 16];
                let mut len = on.len() as u32;
                let mut report = report.to_vec();
                // SAFETY: as above; `on` holds `len` usages.
                let status = unsafe {
                    HidP_GetUsages(
                        HidP_Input,
                        DIGITIZER,
                        link,
                        on.as_mut_ptr(),
                        &mut len,
                        about,
                        &mut report,
                    )
                };
                let len = if status == HIDP_STATUS_SUCCESS {
                    len
                } else {
                    0
                };
                on.into_iter().take(len as usize).collect()
            };
            let (count, slots) = self.pad.report(value, buttons)?;
            let down = self.frames.add(count, &slots)?;
            self.swipes.frame(now, &down)
        }
    }

    fn described(preparsed: &[u64]) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(preparsed.as_ptr() as isize)
    }

    /// The values its input reports hold; a range of usages is none of ours.
    fn values(about: PHIDP_PREPARSED_DATA) -> Option<Vec<Value>> {
        let mut caps = HIDP_CAPS::default();
        // SAFETY: the device's own description; `caps` outlives the call.
        if unsafe { HidP_GetCaps(about, &mut caps) } != HIDP_STATUS_SUCCESS {
            return None;
        }
        let mut len = caps.NumberInputValueCaps;
        let mut found = vec![HIDP_VALUE_CAPS::default(); usize::from(len)];
        // SAFETY: as above; `found` holds `len` entries.
        let status = unsafe { HidP_GetValueCaps(HidP_Input, found.as_mut_ptr(), &mut len, about) };
        if status != HIDP_STATUS_SUCCESS {
            return None;
        }
        let single = found
            .iter()
            .take(usize::from(len))
            .filter(|v| !v.IsRange.as_bool());
        Some(
            single
                .map(|v| Value {
                    page: v.UsagePage,
                    // SAFETY: not a range, so this is the part that is filled in.
                    usage: unsafe { v.Anonymous.NotRange.Usage },
                    link: v.LinkCollection,
                    logical: (v.LogicalMin, v.LogicalMax),
                    physical: (v.PhysicalMin, v.PhysicalMax),
                    unit: v.Units,
                    exponent: v.UnitsExp,
                })
                .collect(),
        )
    }

    /// A number under [`SETTINGS_KEY`], read at each swipe: a change in Settings counts at once.
    fn setting(name: &str) -> Option<u32> {
        let mut value = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: `value` holds `size` bytes; both outlive the call.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(SETTINGS_KEY),
                &HSTRING::from(name),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut size),
            )
        };
        read.is_ok().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(page: u16, usage: u16, link: u16, logical: i32, physical: i32) -> Value {
        Value {
            page,
            usage,
            link,
            logical: (0, logical),
            physical: (0, physical),
            unit: 0x11,
            // 10^-2 cm.
            exponent: 0xE,
        }
    }

    /// A pad of 100 x 60 mm with `slots` fingers a report, ten steps a millimetre.
    fn values(slots: u16) -> Vec<Value> {
        let mut all = vec![value(DIGITIZER, CONTACT_COUNT, 0, 5, 0)];
        for link in 1..=slots {
            all.push(value(DIGITIZER, CONTACT_ID, link, 15, 0));
            all.push(value(GENERIC, X, link, 1000, 1000));
            all.push(value(GENERIC, Y, link, 600, 600));
        }
        all
    }

    fn finger(id: u32, x: f32, y: f32) -> Finger {
        Finger {
            id,
            x,
            y,
            down: true,
        }
    }

    /// `ids` side by side, moved by `(x, y)`.
    fn hand(ids: std::ops::Range<u32>, x: f32, y: f32) -> Vec<Finger> {
        ids.map(|id| finger(id, 30.0 + 15.0 * id as f32 + x, 30.0 + y))
            .collect()
    }

    /// One touch of `fingers` moving `(x, y)` in ten frames; the swipes seen.
    fn touch(fingers: u32, x: f32, y: f32) -> Vec<(usize, Way)> {
        let mut swipes = Swipes::default();
        (0..=10)
            .filter_map(|i| {
                let part = i as f32 / 10.0;
                swipes.frame(1000 + i * 8, &hand(0..fingers, x * part, y * part))
            })
            .collect()
    }

    #[test]
    fn a_swipe_is_seen_once_with_its_way() {
        assert_eq!(touch(3, -30.0, 2.0), [(3, Way::Left)]);
        assert_eq!(touch(3, 30.0, -2.0), [(3, Way::Right)]);
        assert_eq!(touch(4, 3.0, -20.0), [(4, Way::Up)]);
        assert_eq!(touch(4, 3.0, 20.0), [(4, Way::Down)]);
    }

    #[test]
    fn other_touches_are_no_swipe() {
        assert_eq!(touch(1, 40.0, 0.0), []);
        assert_eq!(touch(2, 40.0, 0.0), []);
        assert_eq!(touch(5, 40.0, 0.0), []);
        // Too short, or too slanted.
        assert_eq!(touch(3, 12.0, 0.0), []);
        assert_eq!(touch(3, 25.0, 22.0), []);
    }

    #[test]
    fn a_resting_thumb_with_two_scrolling_is_no_swipe() {
        let mut swipes = Swipes::default();
        assert_eq!(swipes.frame(0, &hand(0..3, 0.0, 0.0)), None);
        let mut scrolled = hand(0..3, 0.0, -40.0);
        scrolled[0].y = 30.0;
        assert_eq!(swipes.frame(8, &scrolled), None);
    }

    #[test]
    fn the_next_swipe_needs_the_fingers_lifted() {
        let mut swipes = Swipes::default();
        swipes.frame(0, &hand(0..3, 0.0, 0.0));
        let left = Some((3, Way::Left));
        assert_eq!(swipes.frame(8, &hand(0..3, -20.0, 0.0)), left);
        assert_eq!(swipes.frame(16, &hand(0..3, 20.0, 0.0)), None);
        // One finger off and on again is the same touch.
        assert_eq!(swipes.frame(24, &hand(0..2, 20.0, 0.0)), None);
        assert_eq!(swipes.frame(32, &hand(0..4, 20.0, 0.0)), None);
        assert_eq!(swipes.frame(40, &hand(0..4, -20.0, 0.0)), None);
        assert_eq!(swipes.frame(48, &[]), None);
        assert_eq!(swipes.frame(56, &hand(0..3, 0.0, 0.0)), None);
        assert_eq!(swipes.frame(64, &hand(0..3, -20.0, 0.0)), left);
    }

    #[test]
    fn fingers_landing_late_count_from_where_the_last_came_down() {
        let mut swipes = Swipes::default();
        swipes.frame(0, &hand(0..2, 0.0, 0.0));
        swipes.frame(8, &hand(0..2, -20.0, 0.0));
        assert_eq!(swipes.frame(16, &hand(0..3, -20.0, 0.0)), None);
        assert_eq!(swipes.frame(24, &hand(0..3, -30.0, 0.0)), None);
        assert_eq!(
            swipes.frame(32, &hand(0..3, -36.0, 0.0)),
            Some((3, Way::Left))
        );
    }

    #[test]
    fn a_lost_lift_ends_with_the_silence() {
        let mut swipes = Swipes::default();
        swipes.frame(u32::MAX - 10, &hand(0..3, 0.0, 0.0));
        let left = Some((3, Way::Left));
        assert_eq!(swipes.frame(u32::MAX - 2, &hand(0..3, -20.0, 0.0)), left);
        // Past the clock's wrap.
        assert_eq!(swipes.frame(900, &hand(0..3, 0.0, 0.0)), None);
        assert_eq!(swipes.frame(908, &hand(0..3, -20.0, 0.0)), left);
    }

    #[test]
    fn a_frame_comes_in_one_report_or_in_several() {
        let five = hand(0..5, 0.0, 0.0);
        let mut frames = Frames::default();
        assert_eq!(frames.add(3, &five), Some(hand(0..3, 0.0, 0.0)));
        // Two slots a report: the first says how many come.
        assert_eq!(frames.add(3, &five[0..2]), None);
        assert_eq!(frames.add(0, &five[2..4]), Some(hand(0..3, 0.0, 0.0)));
        // A button-only report is no frame.
        assert_eq!(frames.add(0, &five[0..2]), None);
        // A new count drops what was left unfinished.
        assert_eq!(frames.add(4, &five[0..2]), None);
        assert_eq!(frames.add(1, &five[4..5]), Some(vec![five[4]]));
        // A lifted finger is reported once more, not down.
        let lifted = Finger {
            down: false,
            ..five[0]
        };
        assert_eq!(frames.add(1, &[lifted]), Some(vec![]));
    }

    #[test]
    fn a_report_is_read_slot_by_slot() {
        let pad = Pad::new(&values(2)).unwrap();
        assert_eq!(pad.slots(), 2);
        let read = |link, page, usage| {
            Some(match (page, usage) {
                (DIGITIZER, CONTACT_COUNT) => 2,
                (DIGITIZER, CONTACT_ID) => 6 + u32::from(link),
                (GENERIC, X) => 100 * u32::from(link),
                _ => 50,
            })
        };
        // The second finger is a palm to the pad.
        let buttons = |link| {
            if link == 1 {
                vec![CONFIDENCE, TIP]
            } else {
                vec![TIP]
            }
        };
        let (count, slots) = pad.report(read, buttons).unwrap();
        assert_eq!(count, 2);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(near(slots[0].x, 10.0) && near(slots[0].y, 5.0) && near(slots[1].x, 20.0));
        assert_eq!((slots[0].id, slots[1].id), (7, 8));
        assert_eq!((slots[0].down, slots[1].down), (true, false));
        assert_eq!(pad.report(|_, _, _| None, buttons), None);
    }

    #[test]
    fn a_pad_without_fingers_or_count_is_not_read() {
        assert_eq!(Pad::new(&[]), None);
        assert_eq!(Pad::new(&values(0)), None);
        assert_eq!(Pad::new(&values(2)[1..]), None);
    }

    #[test]
    fn a_step_is_in_millimetres_or_the_usual_size() {
        let near = |v: Value, mm: f32| (v.step(100.0).unwrap() - mm).abs() < 0.0001;
        let x = value(GENERIC, X, 1, 1000, 1000);
        assert!(near(x, 0.1));
        // 4 inches, 10^-3.
        let inches = Value {
            physical: (0, 4000),
            unit: 0x13,
            exponent: 0xD,
            ..x
        };
        assert!(near(inches, 0.1016));
        // No unit, no physical range, or a pad of ten metres.
        assert!(near(Value { unit: 0, ..x }, 0.1));
        assert!(near(
            Value {
                physical: (0, 0),
                ..x
            },
            0.1
        ));
        assert!(near(Value { exponent: 0, ..x }, 0.1));
        assert_eq!(
            Value {
                logical: (0, 0),
                ..x
            }
            .step(100.0),
            None
        );
    }

    #[test]
    fn only_swipes_set_to_nothing_are_taken() {
        let set = |pairs: &'static [(&str, u32)]| {
            move |name: &str| pairs.iter().find(|p| p.0 == name).map(|p| p.1)
        };
        // Windows' defaults are not written out.
        assert!(!is_free(3, Way::Left, set(&[])));
        assert!(is_free(
            3,
            Way::Left,
            set(&[("ThreeFingerSlideEnabled", 0)])
        ));
        assert!(!is_free(
            4,
            Way::Left,
            set(&[("ThreeFingerSlideEnabled", 0)])
        ));
        assert!(!is_free(4, Way::Up, set(&[("FourFingerSlideEnabled", 2)])));
        let custom = set(&[
            ("FourFingerSlideEnabled", 0xFFFF),
            ("FourFingerLeft", 0),
            ("FourFingerUp", 5),
        ]);
        assert!(is_free(4, Way::Left, custom));
        assert!(!is_free(4, Way::Up, custom));
        assert!(!is_free(4, Way::Down, custom));
        assert!(!is_free(5, Way::Left, |_| Some(0)));
    }

    #[test]
    fn swipes_ask_for_what_a_mac_does() {
        assert_eq!(asks(Way::Left, None), Some(Chord::SpaceRight));
        assert_eq!(asks(Way::Right, None), Some(Chord::SpaceLeft));
        assert_eq!(asks(Way::Up, None), Some(Chord::Mission));
        assert_eq!(asks(Way::Down, None), Some(Chord::AppWindows));
        // The way back closes; the same way again does nothing.
        assert_eq!(asks(Way::Down, Some(Mode::Mission)), Some(Chord::Mission));
        assert_eq!(
            asks(Way::Up, Some(Mode::AppWindows)),
            Some(Chord::AppWindows)
        );
        assert_eq!(asks(Way::Up, Some(Mode::Mission)), None);
        assert_eq!(asks(Way::Down, Some(Mode::AppWindows)), None);
    }

    #[test]
    fn a_way_survives_its_message() {
        for way in [Way::Left, Way::Right, Way::Up, Way::Down] {
            assert_eq!(Way::from_wparam(way as usize), Some(way));
        }
        assert_eq!(Way::from_wparam(0), None);
    }
}
