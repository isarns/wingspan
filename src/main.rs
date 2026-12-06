#![cfg_attr(not(test), windows_subsystem = "windows")]

/// One log line: the label, then the value Windows reported or why it could not.
#[cfg(any(windows, test))]
fn report_line<T: std::fmt::Display, E: std::fmt::Debug>(
    label: &str,
    value: Result<T, E>,
) -> String {
    match value {
        Ok(v) => format!("{label}: {v}"),
        Err(e) => format!("{label}: error: {e:?}"),
    }
}

/// Smoke test: records whether the virtual-desktop interfaces answer on this PC.
/// Failures are swallowed; with no console, the log is the only output.
#[cfg(windows)]
fn main() {
    use std::io::Write;

    let Ok(mut log) = std::fs::File::create(std::env::temp_dir().join("wingspan.log")) else {
        return;
    };
    // Unbuffered on purpose: each line is on disk before the next winvd call, even if winvd crashes.
    let _ = writeln!(log, "wingspan {} started", env!("CARGO_PKG_VERSION"));
    let count = winvd::get_desktop_count();
    let _ = writeln!(log, "{}", report_line("desktops", count));
    let current = winvd::get_current_desktop();
    let index = current.clone().and_then(|desktop| desktop.get_index());
    let _ = writeln!(log, "{}", report_line("current index", index));
    let name = current.and_then(|desktop| desktop.get_name());
    let _ = writeln!(log, "{}", report_line("current name", name));
    let listed = winvd::get_desktops().map(|desktops| desktops.len());
    let _ = writeln!(log, "{}", report_line("listed", listed));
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
    fn report_line_reports_value() {
        assert_eq!(report_line("desktops", Ok::<u32, ()>(3)), "desktops: 3");
    }

    #[test]
    fn report_line_reports_errors() {
        assert_eq!(
            report_line("desktops", Err::<u32, _>("ClassNotRegistered")),
            "desktops: error: \"ClassNotRegistered\""
        );
    }
}
