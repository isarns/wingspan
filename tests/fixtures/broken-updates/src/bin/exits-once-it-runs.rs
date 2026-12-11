//! A stand-in for a new wingspan that crashes in its own start, for the
//! update test `crash_after_start_rolls_back`: started as an update starts
//! the new version (`--handover --updated <stem>`), it says it runs as
//! wingspan does (it sets the event `<stem>-runs`, see `update::runs_event`),
//! then ends with exit code 4 half a second later, before it says it is
//! ready. The fixtures script signs it as if it were wingspan v9.9.9.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(at) = args.iter().position(|arg| arg == "--updated") {
        if let Some(stem) = args.get(at + 1) {
            say_it_runs(&format!("{stem}-runs"));
        }
        std::thread::sleep(Duration::from_millis(500));
        std::process::exit(4);
    }
}

/// Sets the named event `name` (made by the wingspan that started this).
#[cfg(windows)]
fn say_it_runs(name: &str) {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(event: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const EVENT_MODIFY_STATE: u32 = 2;
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: plain calls; the name outlives them, and the handle is closed
    // once used.
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr());
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
}

#[cfg(not(windows))]
fn say_it_runs(_: &str) {}
