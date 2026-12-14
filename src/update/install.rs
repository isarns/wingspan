//! Update install (PRD section 7); never change a string `the_wire_contract_never_changes` pins.

use std::ffi::OsStr;
use std::time::Duration;

use super::{Refusal, Version};

/// Then the event stem: it says it runs, waits for the mutex ([`MUTEX_WITHIN`]), then says ready.
pub const UPDATED_ARG: &str = "--updated";

/// Restarts the version before after the new one was not ready; that copy tells the user.
pub const FAILED_ARG: &str = "--update-failed";

const EVENT_PREFIX: &str = r"Local\wingspan-update-";

/// One copy only (PRD section 6); the new version an update started waits for it.
pub const INSTANCE_MUTEX: &str = r"Local\wingspan-single-instance";

pub const RUNS_WITHIN: Duration = Duration::from_secs(30);

/// Generous: rolling back a slow healthy start is worse (after an Explorer restart: 30 to 40 s).
pub const READY_WITHIN: Duration = Duration::from_secs(60);

/// Rule 8's leaves may each wait on a desktop switch, which a starved Explorer stretches out.
pub const MUTEX_WITHIN: Duration = Duration::from_secs(5 * 60);

/// The files an update works with, next to the running exe `<stem>.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapNames {
    /// The verified exe while it is written: `<stem>.exe.update`.
    pub new: String,
    /// The version before, until the new one has started: `<stem>.old.exe`.
    pub old: String,
    /// A new version that did not start, on its way out: `<stem>.failed.exe`.
    pub failed: String,
}

impl SwapNames {
    /// Its `.exe`, in any letter case, is not part of the stem.
    pub fn of(exe: &str) -> SwapNames {
        let stem = without_suffix(exe, ".exe").unwrap_or(exe);
        SwapNames {
            new: format!("{exe}.update"),
            old: format!("{stem}.old.exe"),
            failed: format!("{stem}.failed.exe"),
        }
    }
}

/// `<stem>.exe` for a copy running as `<stem>.old.exe`; `None` for any other name.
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

/// `nonce` makes the names unguessable.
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

pub fn stem_pid(stem: &str) -> Option<u32> {
    let (pid, _) = stem.strip_prefix(EVENT_PREFIX)?.split_once('-')?;
    pid.parse().ok()
}

/// The stem after [`UPDATED_ARG`] in `args` (without the exe), if it is one.
pub fn updated_from(args: &[impl AsRef<OsStr>]) -> Option<String> {
    let stem = after(args, UPDATED_ARG)?.to_str()?;
    (stem.starts_with(EVENT_PREFIX) && stem_pid(stem).is_some()).then(|| stem.to_owned())
}

fn after<'a>(args: &'a [impl AsRef<OsStr>], flag: &str) -> Option<&'a OsStr> {
    let at = args.iter().position(|arg| arg.as_ref() == flag)?;
    args.get(at + 1).map(AsRef::as_ref)
}

/// How an update's new version failed, as the version before, started again, is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Ended before it was ready, with its exit code if Windows said one.
    Ended(Option<i32>),
    /// It did not say it is ready within [`READY_WITHIN`] (step 2).
    Late,
    /// It did not say it runs within [`RUNS_WITHIN`] (step 1).
    Silent,
    /// It could not be started at all.
    NotStarted,
    /// Waiting for it failed (Windows' wait itself, not the new version).
    Unwatched,
    /// Its file could not be renamed into place.
    NotPlaced,
}

impl Failure {
    /// What the user is told (see `update::failed_text`).
    pub fn refusal(&self) -> Refusal {
        let why = match self {
            Failure::Ended(Some(code)) => {
                format!(
                    "it ended with {} before it was ready",
                    exit_code_text(*code)
                )
            }
            Failure::Ended(None) => "it ended before it was ready".to_owned(),
            Failure::Late => format!("it was not ready within {} s", READY_WITHIN.as_secs()),
            Failure::Silent => format!("it did not say it runs within {} s", RUNS_WITHIN.as_secs()),
            Failure::NotStarted => "it could not be started".to_owned(),
            Failure::Unwatched => "wingspan could not wait for it".to_owned(),
            Failure::NotPlaced => return Refusal::NotPlaced("a rename failed".to_owned()),
        };
        Refusal::DidNotStart(why)
    }

    /// As an argument of [`failed_args`].
    fn word(&self) -> String {
        match self {
            Failure::Ended(Some(code)) => code.to_string(),
            Failure::Ended(None) => "ended".to_owned(),
            Failure::Late => "late".to_owned(),
            Failure::Silent => "silent".to_owned(),
            Failure::NotStarted => "not-started".to_owned(),
            Failure::Unwatched => "unwatched".to_owned(),
            Failure::NotPlaced => "not-placed".to_owned(),
        }
    }

    fn parse(word: &str) -> Option<Failure> {
        match word {
            "ended" => Some(Failure::Ended(None)),
            "late" => Some(Failure::Late),
            "silent" => Some(Failure::Silent),
            "not-started" => Some(Failure::NotStarted),
            "unwatched" => Some(Failure::Unwatched),
            "not-placed" => Some(Failure::NotPlaced),
            code => code.parse().ok().map(|code| Failure::Ended(Some(code))),
        }
    }
}

/// The arguments after `--handover` that restart the version before.
pub fn failed_args(version: &Version, failure: Failure) -> [String; 3] {
    [FAILED_ARG.to_owned(), version.to_string(), failure.word()]
}

pub fn failed_from(args: &[impl AsRef<OsStr>]) -> Option<(Version, Failure)> {
    let at = args.iter().position(|arg| arg.as_ref() == FAILED_ARG)?;
    let version = Version::parse(args.get(at + 1)?.as_ref().to_str()?)?;
    let failure = Failure::parse(args.get(at + 2)?.as_ref().to_str()?)?;
    Some((version, failure))
}

/// Small codes in decimal, a crash's large ones (`0xC0000005`) in hex.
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
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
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
        Failure, READY_WITHIN, RUNS_WITHIN, SwapNames, UPDATED_ARG, event_stem, exit_code_text,
        failed_args, ready_event, restored_name, runs_event,
    };
    use crate::autostart::{self, retrying, retrying_for};
    use crate::log;

    /// The new version waits this long for its starter to end before deleting the old exe.
    const OLD_ENDS_WITHIN: Duration = Duration::from_secs(60);

    /// A process that ended may still hold its file for a moment.
    const OLD_DELETE_FOR: Duration = Duration::from_secs(30);

    /// An ended process's exe may stay held (13 s once in the VM); giving up leaves the wrong one.
    const ROLL_BACK_FOR: Duration = Duration::from_secs(30);

    /// Windows waits only a few seconds for a program before it offers to end it.
    pub const UNDO_AT_SESSION_END_WITHIN: Duration = Duration::from_secs(5);

    /// How long a new version that did not start may take to end once told to.
    const END_WITHIN: Duration = Duration::from_secs(5);

    /// [`SWAP`]'s states.
    const FREE: u8 = 0;
    const BEGUN: u8 = 1;
    const CLOSED: u8 = 2;

    /// `BEGUN`: first write in the folder until the outcome is handled; `CLOSED`: none may begin.
    static SWAP: AtomicU8 = AtomicU8::new(FREE);

    /// Files are being changed or put back, from the swap's start until [`install`] returns.
    static SWAPPING: AtomicBool = AtomicBool::new(false);

    /// The session ends: a swap under way is undone at once.
    static STOP: AtomicBool = AtomicBool::new(false);

    /// The new version said it runs but not yet that it is ready.
    static UNREADY: AtomicBool = AtomicBool::new(false);

    /// Sets [`SWAPPING`] while it lives.
    struct Swapping;

    impl Swapping {
        /// Unless wingspan quits (see [`close_swaps`]).
        fn begin() -> Option<Swapping> {
            // First, so whoever finds the swap begun (`stop_swap`) also finds its files changing.
            SWAPPING.store(true, Ordering::SeqCst);
            if SWAP
                .compare_exchange(FREE, BEGUN, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                Some(Swapping)
            } else {
                SWAPPING.store(false, Ordering::SeqCst);
                None
            }
        }
    }

    impl Drop for Swapping {
        fn drop(&mut self) {
            SWAPPING.store(false, Ordering::SeqCst);
        }
    }

    /// True if no swap began (none will; the process may end now); false if the quit must wait.
    pub fn close_swaps() -> bool {
        matches!(
            SWAP.compare_exchange(FREE, CLOSED, Ordering::SeqCst, Ordering::SeqCst),
            Ok(_) | Err(CLOSED)
        )
    }

    /// The exe this wingspan started from may then be the new version; from any thread.
    pub fn swap_begun() -> bool {
        SWAP.load(Ordering::SeqCst) == BEGUN
    }

    /// From any thread.
    pub fn unready() -> bool {
        UNREADY.load(Ordering::SeqCst)
    }

    /// A quit need not wait for the swap any more.
    pub fn swap_handled() {
        let _ = SWAP.compare_exchange(BEGUN, FREE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// Tells a swap under way to undo itself, waiting up to `limit`; one not yet begun never will.
    pub fn stop_swap(limit: Duration) {
        STOP.store(true, Ordering::SeqCst);
        if close_swaps() || !SWAPPING.load(Ordering::SeqCst) {
            return;
        }
        log!("update: the session ends during the swap; it is undone first");
        let give_up = Instant::now() + limit;
        while SWAPPING.load(Ordering::SeqCst) && Instant::now() < give_up {
            thread::sleep(Duration::from_millis(50));
        }
        if SWAPPING.load(Ordering::SeqCst) {
            log!(
                "update: the swap is still being undone after {} s; the session ends anyway",
                limit.as_secs()
            );
        }
    }

    /// So that [`retrying`] can tell a file in use or denied from the rest.
    fn io_error(e: &windows::core::Error) -> io::Error {
        let code = e.code().0 as u32;
        if code & 0xFFFF_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            io::Error::other(e.to_string())
        }
    }

    /// Written through to disk before it returns; a file at `to` makes it fail unless `replace`.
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

    // SAFETY: kernel handles work from any thread; this one only moves worker to window thread.
    unsafe impl Send for Owned {}

    enum Seen {
        Set,
        /// The process ended, with this exit code if Windows said one.
        Ended(Option<i32>),
        /// Neither, within the time given.
        TimedOut,
        /// The session ends (see [`stop_swap`]).
        Stopped,
        /// The wait itself failed; why.
        Failed(String),
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle this owns, closed once.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// In quarter-second steps, so the end of the session (see [`stop_swap`]) is seen too.
    fn wait_for(event: &Owned, child: &mut Child, limit: Duration) -> Seen {
        let handles = [event.0, HANDLE(child.as_raw_handle())];
        let give_up = Instant::now() + limit;
        loop {
            if STOP.load(Ordering::SeqCst) {
                return Seen::Stopped;
            }
            let left = give_up.saturating_duration_since(Instant::now());
            let step = left.min(Duration::from_millis(250));
            // SAFETY: both handles stay open for the call.
            let waited: WAIT_EVENT =
                unsafe { WaitForMultipleObjects(&handles, false, step.as_millis() as u32) };
            if waited == WAIT_OBJECT_0 {
                return Seen::Set;
            }
            if waited.0 == WAIT_OBJECT_0.0 + 1 {
                return Seen::Ended(ended_code(child));
            }
            if waited != WAIT_TIMEOUT {
                return Seen::Failed(windows::core::Error::from_win32().to_string());
            }
            if left.is_zero() {
                return Seen::TimedOut;
            }
        }
    }

    fn ended_code(child: &mut Child) -> Option<i32> {
        child
            .try_wait()
            .ok()
            .flatten()
            .and_then(|status| status.code())
    }

    /// A new version that says it runs (step 1), not yet that it is ready (step 2).
    pub struct HandOver {
        version: Version,
        child: Child,
        ready: Owned,
        exe: PathBuf,
        old: PathBuf,
        failed: PathBuf,
    }

    impl HandOver {
        pub fn version(&self) -> Version {
            self.version
        }
    }

    /// Blocks until the new version runs, all is as before (an error), or [`Refusal::NotBack`].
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
            // The copy an earlier update kept (startup repair left it so: see `tidy_at_start`).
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
        // After its first write a quit waits and a session end undoes it; then none begins.
        let Some(_swapping) = Swapping::begin() else {
            return Err(Refusal::NotPlaced("wingspan quits".to_owned()));
        };
        log!("update: writing v{version} to {}", new.display());
        write_checked(&new, verified_exe)?;
        put_in_place(&exe, &new, &old)?;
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
            Err((why, failure)) => {
                log!(
                    "update: v{version} did not start: {why}; the version before goes back in its place"
                );
                match roll_back(&exe, &old, &failed) {
                    Restored::InPlace => Err(Refusal::DidNotStart(why)),
                    Restored::AsOld => Err(Refusal::NotBack(failure)),
                }
            }
        }
    }

    /// `old` becomes a second name of `exe` first, so a kill at any moment leaves an exe at `exe`.
    fn put_in_place(exe: &Path, new: &Path, old: &Path) -> Result<(), Refusal> {
        let (exe_name, new_name, old_name) = (name_of(exe), name_of(new), name_of(old));
        match fs::hard_link(exe, old) {
            // std renames with POSIX semantics: they replace a running exe that has another name.
            Ok(()) => match retrying(|| fs::rename(new, exe)) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    log!("update: {new_name} cannot replace {exe_name} ({e}); two renames instead");
                    if let Err(e) = retrying(|| fs::remove_file(old)) {
                        let _ = fs::remove_file(new);
                        return Err(Refusal::NotPlaced(format!("delete {old_name}: {e}")));
                    }
                }
            },
            Err(e) => {
                log!("update: {exe_name} cannot get a second name ({e}); two renames instead")
            }
        }
        if let Err(e) = retrying(|| rename(exe, old, false)) {
            let _ = fs::remove_file(new);
            return Err(not_placed(&e, &format!("{exe_name} to {old_name}")));
        }
        let Err(e) = retrying(|| rename(new, exe, false)) else {
            return Ok(());
        };
        let _ = fs::remove_file(new);
        match retrying_for(ROLL_BACK_FOR, || rename(old, exe, false)) {
            Ok(()) => {
                log!("update: {old_name} is {exe_name} again");
                Err(not_placed(&e, &format!("{new_name} to {exe_name}")))
            }
            Err(back) => {
                log!(
                    "update: rename {new_name} to {exe_name}: {e}; and {old_name} cannot be renamed back: {back}"
                );
                Err(Refusal::NotBack(Failure::NotPlaced))
            }
        }
    }

    fn not_placed(e: &io::Error, what: &str) -> Refusal {
        if e.kind() == io::ErrorKind::PermissionDenied {
            Refusal::NotWritable
        } else {
            Refusal::NotPlaced(format!("rename {what}: {e}"))
        }
    }

    /// Read back through the same exclusive handle; deleted again if any step fails.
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
            // Else power lost after the renames can leave an empty exe: disks keep names, not data.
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

    /// std seeds hash keys from system randomness, so an empty hasher's output is unguessable.
    fn fresh_stem() -> String {
        event_stem(
            std::process::id(),
            RandomState::new().build_hasher().finish(),
        )
    }

    /// Manual-reset; an error if the name is taken already.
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

    /// Its process and the ready event; on error the new process has ended (see [`Failure`]).
    fn start_and_wait(exe: &Path, version: &Version) -> Result<(Child, Owned), (String, Failure)> {
        let not_started = |why: String| (why, Failure::NotStarted);
        let stem = fresh_stem();
        let runs = create_event(&runs_event(&stem)).map_err(not_started)?;
        let ready = create_event(&ready_event(&stem)).map_err(not_started)?;
        let mut child = autostart::start_handover(exe, &[UPDATED_ARG, &stem])
            .map_err(|e| not_started(format!("Windows did not start it: {e}")))?;
        let pid = child.id();
        log!(
            "update: started {} (pid {pid}); waiting up to {} s for it to say it runs",
            exe.display(),
            RUNS_WITHIN.as_secs()
        );
        let failed = match wait_for(&runs, &mut child, RUNS_WITHIN) {
            Seen::Set => {
                log!("update: v{version} (pid {pid}) says it runs");
                return Ok((child, ready));
            }
            Seen::Ended(code) => {
                let why = match code {
                    Some(code) => format!("it ended with {}", exit_code_text(code)),
                    None => "it ended".to_owned(),
                };
                return Err((why, Failure::Ended(code)));
            }
            Seen::TimedOut => (
                format!("it did not say it runs within {} s", RUNS_WITHIN.as_secs()),
                Failure::Silent,
            ),
            Seen::Stopped => ("the session ends".to_owned(), Failure::NotStarted),
            Seen::Failed(e) => (format!("waiting for it failed: {e}"), Failure::Unwatched),
        };
        end(&mut child);
        Err(failed)
    }

    fn end(child: &mut Child) {
        let _ = child.kill();
        // SAFETY: the handle belongs to `child`, which outlives the call.
        unsafe {
            WaitForSingleObject(HANDLE(child.as_raw_handle()), END_WITHIN.as_millis() as u32)
        };
    }

    /// Step 2, once this window is gone: not ready in time means roll back and restart the old one.
    pub fn wait_until_ready(mut hand_over: HandOver) {
        let (version, pid) = (hand_over.version, hand_over.child.id());
        log!(
            "update: waiting up to {} s for v{version} (pid {pid}) to be ready",
            READY_WITHIN.as_secs()
        );
        let failure = match wait_for(&hand_over.ready, &mut hand_over.child, READY_WITHIN) {
            Seen::Set => {
                log!("update: v{version} (pid {pid}) is ready; this copy ends");
                return;
            }
            Seen::Ended(code) => Failure::Ended(code),
            Seen::TimedOut | Seen::Stopped => Failure::Late,
            Seen::Failed(e) => {
                log!("update: waiting for v{version} (pid {pid}) failed: {e}");
                Failure::Unwatched
            }
        };
        let refusal = failure.refusal();
        log!(
            "update: v{version} (pid {pid}) is not ready ({}): {}; the version before goes back in its place",
            refusal.code(),
            refusal.sentence()
        );
        let start = match abandon(hand_over) {
            Ok(exe) => exe,
            // Started, it puts itself in its place (see `tidy_at_start`).
            Err(old) => old,
        };
        start_old(&start, &version, failure);
    }

    /// `Ok`: the exe's path, back under its name; `Err`: `wingspan.old.exe`'s path, still there.
    pub fn abandon(mut hand_over: HandOver) -> Result<PathBuf, PathBuf> {
        end(&mut hand_over.child);
        match roll_back(&hand_over.exe, &hand_over.old, &hand_over.failed) {
            Restored::InPlace => Ok(hand_over.exe),
            Restored::AsOld => Err(hand_over.old),
        }
    }

    /// From its own name, or `wingspan.old.exe`, which then puts itself back; it tells the user.
    pub fn start_old(exe: &Path, version: &Version, failure: Failure) {
        let args = failed_args(version, failure);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match autostart::start_handover(exe, &args) {
            Ok(child) => log!(
                "update: started the version before again: {} (pid {})",
                exe.display(),
                child.id()
            ),
            Err(e) => log!(
                "update: cannot start the version before again ({}): {e}",
                exe.display()
            ),
        }
    }

    enum Restored {
        /// Under its name again.
        InPlace,
        /// Still as `wingspan.old.exe`.
        AsOld,
    }

    /// New exe to `failed` first: a rename works while Windows holds an ending process's file.
    fn roll_back(exe: &Path, old: &Path, failed: &Path) -> Restored {
        let (exe_name, old_name) = (name_of(exe), name_of(old));
        if let Err(e) = retrying_for(ROLL_BACK_FOR, || rename(exe, failed, true)) {
            log!(
                "update: cannot roll back: rename {exe_name} to {}: {e}; {exe_name} stays the version that did not start, and the version before is {old_name}",
                name_of(failed)
            );
            return Restored::AsOld;
        }
        let restored = match retrying_for(ROLL_BACK_FOR, || rename(old, exe, false)) {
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

    /// Created by the copy that started this one.
    fn set_event(name: &str) -> windows::core::Result<()> {
        // SAFETY: plain calls; the name outlives them, and the handle is closed once used.
        unsafe {
            OpenEventW(EVENT_MODIFY_STATE, false, &HSTRING::from(name)).and_then(|event| {
                let set = SetEvent(event);
                let _ = CloseHandle(event);
                set
            })
        }
    }

    /// Until it says it is ready, it has not proven itself (see [`unready`]).
    pub fn say_runs(stem: &str) {
        UNREADY.store(true, Ordering::SeqCst);
        match set_event(&runs_event(stem)) {
            Ok(()) => log!("hand-over: this copy told the update that started it that it runs"),
            Err(e) => {
                log!("hand-over: cannot tell the update that started this copy that it runs: {e}")
            }
        }
    }

    /// Once its full start is done (step 2).
    pub fn say_ready(stem: &str) {
        match set_event(&ready_event(stem)) {
            Ok(()) => log!("hand-over: this copy told the update that started it that it is ready"),
            Err(e) => log!(
                "hand-over: cannot tell the update that started this copy that it is ready: {e}"
            ),
        }
        UNREADY.store(false, Ordering::SeqCst);
    }

    /// A copy running as `<stem>.old.exe` puts itself back if `<stem>.exe` is missing or `failed`.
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
            if let Err(e) = retrying_for(ROLL_BACK_FOR, || {
                rename(&target, &folder.join(&names.failed), true)
            }) {
                log!(
                    "update: {proper} is the version that did not get ready, and it cannot be moved away: {e}; this copy runs on as {running}"
                );
                return;
            }
        }
        match retrying_for(ROLL_BACK_FOR, || rename(&exe, &target, false)) {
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

    /// Deletes the new file and a version that did not start.
    fn tidy(folder: &Path, exe_name: &str) {
        let names = SwapNames::of(exe_name);
        for leftover in [&names.new, &names.failed] {
            if fs::remove_file(folder.join(leftover)).is_ok() {
                log!("update: deleted {leftover}, left by an update");
            }
        }
    }

    /// Waits for `predecessor` to end first: it runs from that file and puts it back if this fails.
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

    /// The swap counts on it: a running exe can be renamed, not written, deleted or renamed over.
    #[cfg(test)]
    mod probe {
        use std::fs;
        use std::io;
        use std::process::{Command, Stdio};

        use super::rename;

        #[test]
        fn a_running_exe_can_be_renamed_and_nothing_else() {
            let dir = std::env::temp_dir().join(format!("wingspan-probe-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("probe folder");
            let exe = dir.join("probe.exe");
            let system = std::env::var_os("SystemRoot").expect("SystemRoot");
            fs::copy(
                std::path::Path::new(&system).join(r"System32\cmd.exe"),
                &exe,
            )
            .expect("copy cmd.exe");
            // It waits for input that never comes: it runs until killed.
            let mut running = Command::new(&exe)
                .args(["/d", "/k"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start the probe exe");
            std::thread::sleep(std::time::Duration::from_millis(500));
            let other = dir.join("other.exe");
            fs::write(&other, b"another exe").expect("write another file");
            let moved = dir.join("probe.old.exe");

            let written = fs::OpenOptions::new().write(true).open(&exe);
            let deleted = fs::remove_file(&exe);
            let replaced = rename(&other, &exe, true);
            let renamed = rename(&exe, &moved, false);

            let _ = running.kill();
            let _ = running.wait();
            let _ = fs::remove_dir_all(&dir);
            assert!(
                written.is_err(),
                "a running exe could be opened for writing"
            );
            assert!(deleted.is_err(), "a running exe could be deleted");
            assert!(replaced.is_err(), "a rename could replace a running exe");
            assert!(
                renamed.is_ok(),
                "a running exe could not be renamed: {:?}",
                renamed.err().map(|e: io::Error| e.to_string())
            );
        }

        /// `put_in_place`, and the start after a kill between its link and its rename, count on it.
        #[test]
        fn a_running_exe_with_a_second_name_loses_either_name() {
            let dir = std::env::temp_dir().join(format!("wingspan-link-{}", std::process::id()));
            fs::create_dir_all(&dir).expect("probe folder");
            let exe = dir.join("probe.exe");
            let system = std::env::var_os("SystemRoot").expect("SystemRoot");
            fs::copy(
                std::path::Path::new(&system).join(r"System32\cmd.exe"),
                &exe,
            )
            .expect("copy cmd.exe");
            let mut running = Command::new(&exe)
                .args(["/d", "/k"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start the probe exe");
            std::thread::sleep(std::time::Duration::from_millis(500));
            let (second, other) = (dir.join("probe.old.exe"), dir.join("other.exe"));
            fs::write(&other, b"another exe").expect("write another file");

            let unlinked = fs::hard_link(&exe, &second).and_then(|()| fs::remove_file(&second));
            let refused = rename(&other, &exe, true);
            let replaced = fs::hard_link(&exe, &second).and_then(|()| fs::rename(&other, &exe));
            let now = fs::read(&exe).ok();
            let still = running.try_wait().ok().flatten().is_none();

            let _ = running.kill();
            let _ = running.wait();
            let _ = fs::remove_dir_all(&dir);
            assert!(
                unlinked.is_ok(),
                "a second name of a running exe could not be deleted: {unlinked:?}"
            );
            assert!(refused.is_err(), "a running exe was renamed over");
            assert!(
                replaced.is_ok(),
                "a running exe with a second name could not be renamed over: {replaced:?}"
            );
            assert_eq!(now.as_deref(), Some(&b"another exe"[..]));
            assert!(still, "the probe exe ended");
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
        for failure in [
            Failure::Ended(Some(4)),
            Failure::Ended(Some(-1_073_741_819)),
            Failure::Ended(None),
            Failure::Late,
            Failure::Silent,
            Failure::NotStarted,
            Failure::Unwatched,
            Failure::NotPlaced,
        ] {
            let args = failed_args(&v("9.9.9"), failure);
            let mut line = vec!["--handover"];
            line.extend(args.iter().map(String::as_str));
            assert_eq!(failed_from(&line), Some((v("9.9.9"), failure)));
        }
        assert_eq!(
            failed_args(&v("9.9.9"), Failure::Ended(Some(4))),
            [FAILED_ARG, "9.9.9", "4"].map(str::to_owned)
        );
        assert_eq!(failed_from(&["--handover"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "9.9.9"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "nine", "4"]), None);
        assert_eq!(failed_from(&[FAILED_ARG, "9.9.9", "soon"]), None);
    }

    #[test]
    fn a_failure_says_how() {
        assert_eq!(
            Failure::Ended(Some(4)).refusal().sentence(),
            "The new version did not start (it ended with exit code 4 before it was ready)."
        );
        assert_eq!(
            Failure::Ended(Some(-1_073_741_819)).refusal().sentence(),
            "The new version did not start (it ended with exit code 0xC0000005 before it was ready)."
        );
        assert_eq!(
            Failure::Late.refusal().sentence(),
            "The new version did not start (it was not ready within 60 s)."
        );
        assert_eq!(
            Failure::Silent.refusal().sentence(),
            "The new version did not start (it did not say it runs within 30 s)."
        );
        assert_eq!(
            Failure::Unwatched.refusal().sentence(),
            "The new version did not start (wingspan could not wait for it)."
        );
        assert_eq!(
            Failure::NotPlaced.refusal().sentence(),
            "The new version could not be put in place (a rename failed)."
        );
        assert_eq!(exit_code_text(3), "exit code 3");
    }

    /// Released versions update through these: literals, so a rename fails here, not in the field.
    #[test]
    fn the_wire_contract_never_changes() {
        use crate::update::{
            EXE_NAME, RELEASES, SIG_NAME, download_url, expected_comment, latest_from_answer,
            latest_url,
        };

        // How the new version is started, and the events it sets.
        assert_eq!(crate::autostart::HANDOVER_ARG, "--handover");
        assert_eq!(UPDATED_ARG, "--updated");
        let stem = event_stem(4242, 0x0123_4567_89ab_cdef);
        assert_eq!(stem, r"Local\wingspan-update-4242-0123456789abcdef");
        assert_eq!(
            runs_event(&stem),
            r"Local\wingspan-update-4242-0123456789abcdef-runs"
        );
        assert_eq!(
            ready_event(&stem),
            r"Local\wingspan-update-4242-0123456789abcdef-ready"
        );
        assert_eq!(
            updated_from(&[
                "--handover",
                "--updated",
                r"Local\wingspan-update-4242-0123456789abcdef"
            ]),
            Some(r"Local\wingspan-update-4242-0123456789abcdef".to_owned())
        );
        assert_eq!(INSTANCE_MUTEX, r"Local\wingspan-single-instance");

        // The version before, started again.
        assert_eq!(FAILED_ARG, "--update-failed");
        for (failure, how) in [
            (Failure::Ended(Some(4)), "4"),
            (Failure::Ended(Some(-1_073_741_819)), "-1073741819"),
            (Failure::Ended(None), "ended"),
            (Failure::Late, "late"),
            (Failure::Silent, "silent"),
            (Failure::NotStarted, "not-started"),
            (Failure::Unwatched, "unwatched"),
            (Failure::NotPlaced, "not-placed"),
        ] {
            assert_eq!(
                failed_args(&v("0.2.0"), failure),
                ["--update-failed", "0.2.0", how].map(str::to_owned)
            );
            assert_eq!(
                failed_from(&["--handover", "--update-failed", "0.2.0", how]),
                Some((v("0.2.0"), failure))
            );
        }

        // Where releases come from, and what they hold.
        assert_eq!(RELEASES, "https://github.com/isarns/wingspan");
        assert_eq!(EXE_NAME, "wingspan.exe");
        assert_eq!(SIG_NAME, "wingspan.exe.minisig");
        assert_eq!(
            latest_url(RELEASES),
            "https://github.com/isarns/wingspan/releases/latest"
        );
        assert_eq!(
            latest_from_answer(
                RELEASES,
                Some("https://github.com/isarns/wingspan/releases/tag/v0.2.0")
            ),
            Ok(Some(v("0.2.0")))
        );
        assert_eq!(
            download_url(RELEASES, &v("0.2.0"), "wingspan.exe"),
            "https://github.com/isarns/wingspan/releases/download/v0.2.0/wingspan.exe"
        );
        assert_eq!(
            download_url(RELEASES, &v("0.2.0"), "wingspan.exe.minisig"),
            "https://github.com/isarns/wingspan/releases/download/v0.2.0/wingspan.exe.minisig"
        );
        assert_eq!(
            expected_comment(&v("0.2.0")),
            "wingspan v0.2.0 wingspan.exe x86_64-pc-windows-msvc"
        );
    }

    /// The double-quoted strings in `text` that start with `start`.
    fn quoted(text: &str, start: &str) -> Vec<String> {
        text.match_indices(&format!("\"{start}"))
            .filter_map(|(at, _)| {
                let rest = &text[at + 1..];
                rest.find('"').map(|end| rest[..end].to_owned())
            })
            .collect()
    }

    /// release.yml and `task release:check` spell the comment `update::expected_comment` wants.
    #[test]
    fn the_release_side_signs_what_wingspan_expects() {
        let read = |file: &str| {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
            std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        };
        let want = crate::update::expected_comment(&v("1.22.333-rc.4"));
        for (file, variable, count) in [
            // The `sign` step's `-t`, and the check after it.
            (".github/workflows/release.yml", "$TAG", 2),
            // `release:check`'s `want`.
            ("Taskfile.yml", "$tag", 1),
        ] {
            let text = read(file);
            let comments = quoted(&text, &format!("wingspan {variable} "));
            assert_eq!(
                comments.len(),
                count,
                "{file}: the trusted comments it spells: {comments:?}"
            );
            for comment in comments {
                assert_eq!(
                    comment.replace(variable, "v1.22.333-rc.4"),
                    want,
                    "{file}: {comment:?}"
                );
            }
        }
    }
}
