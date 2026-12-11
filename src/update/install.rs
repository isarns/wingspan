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
//! `<stem>`, the stem of two named events (see [`runs_event`],
//! [`ready_event`]). Then two steps, waited for up to [`RUNS_WITHIN`] and
//! [`READY_WITHIN`] while this copy watches the new process too:
//!
//! 1. **It runs.** The new version sets the first event as soon as it runs
//!    (see [`say_runs`]), then waits for the single-instance mutex. This
//!    copy's own work goes on meanwhile. If the new version ends first,
//!    says nothing in time, or cannot be started, it is ended, P is renamed
//!    to `wingspan.failed.exe`, `wingspan.old.exe` back to P, and this copy
//!    runs on as before (`install` fails with [`Refusal::DidNotStart`]).
//! 2. **It is ready.** This copy quits as Quit does (rule 8: every window
//!    home, see `update::installed`), lets go of the mutex, and once its
//!    window is gone waits for the second event (see
//!    [`wait_until_ready`]): the new version sets it once its full start is
//!    done (the mutex taken, its work started, its tray icon added: see
//!    [`say_ready`]). Then this copy ends, and the new version deletes
//!    `wingspan.old.exe` once this process is gone. If the new version
//!    ends first, or is not ready in time, it is ended, the files are put
//!    back as in step 1, and the version before is started again with
//!    [`FAILED_ARG`] (it tells the user, see `update::started`); then this
//!    copy ends.
//!
//! At every start that holds the mutex ([`tidy_at_start`]): a copy that
//! runs as `wingspan.old.exe` puts itself back as `wingspan.exe` if that is
//! missing (power was lost between the two renames), or if it was started
//! because the new version failed (then that one goes); any other start
//! deletes `wingspan.exe.update` and `wingspan.failed.exe`. Each start
//! deletes `wingspan.old.exe` only once it is fully started itself (see
//! [`delete_old`]): the version before stays until the one after it has
//! started.
//!
//! The names and the arguments are pure and tested on any host; the rest
//! is Windows glue.

use std::ffi::OsStr;
use std::time::Duration;

use super::{Refusal, Version};

/// What an update passes to the new version it starts, after `--handover`,
/// with the stem of the names of the two events it sets (see
/// [`event_stem`]): that copy says it runs before it can have the
/// single-instance mutex (the copy that started it holds it until every
/// window is home), then waits for it (see [`MUTEX_WITHIN`]), and says it
/// is ready once its full start is done.
pub const UPDATED_ARG: &str = "--updated";

/// What the copy that installed an update passes to the version before,
/// after `--handover`, when it starts it again because the new version was
/// not ready (see [`failed_args`]): that copy tells the user so.
pub const FAILED_ARG: &str = "--update-failed";

/// How every such event's name starts.
const EVENT_PREFIX: &str = r"Local\wingspan-update-";

/// How long the copy that installs an update waits for the new version to
/// say it runs (step 1).
pub const RUNS_WITHIN: Duration = Duration::from_secs(30);

/// How long it then waits, with its own work stopped, for the new version
/// to say it is ready (step 2). Generous on purpose: a healthy version
/// that is not ready in time is ended and rolled back, which is worse than
/// this copy lingering a while with its work stopped, and a full start can
/// be slow when Explorer is (after an Explorer restart it has been seen
/// taking 30 to 40 s in this project).
pub const READY_WITHIN: Duration = Duration::from_secs(60);

/// How long the new version an update started, or the version before that
/// is started again, waits for the copy that started it to let go of the
/// single-instance mutex (once every window is home: its leaves may each
/// wait for a desktop switch, which a starved Explorer can stretch to many
/// seconds). If that copy ends instead, Windows lets go of the mutex for
/// it.
pub const MUTEX_WITHIN: Duration = Duration::from_secs(5 * 60);

/// How long the new version waits for the copy that started it to end
/// before it deletes `wingspan.old.exe`, the file that copy runs from.
const OLD_ENDS_WITHIN: Duration = Duration::from_secs(60);

/// How long a start keeps trying to delete `wingspan.old.exe` (a process
/// that ended may still hold its file for a moment).
const OLD_DELETE_FOR: Duration = Duration::from_secs(30);

/// The files an update works with, next to the running exe `<stem>.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapNames {
    /// The verified exe while it is written: `<stem>.exe.update`.
    pub new: String,
    /// The version before, until the new one has started:
    /// `<stem>.old.exe`.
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

/// The stem of the names of the events the copy with process id `pid`
/// waits on, with `nonce` making them names nobody can guess.
pub fn event_stem(pid: u32, nonce: u64) -> String {
    format!("{EVENT_PREFIX}{pid}-{nonce:016x}")
}

/// The event the new version sets as soon as it runs (step 1).
pub fn runs_event(stem: &str) -> String {
    format!("{stem}-runs")
}

/// The event the new version sets once its full start is done (step 2).
pub fn ready_event(stem: &str) -> String {
    format!("{stem}-ready")
}

/// The process id of the copy that made `stem` (see [`event_stem`]).
pub fn stem_pid(stem: &str) -> Option<u32> {
    let (pid, _) = stem.strip_prefix(EVENT_PREFIX)?.split_once('-')?;
    pid.parse().ok()
}

/// The stem of the events to set, if an update started this copy: the
/// argument after [`UPDATED_ARG`] in `args` (the command line without the
/// exe), if it is such a stem.
pub fn updated_from(args: &[impl AsRef<OsStr>]) -> Option<String> {
    let stem = after(args, UPDATED_ARG)?.to_str()?;
    (stem.starts_with(EVENT_PREFIX) && stem_pid(stem).is_some()).then(|| stem.to_owned())
}

/// The argument after `flag` in `args`.
fn after<'a>(args: &'a [impl AsRef<OsStr>], flag: &str) -> Option<&'a OsStr> {
    let at = args.iter().position(|arg| arg.as_ref() == flag)?;
    args.get(at + 1).map(AsRef::as_ref)
}

/// How a new version an update started failed to get ready (step 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotReady {
    /// Its process ended, with this exit code if Windows said one.
    Ended(Option<i32>),
    /// It did not say it is ready within [`READY_WITHIN`].
    Late,
}

impl NotReady {
    /// What the user is told (see `update::failed_text`).
    pub fn refusal(&self) -> Refusal {
        Refusal::DidNotStart(match self {
            NotReady::Ended(Some(code)) => {
                format!(
                    "it ended with {} before it was ready",
                    exit_code_text(*code)
                )
            }
            NotReady::Ended(None) => "it ended before it was ready".to_owned(),
            NotReady::Late => format!("it was not ready within {} s", READY_WITHIN.as_secs()),
        })
    }

    /// As an argument of [`failed_args`].
    fn word(&self) -> String {
        match self {
            NotReady::Ended(Some(code)) => code.to_string(),
            NotReady::Ended(None) => "ended".to_owned(),
            NotReady::Late => "late".to_owned(),
        }
    }

    fn parse(word: &str) -> Option<NotReady> {
        match word {
            "ended" => Some(NotReady::Ended(None)),
            "late" => Some(NotReady::Late),
            code => code.parse().ok().map(|code| NotReady::Ended(Some(code))),
        }
    }
}

/// The arguments (after `--handover`) the version before is started with
/// again when `version` was `not_ready`.
pub fn failed_args(version: &Version, not_ready: NotReady) -> [String; 3] {
    [FAILED_ARG.to_owned(), version.to_string(), not_ready.word()]
}

/// What [`failed_args`] in `args` say, if they are there and readable.
pub fn failed_from(args: &[impl AsRef<OsStr>]) -> Option<(Version, NotReady)> {
    let at = args.iter().position(|arg| arg.as_ref() == FAILED_ARG)?;
    let version = Version::parse(args.get(at + 1)?.as_ref().to_str()?)?;
    let not_ready = NotReady::parse(args.get(at + 2)?.as_ref().to_str()?)?;
    Some((version, not_ready))
}

/// An exit code as the user reads it: small ones in decimal, the large
/// ones a crash gives (`0xC0000005`) in hex.
pub fn exit_code_text(code: i32) -> String {
    if (0..=255).contains(&code) {
        format!("exit code {code}")
    } else {
        format!("exit code 0x{:08X}", code as u32)
    }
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
    use std::path::{Path, PathBuf};
    use std::process::Child;
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_EVENT, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    };
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_SYNCHRONIZE, SetEvent,
        WaitForMultipleObjects, WaitForSingleObject,
    };
    use windows::core::HSTRING;

    use super::super::{Refusal, VERSION, Version};
    use super::{
        NotReady, OLD_DELETE_FOR, OLD_ENDS_WITHIN, READY_WITHIN, RUNS_WITHIN, SwapNames,
        UPDATED_ARG, event_stem, exit_code_text, failed_args, ready_event, restored_name,
        runs_event,
    };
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

    // SAFETY: a kernel handle may be used and closed from any thread; this
    // one is only moved from the update's worker thread to wingspan's.
    unsafe impl Send for Owned {}

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle this owns, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Waits up to `limit` for `event` to be set or for `child` to end.
    fn wait_for(event: &Owned, child: &Child, limit: Duration) -> WAIT_EVENT {
        let handles = [event.0, HANDLE(child.as_raw_handle())];
        // SAFETY: both handles stay open for the call.
        unsafe { WaitForMultipleObjects(&handles, false, limit.as_millis() as u32) }
    }

    /// Why `child`, which ended, ended: its exit code if Windows says one.
    fn ended_code(child: &mut Child) -> Option<i32> {
        child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|status| status.code())
    }

    /// A new version that says it runs (step 1), not yet that it is ready
    /// (step 2): see [`wait_until_ready`].
    pub struct HandOver {
        version: Version,
        child: Child,
        ready: Owned,
        exe: PathBuf,
        old: PathBuf,
        failed: PathBuf,
    }

    /// Installs `verified_exe`, the exact bytes `verify` took for
    /// `version`, in place of the running exe, and starts it (see the
    /// module's text). Blocking (on the update's worker thread): it returns
    /// once the new version says it runs (step 1; then this wingspan must
    /// quit and hand the result to [`wait_until_ready`]), or once
    /// everything is as it was before (the error says why).
    pub fn install(verified_exe: &[u8], version: &Version) -> Result<HandOver, Refusal> {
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
        match start_and_wait(&exe, version) {
            Ok((child, ready)) => Ok(HandOver {
                version: *version,
                child,
                ready,
                exe,
                old,
                failed,
            }),
            Err(why) => {
                log!(
                    "update: v{version} did not start: {why}; the version before goes back in its place"
                );
                roll_back(&exe, &old, &failed);
                Err(Refusal::DidNotStart(why))
            }
        }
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

    /// A stem for the events' names that nobody can guess: this process's
    /// id and a random number (std seeds its hash keys from the system's
    /// random numbers, so a hasher that hashed nothing gives one).
    fn fresh_stem() -> String {
        event_stem(
            std::process::id(),
            RandomState::new().build_hasher().finish(),
        )
    }

    /// A new manual-reset event named `name`; an error if the name is
    /// taken already.
    fn create_event(name: &str) -> Result<Owned, String> {
        // SAFETY: plain call; the name outlives it.
        let event = unsafe { CreateEventW(None, true, false, &HSTRING::from(name)) }
            .map(Owned)
            .map_err(|e| format!("no event to wait on: {e}"))?;
        // SAFETY: reads this thread's last error, set by the call above.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(format!("the event {name} exists already"));
        }
        Ok(event)
    }

    /// Starts the new version at `exe` and waits up to [`RUNS_WITHIN`] for
    /// it to say it runs (step 1). Returns its process and the event it
    /// sets once it is ready (step 2). The error says why it did not; the
    /// new process has then ended.
    fn start_and_wait(exe: &Path, version: &Version) -> Result<(Child, Owned), String> {
        let stem = fresh_stem();
        let runs = create_event(&runs_event(&stem))?;
        let ready = create_event(&ready_event(&stem))?;
        let mut child = autostart::start_handover(exe, &[UPDATED_ARG, &stem])
            .map_err(|e| format!("Windows did not start it: {e}"))?;
        let pid = child.id();
        log!(
            "update: started {} (pid {pid}); waiting up to {} s for it to say it runs",
            exe.display(),
            RUNS_WITHIN.as_secs()
        );
        let waited = wait_for(&runs, &child, RUNS_WITHIN);
        if waited == WAIT_OBJECT_0 {
            log!("update: v{version} (pid {pid}) says it runs");
            return Ok((child, ready));
        }
        if waited.0 == WAIT_OBJECT_0.0 + 1 {
            return Err(match ended_code(&mut child) {
                Some(code) => format!("it ended with {}", exit_code_text(code)),
                None => "it ended".to_owned(),
            });
        }
        let why = if waited == WAIT_TIMEOUT {
            format!("it did not say it runs within {} s", RUNS_WITHIN.as_secs())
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

    /// Step 2, once this wingspan's work has stopped and its window is gone
    /// (rule 8 done, the mutex let go of): waits up to [`READY_WITHIN`] for
    /// the new version to say it is ready, watching its process. Ready:
    /// this copy may end. Not: it is ended, the version before goes back in
    /// its place (see [`roll_back`]) and is started again, told that the
    /// update failed (see `update::started`); then this copy may end.
    pub fn wait_until_ready(mut hand_over: HandOver) {
        let (version, pid) = (hand_over.version, hand_over.child.id());
        log!(
            "update: waiting up to {} s for v{version} (pid {pid}) to be ready",
            READY_WITHIN.as_secs()
        );
        let waited = wait_for(&hand_over.ready, &hand_over.child, READY_WITHIN);
        let not_ready = if waited == WAIT_OBJECT_0 {
            log!("update: v{version} (pid {pid}) is ready; this copy ends");
            return;
        } else if waited.0 == WAIT_OBJECT_0.0 + 1 {
            NotReady::Ended(ended_code(&mut hand_over.child))
        } else {
            end(&mut hand_over.child);
            NotReady::Late
        };
        let refusal = not_ready.refusal();
        log!(
            "update: v{version} (pid {pid}) is not ready ({}): {}; the version before goes back in its place",
            refusal.code(),
            refusal.sentence()
        );
        let start = match roll_back(&hand_over.exe, &hand_over.old, &hand_over.failed) {
            Restored::InPlace => &hand_over.exe,
            // Started, it puts itself in its place (see `tidy_at_start`).
            Restored::AsOld => &hand_over.old,
        };
        let args = failed_args(&version, not_ready);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match autostart::start_handover(start, &args) {
            Ok(child) => log!(
                "update: started the version before again: {} (pid {})",
                start.display(),
                child.id()
            ),
            Err(e) => log!(
                "update: cannot start the version before again ({}): {e}",
                start.display()
            ),
        }
    }

    /// Where [`roll_back`] left the version before.
    enum Restored {
        /// Under its name again.
        InPlace,
        /// Still as `wingspan.old.exe`.
        AsOld,
    }

    /// Puts the version before back at `exe`: the new one, which did not
    /// start, goes to `failed` (a rename works even while Windows still
    /// holds the file of a process that is ending), `old` back to `exe`;
    /// then `failed` is deleted if it can be (else the next start does).
    fn roll_back(exe: &Path, old: &Path, failed: &Path) -> Restored {
        let (exe_name, old_name) = (name_of(exe), name_of(old));
        if let Err(e) = retrying(|| rename(exe, failed, true)) {
            log!(
                "update: cannot roll back: rename {exe_name} to {}: {e}; {exe_name} stays the version that did not start, and the version before is {old_name}",
                name_of(failed)
            );
            return Restored::AsOld;
        }
        let restored = match retrying(|| rename(old, exe, false)) {
            Ok(()) => {
                log!("update: rolled back: {exe_name} is v{VERSION} again");
                Restored::InPlace
            }
            Err(e) => {
                log!(
                    "update: cannot roll back: rename {old_name} to {exe_name}: {e}; {old_name} puts itself back in its place when it is started"
                );
                Restored::AsOld
            }
        };
        if failed.exists() && retrying(|| fs::remove_file(failed)).is_err() {
            log!("update: {} stays until the next start", name_of(failed));
        }
        restored
    }

    /// Sets the event `name`, created by the copy that started this one.
    fn set_event(name: &str) -> windows::core::Result<()> {
        // SAFETY: plain calls; the name outlives them, and the handle is
        // closed once used.
        unsafe {
            OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)).and_then(|event| {
                let set = SetEvent(event);
                let _ = CloseHandle(event);
                set
            })
        }
    }

    /// The new version an update started says it runs (step 1): sets the
    /// first of the events of `stem` (see [`install`]).
    pub fn say_runs(stem: &str) {
        match set_event(&runs_event(stem)) {
            Ok(()) => log!("hand-over: this copy told the update that started it that it runs"),
            Err(e) => {
                log!("hand-over: cannot tell the update that started this copy that it runs: {e}")
            }
        }
    }

    /// The new version an update started says it is ready (step 2), once
    /// its full start is done: sets the second of the events of `stem`.
    pub fn say_ready(stem: &str) {
        match set_event(&ready_event(stem)) {
            Ok(()) => log!("hand-over: this copy told the update that started it that it is ready"),
            Err(e) => log!(
                "hand-over: cannot tell the update that started this copy that it is ready: {e}"
            ),
        }
    }

    /// At every start that holds the single-instance mutex: a copy that
    /// runs as `<stem>.old.exe` puts itself back as `<stem>.exe` (see
    /// `autostart::moved_to`) if that is missing, or if `failed` (the copy
    /// that installed an update started it again: what is there is the new
    /// version that did not get ready, which goes); any other start deletes
    /// the new file and a version that did not start. Logs only what it
    /// does. (`<stem>.old.exe` goes later: see [`delete_old`].)
    pub fn tidy_at_start(failed: bool) {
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
        let names = SwapNames::of(&proper);
        if target.exists() {
            if !failed {
                log!(
                    "update: this copy runs as {running}; {proper} is there, so both stay as they are"
                );
                return;
            }
            if let Err(e) = retrying(|| rename(&target, &folder.join(&names.failed), true)) {
                log!(
                    "update: {proper} is the version that did not get ready, and it cannot be moved away: {e}; this copy runs on as {running}"
                );
                return;
            }
        }
        match retrying(|| rename(&exe, &target, false)) {
            Ok(()) => {
                autostart::moved_to(target);
                log!(
                    "update: {proper} was {}; this copy, {running}, put itself back in its place",
                    if failed {
                        "the version that did not get ready"
                    } else {
                        "missing (an update was cut off)"
                    }
                );
                tidy(folder, &proper);
            }
            Err(e) => log!(
                "update: this copy, {running}, cannot put itself back in its place as {proper}: {e}"
            ),
        }
    }

    /// Deletes what an update of the exe named `exe_name` in `folder` left:
    /// the new file, and a version that did not start.
    fn tidy(folder: &Path, exe_name: &str) {
        let names = SwapNames::of(exe_name);
        for leftover in [&names.new, &names.failed] {
            if fs::remove_file(folder.join(leftover)).is_ok() {
                log!("update: deleted {leftover}, left by an update");
            }
        }
    }

    /// Once this start is done (its work started, its tray icon added):
    /// deletes `<stem>.old.exe` next to the exe, the version before the one
    /// that runs, on a thread of its own. The new version an update started
    /// first waits for the copy that started it, process `predecessor`, to
    /// end (up to [`OLD_ENDS_WITHIN`]): that copy runs from the file, and
    /// puts it back in place if this start does not get ready. Then the
    /// file is tried for up to [`OLD_DELETE_FOR`].
    pub fn delete_old(predecessor: Option<u32>) {
        let Ok(exe) = autostart::current_exe() else {
            return;
        };
        let (Some(folder), Some(running)) =
            (exe.parent(), exe.file_name().and_then(|n| n.to_str()))
        else {
            return;
        };
        if restored_name(running).is_some() {
            return;
        }
        let old_name = SwapNames::of(running).old;
        let old = folder.join(&old_name);
        if predecessor.is_none() && !old.exists() {
            return;
        }
        let spawned = thread::Builder::new()
            .name("update-tidy".to_owned())
            .spawn(move || {
                let began = Instant::now();
                if let Some(pid) = predecessor {
                    // SAFETY: plain calls; the handle is closed once used.
                    unsafe {
                        if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                            WaitForSingleObject(process, OLD_ENDS_WITHIN.as_millis() as u32);
                            let _ = CloseHandle(process);
                        }
                    }
                }
                let trying = Instant::now();
                loop {
                    match fs::remove_file(&old) {
                        Ok(()) => {
                            log!(
                                "update: deleted {old_name} ({} ms after this copy was ready)",
                                began.elapsed().as_millis()
                            );
                            return;
                        }
                        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
                        Err(e) if trying.elapsed() >= OLD_DELETE_FOR => {
                            log!(
                                "update: cannot delete {old_name}: {e}; the next start tries again"
                            );
                            return;
                        }
                        Err(_) => thread::sleep(Duration::from_millis(250)),
                    }
                }
            });
        if let Err(e) = spawned {
            log!("update: no thread to delete the version before: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text:?} does not parse"))
    }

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
    fn the_events_come_after_updated() {
        let stem = event_stem(1234, 0xabc);
        assert_eq!(stem, r"Local\wingspan-update-1234-0000000000000abc");
        assert_eq!(
            runs_event(&stem),
            r"Local\wingspan-update-1234-0000000000000abc-runs"
        );
        assert_eq!(
            ready_event(&stem),
            r"Local\wingspan-update-1234-0000000000000abc-ready"
        );
        assert_eq!(stem_pid(&stem), Some(1234));
        assert_eq!(
            updated_from(&["--handover", UPDATED_ARG, &stem]),
            Some(stem.clone())
        );
        assert_eq!(
            updated_from(&[UPDATED_ARG, &stem, "--login"]),
            Some(stem.clone())
        );
        assert_eq!(updated_from(&["--handover"]), None);
        assert_eq!(updated_from(&["--handover", UPDATED_ARG]), None);
        // Only an update's events are set, never one named otherwise.
        assert_eq!(updated_from(&[UPDATED_ARG, r"Global\something"]), None);
        assert_eq!(updated_from(&[UPDATED_ARG, "--login"]), None);
        assert_eq!(
            updated_from(&[UPDATED_ARG, r"Local\wingspan-update-x-1"]),
            None
        );
        let nothing: [&str; 0] = [];
        assert_eq!(updated_from(&nothing), None);
    }

    #[test]
    fn a_failed_start_is_handed_to_the_version_before() {
        for not_ready in [
            NotReady::Ended(Some(4)),
            NotReady::Ended(Some(-1_073_741_819)),
            NotReady::Ended(None),
            NotReady::Late,
        ] {
            let args = failed_args(&v("9.9.9"), not_ready);
            let mut line = vec!["--handover"];
            line.extend(args.iter().map(String::as_str));
            assert_eq!(failed_from(&line), Some((v("9.9.9"), not_ready)));
        }
        assert_eq!(
            failed_args(&v("9.9.9"), NotReady::Ended(Some(4))),
            [FAILED_ARG, "9.9.9", "4"].map(str::to_owned)
        );
        assert_eq!(failed_from(&["--handover"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "9.9.9"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "nine", "4"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "9.9.9", "soon"]), None);
    }

    #[test]
    fn not_ready_says_how() {
        assert_eq!(
            NotReady::Ended(Some(4)).refusal().sentence(),
            "The new version did not start (it ended with exit code 4 before it was ready)."
        );
        assert_eq!(
            NotReady::Ended(Some(-1_073_741_819)).refusal().sentence(),
            "The new version did not start (it ended with exit code 0xC0000005 before it was ready)."
        );
        assert_eq!(
            NotReady::Late.refusal().sentence(),
            "The new version did not start (it was not ready within 60 s)."
        );
        assert_eq!(exit_code_text(3), "exit code 3");
    }
}
