//! Installing a verified update (PRD section 7: "keep the previous exe
//! until the new one has started successfully, and roll back if it does
//! not"), and the tidying at every start.
//!
//! The swap happens next to the running exe, `wingspan.exe` (P), with the
//! names of [`SwapNames`]. The verified bytes are written to a new file
//! opened exclusively (`wingspan.exe.update`: a file planted there makes
//! it fail), flushed, and read back through the same handle. Windows lets
//! a running exe be renamed but not written or deleted: P is renamed to
//! `wingspan.old.exe`, the new file to P (neither rename replaces a file
//! already there), and P is started with `--handover` [`UPDATED_ARG`]
//! `<event>`.
//!
//! The new version says it runs by setting that named event (see
//! [`say_ready`]), then waits for the single-instance mutex. This copy
//! waits up to [`READY_WITHIN`] for the event while it watches the new
//! process; its own work goes on meanwhile. If the new version ends
//! first, says nothing in time, or cannot be started, it is ended, P is
//! renamed to `wingspan.failed.exe`, `wingspan.old.exe` back to P, and
//! this copy runs on as before (`install` fails with
//! [`Refusal::DidNotStart`]). Once the new version says it runs, this copy
//! quits as Quit does (rule 8, see `update::installed`), lets go of the
//! mutex and ends; the new version takes the mutex, does its full start,
//! and deletes `wingspan.old.exe` once this process is gone (see
//! [`tidy_at_start`]).
//!
//! At every start that holds the mutex ([`tidy_at_start`]): a copy that
//! runs as `wingspan.old.exe` while `wingspan.exe` is missing (power was
//! lost between the two renames) puts itself back under that name; any
//! other start deletes what an update left (`wingspan.exe.update`,
//! `wingspan.failed.exe`, and `wingspan.old.exe`, tried again for a while:
//! the copy that ran from it may still be ending).
//!
//! The names and the arguments are pure and tested on any host; the rest
//! is Windows glue.

use std::ffi::OsStr;
use std::time::Duration;

/// What an update passes to the new version it starts, after `--handover`,
/// with the name of the event to set once it runs (see [`event_name`]):
/// that copy says so before it can have the single-instance mutex (the
/// copy that started it holds it until every window is home), then waits
/// for it (see [`MUTEX_WITHIN`]).
pub const UPDATED_ARG: &str = "--updated";

/// How every such event's name starts.
const EVENT_PREFIX: &str = r"Local\wingspan-update-";

/// How long the copy that installs an update waits for the new version
/// to say it runs.
pub const READY_WITHIN: Duration = Duration::from_secs(30);

/// How long the new version an update started waits for the copy that
/// started it to let go of the single-instance mutex (once every window is
/// home: its leaves may each wait for a desktop switch, which a starved
/// Explorer can stretch to many seconds). If that copy ends instead,
/// Windows lets go of the mutex for it.
pub const MUTEX_WITHIN: Duration = Duration::from_secs(5 * 60);

/// How long a start keeps trying to delete `wingspan.old.exe`: the copy
/// that ran from it may still be ending, and its file cannot be deleted
/// until it has.
const OLD_DELETE_FOR: Duration = Duration::from_secs(30);

/// The files an update works with, next to the running exe `<stem>.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapNames {
    /// The verified exe while it is written: `<stem>.exe.update`.
    pub new: String,
    /// The version before, until the new one runs: `<stem>.old.exe`.
    pub old: String,
    /// A new version that did not start, on its way out:
    /// `<stem>.failed.exe`.
    pub failed: String,
}

impl SwapNames {
    /// The names for the running exe's file name `exe` (its `.exe`, in any
    /// letter case, is not part of the stem).
    pub fn of(exe: &str) -> SwapNames {
        let stem = without_suffix(exe, ".exe").unwrap_or(exe);
        SwapNames {
            new: format!("{exe}.update"),
            old: format!("{stem}.old.exe"),
            failed: format!("{stem}.failed.exe"),
        }
    }
}

/// The name a copy running as `<stem>.old.exe` (`running`, a file name)
/// belongs under, `<stem>.exe`; `None` for any other name.
pub fn restored_name(running: &str) -> Option<String> {
    let stem = without_suffix(running, ".old.exe")?;
    (!stem.is_empty()).then(|| format!("{stem}.exe"))
}

/// `text` without `suffix` at its end, ignoring ASCII letter case.
fn without_suffix<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = text.len().checked_sub(suffix.len())?;
    let (rest, end) = (text.get(..cut)?, text.get(cut..)?);
    end.eq_ignore_ascii_case(suffix).then_some(rest)
}

/// The name of the event the copy with process id `pid` waits on, with
/// `nonce` making it one nobody can guess.
pub fn event_name(pid: u32, nonce: u64) -> String {
    format!("{EVENT_PREFIX}{pid}-{nonce:016x}")
}

/// The event to set once this copy runs, if an update started it: the
/// argument after [`UPDATED_ARG`] in `args` (the command line without the
/// exe), if it is such an event's name.
pub fn ready_event(args: &[impl AsRef<OsStr>]) -> Option<String> {
    let at = args.iter().position(|arg| arg.as_ref() == UPDATED_ARG)?;
    let name = args.get(at + 1)?.as_ref().to_str()?;
    name.starts_with(EVENT_PREFIX).then(|| name.to_owned())
}

#[cfg(windows)]
pub use self::windows_glue::*;

#[cfg(windows)]
mod windows_glue {
    use std::collections::hash_map::RandomState;
    use std::fs::{self, OpenOptions};
    use std::hash::{BuildHasher, Hasher};
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;
    use std::process::Child;
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects,
        WaitForSingleObject,
    };
    use windows::core::HSTRING;

    use super::super::{Refusal, VERSION, Version};
    use super::{OLD_DELETE_FOR, READY_WITHIN, SwapNames, UPDATED_ARG, event_name, restored_name};
    use crate::autostart::{self, retrying};
    use crate::log;

    /// How long a new version that did not start may take to end once it
    /// is told to.
    const END_WITHIN: Duration = Duration::from_secs(5);

    /// A Windows error as std's, so that [`retrying`] can tell a file in
    /// use or denied from the rest.
    fn io_error(e: &windows::core::Error) -> io::Error {
        let code = e.code().0 as u32;
        if code & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            io::Error::other(e.to_string())
        }
    }

    /// Renames `from` to `to`, written through to the disk before it
    /// returns. A file at `to` makes it fail, unless `replace`.
    fn rename(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let flags = if replace {
            MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
        } else {
            MOVEFILE_WRITE_THROUGH
        };
        // SAFETY: plain call; the strings outlive it.
        unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), flags) }
            .map_err(|e| io_error(&e))
    }

    fn name_of(path: &Path) -> String {
        path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        )
    }

    /// A handle this owns, closed when dropped.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle this owns, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Installs `verified_exe`, the exact bytes `verify` took for
    /// `version`, in place of the running exe, and starts it (see the
    /// module's text). Blocking (on the update's worker thread): it returns
    /// once the new version says it runs (then this wingspan must quit
    /// for it), or once everything is as it was before (the error says why).
    pub fn install(verified_exe: &[u8], version: &Version) -> Result<(), Refusal> {
        let exe = autostart::current_exe().map_err(Refusal::NotPlaced)?;
        let (Some(folder), Some(exe_name)) =
            (exe.parent(), exe.file_name().and_then(|n| n.to_str()))
        else {
            return Err(Refusal::NotPlaced(format!(
                "{} has no folder or name",
                exe.display()
            )));
        };
        if restored_name(exe_name).is_some() {
            // This is the copy an earlier update kept (startup repair left
            // it so: see `tidy_at_start`).
            return Err(Refusal::Unfinished);
        }
        let names = SwapNames::of(exe_name);
        let (new, old, failed) = (
            folder.join(&names.new),
            folder.join(&names.old),
            folder.join(&names.failed),
        );
        // What an update that was cut off left.
        let _ = fs::remove_file(&new);
        let _ = fs::remove_file(&failed);
        if old.exists() && retrying(|| fs::remove_file(&old)).is_err() {
            return Err(Refusal::Unfinished);
        }
        log!("update: writing v{version} to {}", new.display());
        write_checked(&new, verified_exe)?;
        if let Err(e) = retrying(|| rename(&exe, &old, false)) {
            let _ = fs::remove_file(&new);
            return Err(not_placed(&e, &format!("{exe_name} to {}", names.old)));
        }
        if let Err(e) = retrying(|| rename(&new, &exe, false)) {
            match retrying(|| rename(&old, &exe, false)) {
                Ok(()) => log!("update: {} is {exe_name} again", names.old),
                Err(back) => log!(
                    "update: {exe_name} is missing: {} cannot be renamed back: {back}; started, it puts itself back",
                    names.old
                ),
            }
            let _ = fs::remove_file(&new);
            return Err(not_placed(&e, &format!("{} to {exe_name}", names.new)));
        }
        log!(
            "update: {exe_name} is v{version} now; the version before is {}",
            names.old
        );
        start_and_wait(&exe, version).map_err(|why| {
            log!(
                "update: v{version} did not start: {why}; the version before goes back in its place"
            );
            roll_back(&exe, &old, &failed);
            Refusal::DidNotStart(why)
        })
    }

    /// A rename for the swap failed with `e`: the folder (or the exe)
    /// cannot be written to, or something else (`what` was renamed).
    fn not_placed(e: &io::Error, what: &str) -> Refusal {
        if e.kind() == io::ErrorKind::PermissionDenied {
            Refusal::NotWritable
        } else {
            Refusal::NotPlaced(format!("rename {what}: {e}"))
        }
    }

    /// Writes `bytes` to the new file `path` (it must not exist), flushes
    /// it to the disk, and reads it back through the same handle, which
    /// nothing else can open meanwhile; deletes it again if any of that
    /// fails.
    fn write_checked(path: &Path, bytes: &[u8]) -> Result<(), Refusal> {
        let name = name_of(path);
        let mut file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(Refusal::NotWritable);
            }
            Err(e) => return Err(Refusal::NotPlaced(format!("create {name}: {e}"))),
        };
        let checked = (|| -> io::Result<bool> {
            file.write_all(bytes)?;
            // Without it, power lost after the renames could leave an
            // empty exe in place: the disk keeps its names safe, not its
            // data.
            file.sync_all()?;
            file.seek(SeekFrom::Start(0))?;
            let mut back = Vec::with_capacity(bytes.len());
            file.read_to_end(&mut back)?;
            Ok(back == bytes)
        })();
        drop(file);
        let failed = match checked {
            Ok(true) => return Ok(()),
            Ok(false) => format!("{name} does not read back as the download"),
            Err(e) => format!("write {name}: {e}"),
        };
        let _ = fs::remove_file(path);
        Err(Refusal::NotPlaced(failed))
    }

    /// A name for the event that nobody can guess: this process's id and a
    /// random number (std seeds its hash keys from the system's random
    /// numbers, so a hasher that hashed nothing gives one).
    fn fresh_event_name() -> String {
        event_name(
            std::process::id(),
            RandomState::new().build_hasher().finish(),
        )
    }

    /// Starts the new version at `exe` and waits up to [`READY_WITHIN`] for
    /// it to say it runs. The error says why it did not; the new process
    /// has then ended.
    fn start_and_wait(exe: &Path, version: &Version) -> Result<(), String> {
        let name = fresh_event_name();
        // SAFETY: plain call; the name outlives it.
        let event = unsafe { CreateEventW(None, true, false, &HSTRING::from(name.as_str())) }
            .map(Owned)
            .map_err(|e| format!("no event to wait on: {e}"))?;
        // SAFETY: reads this thread's last error, set by the call above.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(format!("the event {name} exists already"));
        }
        let mut child = autostart::start_handover(exe, &[UPDATED_ARG, &name])
            .map_err(|e| format!("Windows did not start it: {e}"))?;
        let pid = child.id();
        log!(
            "update: started {} (pid {pid}); waiting up to {} s for it to say it runs",
            exe.display(),
            READY_WITHIN.as_secs()
        );
        let handles = [event.0, HANDLE(child.as_raw_handle())];
        // SAFETY: both handles stay open for the call.
        let waited =
            unsafe { WaitForMultipleObjects(&handles, false, READY_WITHIN.as_millis() as u32) };
        if waited == WAIT_OBJECT_0 {
            log!("update: v{version} (pid {pid}) says it runs");
            return Ok(());
        }
        if waited.0 == WAIT_OBJECT_0.0 + 1 {
            let code = child
                .try_wait()
                .ok()
                .flatten()
                .and_then(|status| status.code());
            return Err(match code {
                Some(code) => format!("it ended with exit code {code}"),
                None => "it ended".to_owned(),
            });
        }
        let why = if waited == WAIT_TIMEOUT {
            format!("it did not say it runs within {} s", READY_WITHIN.as_secs())
        } else {
            format!(
                "waiting for it failed: {}",
                windows::core::Error::from_win32()
            )
        };
        end(&mut child);
        Err(why)
    }

    /// Ends the new version's process and waits a moment for it to be gone.
    fn end(child: &mut Child) {
        let _ = child.kill();
        // SAFETY: the handle belongs to `child`, which outlives the call.
        unsafe {
            WaitForSingleObject(HANDLE(child.as_raw_handle()), END_WITHIN.as_millis() as u32)
        };
    }

    /// Puts the version before back at `exe`: the new one, which did not
    /// start, goes to `failed` (a rename works even while Windows still
    /// holds the file of a process that is ending), `old` back to `exe`;
    /// then `failed` is deleted if it can be (else the next start does).
    fn roll_back(exe: &Path, old: &Path, failed: &Path) {
        let (exe_name, old_name) = (name_of(exe), name_of(old));
        if let Err(e) = retrying(|| rename(exe, failed, true)) {
            log!(
                "update: cannot roll back: rename {exe_name} to {}: {e}; {exe_name} stays the version that did not start, and this wingspan runs on from {old_name}",
                name_of(failed)
            );
            return;
        }
        match retrying(|| rename(old, exe, false)) {
            Ok(()) => log!("update: rolled back: {exe_name} is v{VERSION} again"),
            Err(e) => log!(
                "update: cannot roll back: rename {old_name} to {exe_name}: {e}; this wingspan runs on from {old_name}, which puts itself back in its place when it is started"
            ),
        }
        if failed.exists() && retrying(|| fs::remove_file(failed)).is_err() {
            log!("update: {} stays until the next start", name_of(failed));
        }
    }

    /// The new version an update started says it runs: sets the event
    /// `name` the copy that started it waits on (see [`install`]).
    pub fn say_ready(name: &str) {
        // SAFETY: plain calls; the name outlives them, and the handle is
        // closed once used.
        let set = unsafe {
            OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)).and_then(|event| {
                let set = SetEvent(event);
                let _ = CloseHandle(event);
                set
            })
        };
        match set {
            Ok(()) => log!("hand-over: this copy told the update that started it that it runs"),
            Err(e) => {
                log!("hand-over: cannot tell the update that started this copy that it runs: {e}")
            }
        }
    }

    /// At every start that holds the single-instance mutex: a copy that
    /// runs as `<stem>.old.exe` while `<stem>.exe` is missing puts itself
    /// back under that name (see `autostart::moved_to`); any other start
    /// deletes what an update left. Logs only what it does.
    pub fn tidy_at_start() {
        let Ok(exe) = autostart::current_exe() else {
            return;
        };
        let (Some(folder), Some(running)) =
            (exe.parent(), exe.file_name().and_then(|n| n.to_str()))
        else {
            return;
        };
        let Some(proper) = restored_name(running) else {
            tidy(folder, running);
            return;
        };
        let target = folder.join(&proper);
        if target.exists() {
            log!(
                "update: this copy runs as {running}; {proper} is there, so both stay as they are"
            );
            return;
        }
        match retrying(|| rename(&exe, &target, false)) {
            Ok(()) => {
                autostart::moved_to(target);
                log!(
                    "update: {proper} was missing (an update was cut off); this copy, {running}, put itself back in its place"
                );
                tidy(folder, &proper);
            }
            Err(e) => log!(
                "update: {proper} is missing, and this copy, {running}, cannot put itself back in its place: {e}"
            ),
        }
    }

    /// Deletes what an update of the exe named `exe_name` in `folder` left:
    /// the new file and a version that did not start at once,
    /// `<stem>.old.exe` on a thread of its own, tried again for up to
    /// [`OLD_DELETE_FOR`].
    fn tidy(folder: &Path, exe_name: &str) {
        let names = SwapNames::of(exe_name);
        for leftover in [&names.new, &names.failed] {
            if fs::remove_file(folder.join(leftover)).is_ok() {
                log!("update: deleted {leftover}, left by an update");
            }
        }
        let old = folder.join(&names.old);
        if !old.exists() {
            return;
        }
        let old_name = names.old.clone();
        let spawned = thread::Builder::new()
            .name("update-tidy".to_owned())
            .spawn(move || {
                let began = Instant::now();
                loop {
                    match fs::remove_file(&old) {
                        Ok(()) => {
                            log!(
                                "update: deleted {} ({} ms after the start)",
                                names.old,
                                began.elapsed().as_millis()
                            );
                            return;
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
                        Err(e) if began.elapsed() >= OLD_DELETE_FOR => {
                            log!(
                                "update: cannot delete {}: {e}; the next start tries again",
                                names.old
                            );
                            return;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(250)),
                    }
                }
            });
        if let Err(e) = spawned {
            log!("update: no thread to delete {old_name}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_names_sit_next_to_the_exe() {
        assert_eq!(
            SwapNames::of("wingspan.exe"),
            SwapNames {
                new: "wingspan.exe.update".to_owned(),
                old: "wingspan.old.exe".to_owned(),
                failed: "wingspan.failed.exe".to_owned(),
            }
        );
        // A download the browser renamed keeps its own name.
        assert_eq!(
            SwapNames::of("wingspan (1).EXE").old,
            "wingspan (1).old.exe"
        );
        assert_eq!(SwapNames::of("wingspan").old, "wingspan.old.exe");
    }

    #[test]
    fn an_old_copy_knows_its_proper_name() {
        assert_eq!(
            restored_name("wingspan.old.exe").as_deref(),
            Some("wingspan.exe")
        );
        assert_eq!(
            restored_name("Wingspan.OLD.EXE").as_deref(),
            Some("Wingspan.exe")
        );
        assert_eq!(
            restored_name("wingspan (1).old.exe").as_deref(),
            Some("wingspan (1).exe")
        );
        for other in [
            "wingspan.exe",
            ".old.exe",
            "wingspan.old",
            "old.exe",
            "wingspan.failed.exe",
            "",
        ] {
            assert_eq!(restored_name(other), None, "{other:?}");
        }
        // Each name the swap makes is undone by the other.
        let names = SwapNames::of("wingspan.exe");
        assert_eq!(restored_name(&names.old).as_deref(), Some("wingspan.exe"));
        assert_eq!(restored_name(&names.new), None);
    }

    #[test]
    fn the_event_comes_after_updated() {
        let name = event_name(1234, 0xabc);
        assert_eq!(name, r"Local\wingspan-update-1234-0000000000000abc");
        assert_eq!(
            ready_event(&["--handover", UPDATED_ARG, &name]),
            Some(name.clone())
        );
        assert_eq!(
            ready_event(&[UPDATED_ARG, &name, "--login"]),
            Some(name.clone())
        );
        assert_eq!(ready_event(&["--handover"]), None);
        assert_eq!(ready_event(&["--handover", UPDATED_ARG]), None);
        // Only an update's event is set, never one named otherwise.
        assert_eq!(ready_event(&[UPDATED_ARG, r"Global\something"]), None);
        assert_eq!(ready_event(&[UPDATED_ARG, "--login"]), None);
        let nothing: [&str; 0] = [];
        assert_eq!(ready_event(&nothing), None);
    }
}
