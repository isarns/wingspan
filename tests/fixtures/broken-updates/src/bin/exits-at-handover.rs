//! A new wingspan that cannot start (`failed_start_rolls_back`): exits 3 at once, saying nothing.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

fn main() {
    if std::env::args().any(|arg| arg == "--handover") {
        std::process::exit(3);
    }
}
