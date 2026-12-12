//! A new wingspan that cannot start (for `failed_start_rolls_back`): exits 3 at once, before it says it runs.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

fn main() {
    if std::env::args().any(|arg| arg == "--handover") {
        std::process::exit(3);
    }
}
