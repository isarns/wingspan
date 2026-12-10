//! The log file, `%TEMP%\wingspan.log`, cleared on each start. With no
//! console, it is the only place wingspan reports anything.
//!
//! Every line is one unbuffered write, so it is on disk before the next
//! call into Windows, even if that call ends the process.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

static START: OnceLock<Instant> = OnceLock::new();
static FILE: OnceLock<File> = OnceLock::new();

/// Writes one log line, with `format!` syntax.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::line(&::std::format!($($arg)*))
    };
}

/// Where the log lives: `%TEMP%\wingspan.log`, read from the `TEMP`
/// variable (without it, the system's temp folder).
pub fn path() -> PathBuf {
    let temp = std::env::var_os("TEMP")
        .filter(|value| !value.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    path_in(&temp)
}

/// The log file in the temp folder `temp`.
pub fn path_in(temp: &Path) -> PathBuf {
    temp.join("wingspan.log")
}

/// Clears the log and installs the panic hook. Call once, first thing.
/// If the file cannot be opened, logging is silently off.
pub fn init() {
    start(open_cleared(&path()));
}

/// [`init`], but the log goes on after what is in it: for the copy a
/// hand-over started (see `autostart`), so the log keeps the lines of the
/// copy that handed over. Its times count from this start again.
pub fn init_appending() {
    start(open_appending(&path()));
}

fn start(file: io::Result<File>) {
    START.get_or_init(Instant::now);
    if let Ok(file) = file {
        let _ = FILE.set(file);
    }
    std::panic::set_hook(Box::new(|info| {
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("(no message)");
        match info.location() {
            Some(at) => line(&format!("panic: {message} at {}:{}", at.file(), at.line())),
            None => line(&format!("panic: {message}")),
        }
    }));
}

/// Writes one line: milliseconds since [`init`], a space, `msg`. Safe from
/// any thread; does nothing before [`init`] or if the file could not be opened.
pub fn line(msg: &str) {
    if let Some(file) = FILE.get() {
        let ms = START.get().map_or(0, |start| start.elapsed().as_millis());
        let _ = append(file, ms, msg);
    }
}

/// Microseconds since [`init`] (0 before it), for lines that need finer
/// times than the line's own milliseconds. On Windows the clock is
/// `QueryPerformanceCounter` (what `Instant` uses there).
pub fn micros() -> u128 {
    START.get().map_or(0, |start| start.elapsed().as_micros())
}

/// Truncates (or creates) the file, then reopens it for appending, so lines
/// written from several threads land whole and in order.
fn open_cleared(path: &Path) -> io::Result<File> {
    File::create(path)?;
    open_appending(path)
}

/// Opens (or creates) the file for appending.
fn open_appending(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).create(true).open(path)
}

/// One line as it appears in the file.
fn format_line(ms: u128, msg: &str) -> String {
    format!("{ms:>7} {msg}\n")
}

fn append(mut file: &File, ms: u128, msg: &str) -> io::Result<()> {
    file.write_all(format_line(ms, msg).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_line_is_appended() {
        let path = std::env::temp_dir().join(format!("wingspan-test-{}.log", std::process::id()));
        std::fs::write(&path, "left over from last run\n").unwrap();

        let file = open_cleared(&path).unwrap();
        append(&file, 5, "wingspan 0.0.0 started").unwrap();
        append(&file, 12345678, "quit").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(text, "      5 wingspan 0.0.0 started\n12345678 quit\n");
    }

    #[test]
    fn appending_keeps_what_is_there() {
        let path =
            std::env::temp_dir().join(format!("wingspan-test-append-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);

        append(&open_appending(&path).unwrap(), 7, "hand-over: started").unwrap();
        append(&open_appending(&path).unwrap(), 3, "wingspan 0.0.0 started").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(
            text,
            "      7 hand-over: started\n      3 wingspan 0.0.0 started\n"
        );
    }
}
