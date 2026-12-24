//! Real keyboard and mouse input, sent the way a user's would arrive.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEINPUT, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_LBUTTON, VK_LEFT, VK_LWIN, VK_MENU,
    VK_RBUTTON, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RWIN, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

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

/// The pointer moved to `point` (screen pixels), with `flags` (buttons) happening there.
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

/// As a user's mouse moves it (what makes a tooltip show).
pub fn move_to(point: POINT) {
    send(&[mouse_at(point, MOUSE_EVENT_FLAGS(0))], "move");
}

/// [`move_to`] that never panics, for a clean-up; false if Windows refused it.
pub fn try_move_to(point: POINT) -> bool {
    try_send(&[mouse_at(point, MOUSE_EVENT_FLAGS(0))])
}

pub fn right_click_at(point: POINT) {
    send(
        &[
            mouse_at(point, MOUSE_EVENT_FLAGS(0)),
            mouse_at(point, MOUSEEVENTF_RIGHTDOWN),
            mouse_at(point, MOUSEEVENTF_RIGHTUP),
        ],
        "right click",
    );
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

/// The button is let go even if a move fails.
pub fn drag(from: POINT, to: POINT) {
    drag_holding(from, to, || {
        // Long enough at the edge for Snap to show where the window will go.
        thread::sleep(Duration::from_millis(500));
        Ok(())
    })
    .unwrap_or_else(|e| panic!("drag: {e}"));
}

/// Runs `held` with the button still down; the button is let go even if a move or `held` fails.
pub fn drag_holding(
    from: POINT,
    to: POINT,
    held: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    press(from);
    let outcome = glide(from, to).and_then(|()| held());
    send(&[mouse_at(to, MOUSEEVENTF_LEFTUP)], "drag");
    outcome
}

/// As `drag_holding`, with a stop at `via` for `at_via` on the way; let go where the glide stopped.
pub fn drag_via(
    from: POINT,
    via: POINT,
    at_via: impl FnOnce() -> Result<(), String>,
    to: POINT,
    held: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    press(from);
    let (outcome, end) = match glide(from, via).and_then(|()| at_via()) {
        Ok(()) => (glide(via, to).and_then(|()| held()), to),
        Err(e) => (Err(e), via),
    };
    send(&[mouse_at(end, MOUSEEVENTF_LEFTUP)], "drag");
    outcome
}

fn press(at: POINT) {
    send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))], "drag");
    thread::sleep(Duration::from_millis(50));
    send(&[mouse_at(at, MOUSEEVENTF_LEFTDOWN)], "drag");
    thread::sleep(Duration::from_millis(100));
}

/// The pointer from `from` to `to` in 25 steps, as a hand would.
fn glide(from: POINT, to: POINT) -> Result<(), String> {
    const STEPS: i32 = 25;
    for step in 1..=STEPS {
        let at = POINT {
            x: from.x + (to.x - from.x) * step / STEPS,
            y: from.y + (to.y - from.y) * step / STEPS,
        };
        if !try_send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))]) {
            return Err("SendInput refused a move".to_owned());
        }
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

/// `steps` evenly spaced points after `from`, the last one `to`.
pub fn steps(from: POINT, to: POINT, steps: i32) -> Vec<POINT> {
    (1..=steps)
        .map(|step| POINT {
            x: from.x + (to.x - from.x) * step / steps,
            y: from.y + (to.y - from.y) * step / steps,
        })
        .collect()
}

/// Press at `from`, `still`, `still_held`, `path` a `step` apart, `held`; then let go where it is.
pub fn drag_path(
    from: POINT,
    still: Duration,
    path: &[POINT],
    step: Duration,
    still_held: impl FnOnce() -> Result<(), String>,
    held: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    send(&[mouse_at(from, MOUSE_EVENT_FLAGS(0))], "drag");
    thread::sleep(Duration::from_millis(50));
    send(&[mouse_at(from, MOUSEEVENTF_LEFTDOWN)], "drag");
    thread::sleep(still);
    let mut outcome = still_held();
    for &at in path {
        if outcome.is_err() {
            break;
        }
        if !try_send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))]) {
            outcome = Err("SendInput refused a move".to_owned());
            break;
        }
        thread::sleep(step);
    }
    let outcome = outcome.and_then(|()| held());
    // Where the pointer is: `held` may have moved it on.
    send(&[mouse(MOUSEEVENTF_LEFTUP)], "drag");
    outcome
}

pub fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if [
        VK_LWIN,
        VK_RWIN,
        VK_UP,
        VK_DOWN,
        VK_LEFT,
        VK_RIGHT,
        VK_RCONTROL,
        VK_RMENU,
    ]
    .contains(&vk)
    {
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

/// `text` typed as characters (`VK_PACKET`), whatever the keyboard layout.
pub fn type_text(text: &str) {
    let inputs: Vec<INPUT> = text
        .encode_utf16()
        .flat_map(|unit| {
            [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP].map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: unit,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })
        })
        .collect();
    send(&inputs, "text");
}

/// One batch, released in reverse, so nothing can stay held down in between.
pub fn chord(keys: &[VIRTUAL_KEY]) {
    if !try_chord(keys) {
        panic!(
            "keys: SendInput refused (desktop locked?): {}",
            windows::core::Error::from_win32()
        );
    }
}

/// [`chord`] that never panics, for a clean-up; false if Windows refused it.
pub fn try_chord(keys: &[VIRTUAL_KEY]) -> bool {
    let mut inputs: Vec<INPUT> = keys.iter().map(|&k| key(k, false)).collect();
    inputs.extend(keys.iter().rev().map(|&k| key(k, true)));
    try_send(&inputs)
}

/// `Win+Ctrl+<arrow>`, as one [`chord`].
pub fn win_ctrl(arrow: VIRTUAL_KEY) {
    chord(&[VK_LWIN, VK_CONTROL, arrow]);
}

/// `Win+<arrow>`, as one [`chord`].
pub fn win(arrow: VIRTUAL_KEY) {
    chord(&[VK_LWIN, arrow]);
}

/// Names what it let go of: a scenario must never leave a key or button held.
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

/// Small moves around `around` every few milliseconds, on its own thread, until dropped.
pub struct MovingMouse {
    stop: Arc<AtomicBool>,
    mover: Option<JoinHandle<()>>,
}

impl MovingMouse {
    pub fn start(around: POINT) -> MovingMouse {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let mover = thread::spawn(move || {
            // Round and round a small square, 1 pixel per move.
            const SIDE: i32 = 16;
            let mut step = 0;
            while !stopped.load(Ordering::Relaxed) {
                let (side, along) = ((step / SIDE) % 4, step % SIDE);
                let (dx, dy) = match side {
                    0 => (along, 0),
                    1 => (SIDE, along),
                    2 => (SIDE - along, SIDE),
                    _ => (0, SIDE - along),
                };
                let at = POINT {
                    x: around.x + dx - SIDE / 2,
                    y: around.y + dy - SIDE / 2,
                };
                let _ = try_send(&[mouse_at(at, MOUSE_EVENT_FLAGS(0))]);
                step += 1;
                thread::sleep(Duration::from_millis(5));
            }
        });
        MovingMouse {
            stop,
            mover: Some(mover),
        }
    }
}

impl Drop for MovingMouse {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mover) = self.mover.take() {
            let _ = mover.join();
        }
    }
}
