#![cfg_attr(not(test), windows_subsystem = "windows")]

/// One log line saying how many virtual desktops Windows reported, or why it could not.
#[cfg(any(windows, test))]
fn desktop_line<E: std::fmt::Debug>(count: Result<u32, E>) -> String {
    match count {
        Ok(n) => format!("desktops: {n}"),
        Err(e) => format!("error: {e:?}"),
    }
}

/// Smoke test: records whether the virtual-desktop interface answers on this PC.
/// Failures are swallowed; with no console, the log is the only output.
#[cfg(windows)]
fn main() {
    use std::io::Write;

    let Ok(mut log) = std::fs::File::create(std::env::temp_dir().join("wingspan.log")) else {
        return;
    };
    // Unbuffered on purpose: this line is on disk before winvd runs, even if winvd crashes.
    let _ = writeln!(log, "wingspan {} started", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(log, "{}", desktop_line(winvd::get_desktop_count()));
}

#[cfg(not(windows))]
fn main() {
    eprintln!("wingspan runs on Windows 11 only");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_line_reports_count() {
        assert_eq!(desktop_line::<()>(Ok(3)), "desktops: 3");
    }

    #[test]
    fn desktop_line_reports_errors() {
        assert_eq!(
            desktop_line(Err::<u32, _>("ClassNotRegistered")),
            "error: \"ClassNotRegistered\""
        );
    }
}
