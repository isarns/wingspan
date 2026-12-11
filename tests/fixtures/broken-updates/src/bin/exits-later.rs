//! A stand-in for a new wingspan that cannot start, slowly, for the update
//! test `quit_during_update_waits_for_it`: started as an update starts the
//! new version (with `--handover`), it waits 5 s and ends with exit code 5,
//! never saying it runs. Meanwhile the swap is under way, and a quit must
//! wait for it. The fixtures script signs it as if it were wingspan v9.9.9.

// No console window when wingspan starts it.
#![windows_subsystem = "windows"]

use std::time::Duration;

fn main() {
    if std::env::args().any(|arg| arg == "--handover") {
        std::thread::sleep(Duration::from_secs(5));
        std::process::exit(5);
    }
}
