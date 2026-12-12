//! Start at login (PRD section 6): the installed copy under `%LOCALAPPDATA%`, the `Run` value, the hand-over.

use std::path::{Path, PathBuf};

use crate::update::Version;

mod change;
mod question;

pub use self::change::{OneAtATime, Turn};
#[cfg(windows)]
pub use self::change::{WM_AUTOSTART_DONE, follow_file, set_window, toggle};
pub use self::question::{QUESTION, QUESTION_TITLE};
#[cfg(windows)]
pub use self::question::{WM_FIRST_RUN, ask_if_first_run, hands_over_at_quit};

pub const RUN_NAME: &str = "wingspan";

/// Under `HKEY_CURRENT_USER`.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Passed by the `Run` value: windows open at sign-in may still be opening (see `watch::record_existing`).
pub const LOGIN_ARG: &str = "--login";

/// The started copy keeps the starter's log, never hands over, and waits for the mutex only with `UPDATED_ARG`.
pub const HANDOVER_ARG: &str = "--handover";

pub fn run_value(installed_exe: &str) -> String {
    format!("\"{installed_exe}\" {LOGIN_ARG}")
}

/// The quoted part at its start, or unquoted up to the first white space; `None` if it names none.
pub fn run_value_path(value: &str) -> Option<&str> {
    let value = value.trim_start();
    let path = match value.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?.0,
        None => value.split_whitespace().next()?,
    };
    (!path.is_empty()).then_some(path)
}

/// As Windows sees them: case-blind, `/` is `\`, repeated or trailing separators and `\\?\` ignored.
pub fn same_path(a: &str, b: &str) -> bool {
    !a.is_empty() && normalized(a) == normalized(b)
}

fn normalized(path: &str) -> String {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let c = if c == '/' { '\\' } else { c };
        // Two separators at the very start (a network path) stay two.
        if c == '\\' && out.len() > 1 && out.ends_with('\\') {
            continue;
        }
        out.extend(c.to_lowercase());
    }
    while out.len() > 1 && out.ends_with('\\') {
        out.pop();
    }
    out
}

/// Start at login is on and this is not the installed copy (the user ran a download, say).
pub fn should_hand_over(start_at_login: bool, current_exe: &str, installed_exe: &str) -> bool {
    start_at_login && !same_path(current_exe, installed_exe)
}

/// Releases compare as `update::Version`; an unreadable `installed` is older, an unreadable `candidate` not newer.
pub fn is_newer(candidate: &str, installed: &str) -> bool {
    let (candidate, installed) = (candidate.trim(), installed.trim());
    if let (Some(candidate), Some(installed)) =
        (Version::parse(candidate), Version::parse(installed))
    {
        return candidate > installed;
    }
    let readable = |version: &str| Version::parse(version).is_some() || numbers(version).is_some();
    if !readable(candidate) {
        return false;
    }
    if !readable(installed) {
        return true;
    }
    let (Some(candidate), Some(installed)) = (numbers(candidate), numbers(installed)) else {
        return false;
    };
    let at = |parts: &[u64], i: usize| parts.get(i).copied().unwrap_or(0);
    (0..candidate.len().max(installed.len()))
        .map(|i| at(&candidate, i).cmp(&at(&installed, i)))
        .find(|order| order.is_ne())
        .is_some_and(std::cmp::Ordering::is_gt)
}

/// What is at the installed copy's place, as [`replace_because`] sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    Missing,
    /// No version information (not a wingspan, or a broken one).
    NoVersion,
    /// Its `FileVersion`.
    Version(String),
}

/// Why to copy over it (for the log), or `None`: an installed copy is never replaced by an older one.
pub fn replace_because(mine: &str, installed: &Installed) -> Option<String> {
    match installed {
        Installed::Missing => Some("it is missing".to_owned()),
        Installed::NoVersion => Some("it has no version".to_owned()),
        Installed::Version(theirs) => {
            is_newer(mine, theirs).then(|| format!("it is version {theirs}"))
        }
    }
}

/// `None` unless every dotted part is a number.
fn numbers(version: &str) -> Option<Vec<u64>> {
    version
        .split('.')
        .map(|part| {
            part.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

pub fn installed_under(local_appdata: &Path) -> PathBuf {
    local_appdata.join("wingspan").join("wingspan.exe")
}

#[cfg(windows)]
pub use self::windows_glue::*;

/// Every failing call here is logged and skipped; `enable` and `disable` report why to their caller.
#[cfg(windows)]
mod windows_glue {
    use std::fs::{self, File};
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::OnceLock;
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, HWND, WPARAM};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    };
    use windows::core::HSTRING;

    use super::change::{self, WM_AUTOSTART_DONE};
    use super::question::{self, WM_FIRST_RUN};
    use super::{
        HANDOVER_ARG, Installed, RUN_KEY, RUN_NAME, installed_under, replace_because, run_value,
        run_value_path, same_path, should_hand_over,
    };
    use crate::{log, settings};

    /// This wingspan's version (a test build's may differ, see build.rs).
    const MINE: &str = crate::update::VERSION;

    /// Windows (its malware scan, say) may hold an exe for a moment after its process ended.
    const FILE_RETRY_FOR: Duration = Duration::from_secs(2);

    /// Retries only while the file is in use or access is denied; the update renames with it too.
    pub(crate) fn retrying<T>(op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        retrying_for(FILE_RETRY_FOR, op)
    }

    /// [`retrying`] for at most `limit` (an update's roll-back tries longer).
    pub(crate) fn retrying_for<T>(
        limit: Duration,
        mut op: impl FnMut() -> io::Result<T>,
    ) -> io::Result<T> {
        let give_up = Instant::now() + limit;
        loop {
            match op() {
                Err(e)
                    if Instant::now() < give_up
                        && (e.kind() == io::ErrorKind::PermissionDenied
                            || e.raw_os_error() == Some(32)) =>
                {
                    thread::sleep(Duration::from_millis(100));
                }
                done => return done,
            }
        }
    }

    /// From `LOCALAPPDATA` (always set for a signed-in user); without it, the temp folder stands in.
    pub fn installed_path() -> PathBuf {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map_or_else(std::env::temp_dir, PathBuf::from);
        installed_under(&local)
    }

    /// Where this process runs from once it was renamed while running (see [`moved_to`]).
    static MOVED_TO: OnceLock<PathBuf> = OnceLock::new();

    /// The file it was started from, or the name startup repair gave it since (see [`moved_to`]).
    pub fn current_exe() -> Result<PathBuf, String> {
        if let Some(moved) = MOVED_TO.get() {
            return Ok(moved.clone());
        }
        std::env::current_exe().map_err(|e| format!("which exe runs: {e}"))
    }

    /// Windows keeps naming the file the process started from, which no longer exists after startup repair.
    pub fn moved_to(path: PathBuf) {
        let _ = MOVED_TO.set(path);
    }

    pub(super) fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// When Windows does not say, it counts as running from there, so nothing deletes a running copy.
    fn runs_installed(installed: &Path) -> bool {
        current_exe().map_or(true, |exe| same_path(&text(&exe), &text(installed)))
    }

    /// The `wingspan` `Run` value, if there is one and it is a string.
    pub fn registered() -> Option<String> {
        let (key, name) = (HSTRING::from(RUN_KEY), HSTRING::from(RUN_NAME));
        let mut size = 0u32;
        // SAFETY: a size query; `size` outlives the call.
        let asked = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
        };
        if asked.is_err() || size == 0 {
            return None;
        }
        let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
        let mut size = (buffer.len() * 2) as u32;
        // SAFETY: `buffer` holds `size` bytes; both outlive the call.
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read.is_err() {
            return None;
        }
        let len = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..len]))
    }

    /// The `Run` value exists and starts the installed copy; what the tray's tick shows.
    pub fn is_enabled() -> bool {
        let installed = text(&installed_path());
        registered()
            .as_deref()
            .and_then(run_value_path)
            .is_some_and(|path| same_path(path, &installed))
    }

    /// On failure nothing is registered.
    pub fn enable() -> Result<(), String> {
        let installed = installed_path();
        let current = current_exe()?;
        if !same_path(&text(&current), &text(&installed))
            && let Placed::Kept(theirs) = place(&current, &installed)?
        {
            log!(
                "installed copy: kept {} (version {theirs}, not older than {MINE})",
                installed.display()
            );
        }
        set_run_value(&run_value(&text(&installed)))
    }

    fn installed_state(installed: &Path) -> Installed {
        if !installed.exists() {
            return Installed::Missing;
        }
        match crate::desktops::version_string(&text(installed), "FileVersion") {
            Some(version) => Installed::Version(version),
            None => Installed::NoVersion,
        }
    }

    enum Placed {
        /// This copy was put in place; why (see [`replace_because`]).
        Copied(String),
        /// The installed copy, of this version, is as new or newer: it stays.
        Kept(String),
    }

    /// Never replaces with an older copy; mid-update `current` may be unproven (`update::holds_start_at_login`).
    fn place(current: &Path, installed: &Path) -> Result<Placed, String> {
        let there = installed_state(installed);
        let Some(why) = replace_because(MINE, &there) else {
            // Only a copy with a version is ever kept.
            let theirs = match there {
                Installed::Version(theirs) => theirs,
                Installed::Missing | Installed::NoVersion => String::new(),
            };
            return Ok(Placed::Kept(theirs));
        };
        if let Some(busy) = crate::update::holds_start_at_login() {
            return Err(busy.to_owned());
        }
        install_copy(current, installed).map_err(|e| format!("{e} ({why})"))?;
        Ok(Placed::Copied(why))
    }

    /// Fails only if the `Run` value is still there; a copy that cannot be deleted is logged and left.
    pub fn disable() -> Result<(), String> {
        let removed = remove_run_value();
        let installed = installed_path();
        if !runs_installed(&installed) && installed.exists() {
            match retrying(|| fs::remove_file(&installed)) {
                Ok(()) => {
                    if let Some(folder) = installed.parent() {
                        // Only if it is empty: anything else in it stays.
                        let _ = fs::remove_dir(folder);
                    }
                }
                Err(e) => log!(
                    "start at login: cannot delete {}: {e}; left there",
                    installed.display()
                ),
            }
        }
        removed
    }

    fn set_run_value(value: &str) -> Result<(), String> {
        let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
        // SAFETY: `data` is a NUL-terminated UTF-16 string of the size passed.
        let set = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(RUN_NAME),
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                (data.len() * 2) as u32,
            )
        };
        set.ok().map_err(|e| format!("write the Run value: {e}"))
    }

    /// Done if there was none.
    pub fn remove_run_value() -> Result<(), String> {
        // SAFETY: plain call with NUL-terminated names.
        let deleted = unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(RUN_KEY),
                &HSTRING::from(RUN_NAME),
            )
        };
        if deleted == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        deleted
            .ok()
            .map_err(|e| format!("delete the Run value: {e}"))
    }

    /// Via a temp file renamed over `to`; content only, so the download's internet mark does not follow it.
    fn install_copy(from: &Path, to: &Path) -> Result<(), String> {
        let folder = to
            .parent()
            .ok_or_else(|| format!("{} has no folder", to.display()))?;
        fs::create_dir_all(folder).map_err(|e| format!("create {}: {e}", folder.display()))?;
        let mut name = to.file_name().unwrap_or_default().to_os_string();
        name.push(".new");
        let temp = to.with_file_name(name);
        let copied = (|| {
            let mut source = File::open(from)?;
            let mut target = File::create(&temp)?;
            io::copy(&mut source, &mut target)?;
            target.sync_all()
        })();
        let placed = copied
            .map_err(|e| format!("copy {} to {}: {e}", from.display(), temp.display()))
            .and_then(|()| {
                retrying(|| fs::rename(&temp, to))
                    .map_err(|e| format!("replace {}: {e}", to.display()))
            });
        if placed.is_err() {
            let _ = fs::remove_file(&temp);
        }
        placed
    }

    pub(super) fn file_differs(want: bool) -> bool {
        if want {
            !is_enabled()
        } else {
            registered().is_some()
        }
    }

    /// Makes the registry match the settings file's `want`; logs one line.
    pub(super) fn follow(want: bool) {
        if want {
            match enable() {
                Ok(()) => log!(
                    "start at login: the settings file says on and the Run value was missing; registered {}",
                    text(&installed_path())
                ),
                Err(e) => log!(
                    "start at login: the settings file says on, but it cannot be turned on: {e}"
                ),
            }
        } else {
            match disable() {
                Ok(()) => {
                    log!("start at login: the settings file says off; the Run value is removed")
                }
                Err(e) => {
                    log!("start at login: the settings file says off, but the Run value stays: {e}")
                }
            }
        }
    }

    /// Before wingspan's window: the registry follows the file; returns whether to hand over now.
    pub fn at_start(handed_over: bool) -> bool {
        // Before wingspan's work starts: here a slow copy holds up nothing.
        if let Some(want) = settings::file_start_at_login()
            && file_differs(want)
        {
            follow(want);
        }
        let current = match current_exe() {
            Ok(current) => current,
            Err(e) => {
                log!("hand-over: not looked at: {e}");
                return false;
            }
        };
        if handed_over {
            log!(
                "hand-over: this copy takes over, from {}",
                current.display()
            );
            return false;
        }
        let installed = installed_path();
        if !should_hand_over(is_enabled(), &text(&current), &text(&installed)) {
            return false;
        }
        log!(
            "hand-over: start at login is on, and wingspan runs from {}, not from {}",
            current.display(),
            installed.display()
        );
        true
    }

    /// Runs at the very end of this copy; `release` drops the single-instance mutex for the copy started next.
    pub fn hand_over(release: impl FnOnce()) -> bool {
        let current = match current_exe() {
            Ok(current) => current,
            Err(e) => {
                log!("hand-over: cannot: {e}");
                return false;
            }
        };
        let installed = installed_path();
        match place(&current, &installed) {
            Ok(Placed::Copied(why)) => log!(
                "hand-over: copied version {MINE} over {} ({why})",
                installed.display()
            ),
            Ok(Placed::Kept(theirs)) => log!(
                "hand-over: kept {} (version {theirs}, not older than {MINE})",
                installed.display()
            ),
            Err(e) => {
                log!("hand-over: cannot put version {MINE} in place: {e}");
                return false;
            }
        }
        release();
        match start_handover(&installed, &[]) {
            Ok(child) => {
                log!(
                    "hand-over: started {} (pid {})",
                    installed.display(),
                    child.id()
                );
                true
            }
            Err(e) => {
                log!("hand-over: cannot start {}: {e}", installed.display());
                false
            }
        }
    }

    /// With [`HANDOVER_ARG`] then `extra`, and none of this process's console handles.
    pub fn start_handover(exe: &Path, extra: &[&str]) -> io::Result<Child> {
        Command::new(exe)
            .arg(HANDOVER_ARG)
            .args(extra)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    /// Returns whether the message was [`WM_FIRST_RUN`] or [`WM_AUTOSTART_DONE`] (then it is handled).
    pub fn handle(window: HWND, msg: u32, wparam: WPARAM) -> bool {
        match msg {
            WM_FIRST_RUN => {
                question::on_answer(wparam.0 == 1);
                true
            }
            WM_AUTOSTART_DONE => {
                change::on_done(window, wparam.0);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_value_is_quoted_and_marks_login() {
        let exe = r"C:\Users\Ann Lee\AppData\Local\wingspan\wingspan.exe";
        let value = run_value(exe);
        assert_eq!(
            value,
            r#""C:\Users\Ann Lee\AppData\Local\wingspan\wingspan.exe" --login"#
        );
        assert_eq!(run_value_path(&value), Some(exe));
    }

    #[test]
    fn run_value_path_reads_quoted_and_bare_paths() {
        assert_eq!(
            run_value_path(r#""C:\a b\w.exe" --login"#),
            Some(r"C:\a b\w.exe")
        );
        assert_eq!(run_value_path(r"C:\w.exe --login"), Some(r"C:\w.exe"));
        assert_eq!(run_value_path(r"C:\w.exe"), Some(r"C:\w.exe"));
        assert_eq!(run_value_path(r#"  "C:\w.exe""#), Some(r"C:\w.exe"));
        assert_eq!(run_value_path(""), None);
        assert_eq!(run_value_path("   "), None);
        assert_eq!(run_value_path(r#""C:\w.exe"#), None, "no closing quote");
        assert_eq!(run_value_path(r#""" --login"#), None);
    }

    #[test]
    fn paths_compare_ignoring_case_and_slashes() {
        let installed = r"C:\Users\Dev\AppData\Local\wingspan\wingspan.exe";
        for same in [
            r"c:\users\dev\appdata\local\WINGSPAN\Wingspan.EXE",
            "C:/Users/Dev/AppData/Local/wingspan/wingspan.exe",
            r"C:\Users\Dev\AppData\Local\\wingspan\wingspan.exe",
            r"\\?\C:\Users\Dev\AppData\Local\wingspan\wingspan.exe",
            r"C:\Users\Dev\AppData\Local\wingspan\wingspan.exe\",
        ] {
            assert!(same_path(same, installed), "{same}");
            assert!(same_path(installed, same), "{same}");
        }
        for other in [
            r"C:\Users\Dev\Downloads\wingspan.exe",
            r"C:\Users\Dev\AppData\Local\wingspan\wingspan.exe.new",
            r"D:\Users\Dev\AppData\Local\wingspan\wingspan.exe",
            "",
        ] {
            assert!(!same_path(other, installed), "{other}");
        }
        assert!(same_path("Ä.exe", "ä.EXE"), "letter case beyond ASCII");
    }

    #[test]
    fn hand_over_only_when_enabled_and_elsewhere() {
        let installed = r"C:\Users\Dev\AppData\Local\wingspan\wingspan.exe";
        let download = r"C:\Users\Dev\Downloads\wingspan.exe";
        assert!(should_hand_over(true, download, installed));
        assert!(!should_hand_over(false, download, installed));
        assert!(!should_hand_over(true, installed, installed));
        assert!(!should_hand_over(
            true,
            r"c:/users/dev/appdata/local/wingspan/WINGSPAN.exe",
            installed
        ));
        assert!(!should_hand_over(false, installed, installed));
    }

    #[test]
    fn version_compares_dotted_numbers() {
        assert!(is_newer("0.1.0", "0.0.9"));
        assert!(is_newer("1.10.0", "1.9.0"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(is_newer("1.2.0.1", "1.2"));
        assert!(is_newer(" 1.2.4 ", "1.2.3"));
        assert!(!is_newer("1.2.3", "1.2.3"));
        assert!(!is_newer("1.2", "1.2.0"));
        assert!(!is_newer("1.2.0", "1.2"));
        assert!(!is_newer("0.9.0", "0.10.0"));
        assert!(!is_newer("1.2.3", "1.2.4"));
        // An installed copy whose version cannot be read is replaced.
        for unreadable in ["", "stub", "1.x.0", "1..2", "-1.0"] {
            assert!(is_newer("0.0.1", unreadable), "{unreadable:?}");
        }
        // A candidate whose version cannot be read never replaces anything.
        for unreadable in ["", "1.2.3-beta", "v1"] {
            assert!(!is_newer(unreadable, "0.0.1"), "{unreadable:?}");
            assert!(!is_newer(unreadable, "stub"), "{unreadable:?}");
        }
    }

    #[test]
    fn version_compares_release_candidates() {
        // As the update compares them: the numbers, then a pre-release before its release.
        assert!(is_newer("0.1.0-rc.1", "0.0.0"));
        assert!(is_newer("0.1.0-rc.2", "0.1.0-rc.1"));
        assert!(is_newer("0.1.0-rc.10", "0.1.0-rc.9"));
        assert!(is_newer("0.1.0", "0.1.0-rc.1"));
        assert!(is_newer("0.1.0-rc.1", "0.0.9"));
        assert!(!is_newer("0.0.9", "0.1.0-rc.1"));
        assert!(!is_newer("0.1.0-rc.1", "0.1.0-rc.1"));
        assert!(!is_newer("0.1.0-rc.1", "0.1.0"));
        assert!(!is_newer("0.1.0-rc.1", "0.1.0-rc.2"));
        assert!(is_newer(" 0.1.0-rc.2 ", "0.1.0-rc.1"));
        // An unreadable installed version is replaced by a pre-release too.
        for unreadable in ["", "stub", "1.x.0", "0.1.0-beta"] {
            assert!(is_newer("0.1.0-rc.1", unreadable), "{unreadable:?}");
        }
        // A pre-release against dotted numbers that are not X.Y.Z: the installed copy is kept.
        assert!(!is_newer("0.1.0-rc.1", "0.0.0.1"));
        assert!(!is_newer("9.0.0-rc.1", "0.1"));
        assert!(!is_newer("0.1", "0.1.0-rc.1"));
    }

    #[test]
    fn installed_copy_is_replaced_only_by_a_newer_one() {
        let version = |v: &str| Installed::Version(v.to_owned());
        assert_eq!(
            replace_because("0.2.0", &Installed::Missing).as_deref(),
            Some("it is missing")
        );
        assert_eq!(
            replace_because("0.2.0", &Installed::NoVersion).as_deref(),
            Some("it has no version")
        );
        assert_eq!(
            replace_because("0.2.0", &version("0.1.9")).as_deref(),
            Some("it is version 0.1.9")
        );
        // A version that cannot be read counts as older.
        assert_eq!(
            replace_because("0.2.0", &version("stub")).as_deref(),
            Some("it is version stub")
        );
        // The same version, or a newer one, is kept.
        assert_eq!(replace_because("0.2.0", &version("0.2.0")), None);
        assert_eq!(replace_because("0.2.0", &version("0.2")), None);
        assert_eq!(replace_because("0.2.0", &version("0.10.0")), None);
        assert_eq!(replace_because("0.2.0", &version("1.0.0")), None);
        // An unreadable own version replaces only a copy that is missing or has none.
        assert!(replace_because("0.2.0-dev", &Installed::Missing).is_some());
        assert!(replace_because("0.2.0-dev", &Installed::NoVersion).is_some());
        assert_eq!(replace_because("0.2.0-dev", &version("0.0.1")), None);
        // Release candidates (every build is one until a release).
        assert_eq!(
            replace_because("0.1.0-rc.1", &version("0.0.0")).as_deref(),
            Some("it is version 0.0.0")
        );
        assert_eq!(
            replace_because("0.1.0-rc.2", &version("0.1.0-rc.1")).as_deref(),
            Some("it is version 0.1.0-rc.1")
        );
        assert_eq!(replace_because("0.0.1", &version("0.1.0-rc.1")), None);
        assert_eq!(replace_because("0.1.0-rc.1", &version("0.1.0")), None);
    }

    #[test]
    fn installed_copy_is_in_a_wingspan_folder() {
        assert_eq!(
            installed_under(Path::new("/local")),
            Path::new("/local").join("wingspan").join("wingspan.exe")
        );
    }
}
