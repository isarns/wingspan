//! Strips of the screen the mouse hook watches; a crossing is posted to wingspan's window.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError, TryLockError};
use std::time::Duration;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostMessageW, WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use crate::decide::{Bounds, contains, pack_point, ticks_ago, unpack_point};

/// Posted on a crossing: `wParam` `owner << 8 | index`, `lParam` 1 entered, 0 left.
pub const WM_ZONE: u32 = WM_APP + 20;

/// M11's hidden title bars; M9 may take 2 for its bottom edge.
pub const TITLEBAR: u8 = 1;

/// The index posted (with `lParam` 0) once the last mouse button is let go.
pub const LET_GO: usize = 0xFF;

/// False while no zone is set: the hook returns at once.
static ARMED: AtomicBool = AtomicBool::new(false);
/// wingspan's window.
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// One bit per mouse button held: left, right, middle.
static PRESSED: AtomicU8 = AtomicU8::new(0);
/// [`PRESSED`] as [`unstick`] last saw it with no button down; 0 if it did not.
static STUCK: AtomicU8 = AtomicU8::new(0);
static ZONES: Mutex<Vec<Zone>> = Mutex::new(Vec::new());
/// The pointer as the hook last saw it ([`pack_point`]); Windows moves the cursor only after the hook returns.
static AT: AtomicU64 = AtomicU64::new(0);
/// When the hook wrote [`AT`], on the `GetTickCount` clock.
static AT_TICK: AtomicU32 = AtomicU32::new(0);
/// False till the hook's first event.
static SEEN: AtomicBool = AtomicBool::new(false);

/// The hook's point is trusted this long; older, the pointer may have moved unseen (`SetCursorPos`, UIPI).
const FRESH: Duration = Duration::from_millis(100);

struct Zone {
    owner: u8,
    index: u8,
    rect: Bounds,
    inside: bool,
}

pub fn set_target(window: HWND) {
    TARGET.store(window.0 as isize, Ordering::Relaxed);
}

/// Replaces `owner`'s zones, each marked inside if the pointer is there now.
pub fn set(owner: u8, rects: &[Bounds]) {
    let at = pointer();
    let inside: Vec<bool> = rects
        .iter()
        .map(|&r| at.is_some_and(|p| contains(r, p.x, p.y)))
        .collect();
    let mut zones = ZONES.lock().unwrap_or_else(PoisonError::into_inner);
    zones.retain(|z| z.owner != owner);
    zones.extend(
        rects
            .iter()
            .zip(&inside)
            .enumerate()
            .map(|(i, (&rect, &inside))| Zone {
                owner,
                index: u8::try_from(i).unwrap_or(u8::MAX - 1),
                rect,
                inside,
            }),
    );
    ARMED.store(!zones.is_empty(), Ordering::Relaxed);
}

/// From the mouse hook, every event: never sends, never logs, never waits for the lock.
pub fn at(message: u32, x: i32, y: i32) {
    AT.store(pack_point(x, y), Ordering::Relaxed);
    // SAFETY: plain query. Released after the point: a fresh stamp read means a point at least as new.
    AT_TICK.store(unsafe { GetTickCount() }, Ordering::Release);
    SEEN.store(true, Ordering::Release);
    let bit = match message {
        WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
        WM_RBUTTONDOWN | WM_RBUTTONUP => 2,
        WM_MBUTTONDOWN | WM_MBUTTONUP => 4,
        _ => 0,
    };
    let let_go = match message {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            PRESSED.fetch_or(bit, Ordering::Relaxed);
            false
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            PRESSED.fetch_and(!bit, Ordering::Relaxed) == bit
        }
        _ => false,
    };
    if !ARMED.load(Ordering::Relaxed) {
        return;
    }
    let mut zones = match ZONES.try_lock() {
        Ok(zones) => zones,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    let target = HWND(TARGET.load(Ordering::Relaxed) as *mut _);
    let mut told: u32 = 0;
    for z in zones.iter_mut() {
        let inside = contains(z.rect, x, y);
        if inside != z.inside {
            z.inside = inside;
            post(target, z.owner, usize::from(z.index), inside);
        }
        // Once per owner: a press may have been what kept its bar.
        if let_go && told & (1 << (z.owner & 31)) == 0 {
            told |= 1 << (z.owner & 31);
            post(target, z.owner, LET_GO, false);
        }
    }
}

/// The pointer as the hook last saw it, ahead of `GetCursorPos`, while that is [`FRESH`]; else `GetCursorPos`.
pub fn pointer() -> Option<POINT> {
    // The stamp first: one written after `now` would wrap to 49 days ago.
    let stamp = AT_TICK.load(Ordering::Acquire);
    // SAFETY: plain query.
    let now = unsafe { GetTickCount() };
    if SEEN.load(Ordering::Acquire) && ticks_ago(now, stamp) <= FRESH {
        let (x, y) = unpack_point(AT.load(Ordering::Relaxed));
        return Some(POINT { x, y });
    }
    let mut at = POINT::default();
    // SAFETY: plain query; `at` outlives it. It fails while another desktop has the input.
    unsafe { GetCursorPos(&mut at) }.is_ok().then_some(at)
}

/// A mouse button is held now.
pub fn pressed() -> bool {
    PRESSED.load(Ordering::Relaxed) != 0
}

/// A missed button-up (another desktop had the input) is forgotten once two ticks in a row see no button down.
pub fn unstick() {
    let pressed = PRESSED.load(Ordering::Relaxed);
    // SAFETY: plain queries; the high bit means "down now".
    let down = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|vk| unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0);
    if pressed == 0 || down {
        STUCK.store(0, Ordering::Relaxed);
        return;
    }
    // The hook runs before the key state follows: a press it sets meanwhile is never erased.
    if STUCK.swap(pressed, Ordering::Relaxed) == pressed {
        let _ = PRESSED.compare_exchange(pressed, 0, Ordering::Relaxed, Ordering::Relaxed);
        STUCK.store(0, Ordering::Relaxed);
    }
}

fn post(target: HWND, owner: u8, index: usize, inside: bool) {
    // SAFETY: plain call; a post never waits, and a failed one is a missed crossing only.
    let _ = unsafe {
        PostMessageW(
            target,
            WM_ZONE,
            WPARAM(usize::from(owner) << 8 | index),
            LPARAM(isize::from(inside)),
        )
    };
}
