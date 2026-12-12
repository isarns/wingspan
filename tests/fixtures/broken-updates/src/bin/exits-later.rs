//! A new wingspan that cannot start, slowly (for `quit_during_update_waits_for_it`): exits 5 after 5 s, silent.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

use std::time::Duration;

fn main() {
    if std::env::args().any(|arg| arg == "--handover") {
        std::thread::sleep(Duration::from_secs(5));
        std::process::exit(5);
    }
}
