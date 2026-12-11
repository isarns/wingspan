//! A stand-in for a new wingspan that cannot start, for the update test
//! `failed_start_rolls_back`: started as an update starts the new version
//! (with `--handover`), it ends at once with exit code 3, before it says
//! it runs. The fixtures script signs it as if it were wingspan v9.9.9.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

fn main() {
    if std::env::args().any(|arg| arg == "--handover") {
        std::process::exit(3);
    }
}
