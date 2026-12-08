//! Real keyboard and mouse input, sent the way a user's would arrive.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_CONTROL,
    VK_DOWN, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

// ------------------------------------------------------------------ input

/// Sends `inputs` as one batch; panics if Windows took fewer.
pub fn send(inputs: &[INPUT], what: &str) {
    if !try_send(inputs) {
        panic!(
            "{what}: SendInput refused (desktop locked?): {}",
            windows::core::Error::from_win32()
        );
    }
}

fn try_send(inputs: &[INPUT]) -> bool {
    // SAFETY: plain input call.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    sent as usize == inputs.len()
}

pub fn mouse(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// The pointer moved to `point` (screen pixels), with `flags` (buttons)
/// happening there.
fn mouse_at(point: POINT, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    // SAFETY: plain queries.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    // Absolute input runs from 0 to 65535 across the virtual screen.
    let scale = |value: i32, origin: i32, size: i32| {
        (i64::from(value - origin) * 65535 / i64::from((size - 1).max(1))) as i32
    };
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: scale(point.x, left, width),
                dy: scale(point.y, top, height),
                dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                ..Default::default()
            },
        },
    }
}

pub fn click_at(point: POINT) {
    send(
        &[
            mouse_at(point, MOUSE_EVENT_FLAGS(0)),
            mouse_at(point, MOUSEEVENTF_LEFTDOWN),
            mouse_at(point, MOUSEEVENTF_LEFTUP),
        ],
        "click",
    );
}

/// Two clicks well inside the double-click time.
pub fn double_click_at(point: POINT) {
    // SAFETY: plain query.
    let limit = Duration::from_millis(u64::from(unsafe { GetDoubleClickTime() }));
    let gap = (limit / 4).min(Duration::from_millis(50));
    click_at(point);
    thread::sleep(gap);
    click_at(point);
}

/// Presses the left button at `from`, moves to `to` in small steps,
/// waits there, and lets go. The button is let go even if a move fails.
pub fn drag(from: POINT, to: POINT) {
    send(&[mouse_at(from, MOUSE_EVENT_FLAGS(0))], "drag");
    thread::sleep(Duration::from_millis(50));
    send(&[mouse_at(from, MOUSEEVENTF_LEFTDOWN)], "drag");
    thread::sleep(Duration::from_millis(100));
    const STEPS: i32 = 25;
    let mut moved = true;
    for step in 1..=STEPS {
        let at = POINT {
            x: from.x + (to.x - from.x) * step / STEPS,
            y: from.y + (to.y - from.y) * step / STEPS,
        };
        moved = try_send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))]);
        if !moved {
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
    // Long enough at the edge for Snap to show where the window will go.
    thread::sleep(Duration::from_millis(500));
    send(&[mouse_at(to, MOUSEEVENTF_LEFTUP)], "drag");
    if !moved {
        panic!("drag: SendInput refused a move");
    }
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if [VK_LWIN, VK_RWIN, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT].contains(&vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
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
}

/// Presses `keys` in order and lets go of them in reverse, as one batch,
/// so nothing can stay held down in between.
pub fn chord(keys: &[VIRTUAL_KEY]) {
    let mut inputs: Vec<INPUT> = keys.iter().map(|&k| key(k, false)).collect();
    inputs.extend(keys.iter().rev().map(|&k| key(k, true)));
    send(&inputs, "keys");
}

/// Lets go of every modifier key and mouse button that is held down and
/// names them: a scenario must never leave one held.
pub fn release_held_input() -> Vec<&'static str> {
    const WATCHED: [(VIRTUAL_KEY, &str); 7] = [
        (VK_LWIN, "Win"),
        (VK_RWIN, "right Win"),
        (VK_SHIFT, "Shift"),
        (VK_CONTROL, "Ctrl"),
        (VK_MENU, "Alt"),
        (VK_LBUTTON, "left mouse button"),
        (VK_RBUTTON, "right mouse button"),
    ];
    let mut held = Vec::new();
    for (vk, name) in WATCHED {
        // SAFETY: plain query; the high bit means "down now".
        if unsafe { GetAsyncKeyState(i32::from(vk.0)) } < 0 {
            held.push(name);
            let release = match vk {
                VK_LBUTTON => mouse(MOUSEEVENTF_LEFTUP),
                VK_RBUTTON => mouse(MOUSEEVENTF_RIGHTUP),
                _ => key(vk, true),
            };
            let _ = try_send(&[release]);
        }
    }
    held
}

/// A user busy in another window: a click at `point` every few
/// milliseconds, on a thread of its own, until dropped.
pub struct BusyUser {
    stop: Arc<AtomicBool>,
    clicker: Option<JoinHandle<()>>,
}

impl BusyUser {
    pub fn start(point: POINT) -> BusyUser {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let clicker = thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let _ = try_send(&[
                    mouse_at(point, MOUSEEVENTF_LEFTDOWN),
                    mouse_at(point, MOUSEEVENTF_LEFTUP),
                ]);
                thread::sleep(Duration::from_millis(5));
            }
        });
        BusyUser {
            stop,
            clicker: Some(clicker),
        }
    }
}

impl Drop for BusyUser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(clicker) = self.clicker.take() {
            let _ = clicker.join();
        }
    }
}
