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
//!    runs on as before (`install` fails with [`Refusal::DidNotStart`]). If
//!    a rename of that roll-back gives up (each is tried for
//!    [`ROLL_BACK_FOR`]), `install` fails with [`Refusal::NotBack`]: this
//!    copy then quits and starts `wingspan.old.exe` again (see
//!    [`start_old`]), which puts itself back and tells the user.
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
//! A quit once the swap has begun (its first write in the exe's folder)
//! waits until wingspan's window has handled what came of it (see
//! [`close_swaps`], `update::puts_off_quit`); before that only memory holds
//! the update, and a quit ends the process at once. The end of the session
//! undoes a swap under way first (see [`stop_swap`]). Neither cuts the swap
//! or its roll-back short.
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
//!
//! ## Wire contract: never change
//!
//! These strings pass between versions: a version that installs an update
//! starts the next one and waits on it, and every released version stays
//! in use somewhere, so 0.1.0 and every later version must find them as
//! they are. Renaming one makes every update from an older version roll
//! back, or be refused, for good. `the_wire_contract_never_changes` pins
//! them as written here, and `the_release_side_signs_what_wingspan_expects`
//! reads the release workflow and `task release:check`.
//!
//! - `--handover --updated <stem>`: how the new version is started
//!   (`autostart::HANDOVER_ARG`, [`UPDATED_ARG`]).
//! - `Local\wingspan-update-<pid>-<nonce>-runs` and `…-ready`, `<nonce>`
//!   16 lower-case hex digits: the events it sets ([`event_stem`]).
//! - `Local\wingspan-single-instance`: the mutex it waits for
//!   ([`INSTANCE_MUTEX`]).
//! - `--handover --update-failed <X.Y.Z> <how>`, `<how>` an exit code or
//!   `ended`, `late`, `silent`, `not-started`, `unwatched`, `not-placed`:
//!   the version before, started again ([`failed_args`]; today it starts
//!   itself so, and it is kept as fixed as the rest).
//! - `wingspan.exe` and `wingspan.exe.minisig` under
//!   `https://github.com/isarns/wingspan/releases/download/vX.Y.Z/`: the
//!   release's files (`update::EXE_NAME`, `update::SIG_NAME`).
//! - `https://github.com/isarns/wingspan/releases/latest`, read from its
//!   redirect to `…/releases/tag/vX.Y.Z` (`update::latest_from_answer`).
//! - The signed trusted comment `wingspan vX.Y.Z wingspan.exe
//!   x86_64-pc-windows-msvc` (`update::expected_comment`), which
//!   `.github/workflows/release.yml` signs and `task release:check` checks.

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

/// The single-instance mutex (PRD section 6: one copy only), which the new
/// version an update started waits for.
pub const INSTANCE_MUTEX: &str = r"Local\wingspan-single-instance";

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

/// How long each rename that puts the version before back is tried (Windows
/// may hold an exe a process just ran from: once measured at 13 s in the
/// test VM). Giving up there leaves the wrong exe in place, so it tries far
/// longer than the swap's other steps.
const ROLL_BACK_FOR: Duration = Duration::from_secs(30);

/// How long, when the session ends during a swap, the swap may take to be
/// undone before wingspan lets the session end (Windows waits a few seconds
/// for a program before it offers to end it).
pub const UNDO_AT_SESSION_END_WITHIN: Duration = Duration::from_secs(5);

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

/// How an update's new version failed, as the version before, started
/// again, is told (see [`failed_args`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Its process ended before it was ready, with this exit code if
    /// Windows said one.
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

/// The arguments (after `--handover`) the version before is started with
/// again when `version` failed so.
pub fn failed_args(version: &Version, failure: Failure) -> [String; 3] {
    [FAILED_ARG.to_owned(), version.to_string(), failure.word()]
}

/// What [`failed_args`] in `args` say, if they are there and readable.
pub fn failed_from(args: &[impl AsRef<OsStr>]) -> Option<(Version, Failure)> {
    let at = args.iter().position(|arg| arg.as_ref() == FAILED_ARG)?;
    let version = Version::parse(args.get(at + 1)?.as_ref().to_str()?)?;
    let failure = Failure::parse(args.get(at + 2)?.as_ref().to_str()?)?;
    Some((version, failure))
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
        Failure, OLD_DELETE_FOR, OLD_ENDS_WITHIN, READY_WITHIN, ROLL_BACK_FOR, RUNS_WITHIN,
        SwapNames, UPDATED_ARG, event_stem, exit_code_text, failed_args, ready_event,
        restored_name, runs_event,
    };
    use crate::autostart::{self, retrying, retrying_for};
    use crate::log;

    /// How long a new version that did not start may take to end once it
    /// is told to.
    const END_WITHIN: Duration = Duration::from_secs(5);

    /// Whether a swap may begin, has begun, or may never begin (see
    /// [`SWAP`]).
    const FREE: u8 = 0;
    const BEGUN: u8 = 1;
    const CLOSED: u8 = 2;

    /// The swap: [`FREE`] (none under way; one may begin), [`BEGUN`] (from
    /// the first write in the exe's folder until wingspan's window has
    /// handled what came of it: see [`swap_handled`]), or [`CLOSED`]
    /// (wingspan quits, or the session ends: none begins any more). Until
    /// the swap begins, only memory holds the update, and a quit may end
    /// the process at once (see [`close_swaps`]).
    static SWAP: AtomicU8 = AtomicU8::new(FREE);

    /// The swap's files are being changed or put back: from the moment it
    /// begins until [`install`] returns (see [`stop_swap`]).
    static SWAPPING: AtomicBool = AtomicBool::new(false);

    /// The session ends: a swap under way is undone at once (see
    /// [`stop_swap`]).
    static STOP: AtomicBool = AtomicBool::new(false);

    /// This is the new version an update started, and it has said it runs
    /// but not yet that it is ready (see [`say_runs`], [`say_ready`]).
    static UNREADY: AtomicBool = AtomicBool::new(false);

    /// Marks the swap's files as being changed while it lives (see
    /// [`SWAPPING`]).
    struct Swapping;

    impl Swapping {
        /// The swap begins, unless wingspan quits (see [`close_swaps`]).
        fn begin() -> Option<Swapping> {
            // Set first, so that whoever finds the swap begun (see
            // `stop_swap`) also finds its files being changed.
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

    /// wingspan quits: true if no swap has begun (and none ever will: the
    /// process may end now, taking the worker with it, whatever it is
    /// downloading or checking); false if one has begun, and the quit must
    /// wait until wingspan's window has handled what came of it (see
    /// [`swap_handled`]).
    pub fn close_swaps() -> bool {
        matches!(
            SWAP.compare_exchange(FREE, CLOSED, Ordering::SeqCst, Ordering::SeqCst),
            Ok(_) | Err(CLOSED)
        )
    }

    /// Whether a swap has begun and wingspan's window has not handled what
    /// came of it yet (see [`SWAP`]): the exe this wingspan was started from
    /// may be the new version then. From any thread.
    pub fn swap_begun() -> bool {
        SWAP.load(Ordering::SeqCst) == BEGUN
    }

    /// Whether this is the new version an update started and it has not
    /// said it is ready yet (see [`say_runs`]). From any thread.
    pub fn unready() -> bool {
        UNREADY.load(Ordering::SeqCst)
    }

    /// wingspan's window has handled what came of the swap (the new
    /// version runs, or the version before is back, or is to be started
    /// again): a quit need not wait for it any more.
    pub fn swap_handled() {
        let _ = SWAP.compare_exchange(BEGUN, FREE, Ordering::SeqCst, Ordering::SeqCst);
    }

    /// The session ends (`WM_ENDSESSION`): if a swap is under way, it is
    /// told to stop (the new version is ended and the version before put
    /// back in its place), and this waits up to `limit` for that. A swap
    /// not yet begun never begins.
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

    /// What [`wait_for`] saw.
    enum Seen {
        /// The event was set.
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

    /// Waits up to `limit` for `event` to be set or for `child` to end, in
    /// steps of a quarter second, so that the end of the session (see
    /// [`stop_swap`]) is seen too.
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

    impl HandOver {
        /// The version handed over to.
        pub fn version(&self) -> Version {
            self.version
        }
    }

    /// Installs `verified_exe`, the exact bytes `verify` took for
    /// `version`, in place of the running exe, and starts it (see the
    /// module's text). Blocking (on the update's worker thread): it returns
    /// once the new version says it runs (step 1; then this wingspan must
    /// quit and hand the result to [`wait_until_ready`]), or once
    /// everything is as it was before (the error says why), or, if the
    /// version before could not be put back under its name,
    /// [`Refusal::NotBack`]: then this wingspan must quit and start
    /// `wingspan.old.exe` again (see [`start_old`]), which puts itself back.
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
        // From its first write on, a quit waits for the swap (see
        // `close_swaps`), and the end of the session undoes it (see
        // `stop_swap`); once either has come, it never begins.
        let Some(_swapping) = Swapping::begin() else {
            return Err(Refusal::NotPlaced("wingspan quits".to_owned()));
        };
        log!("update: writing v{version} to {}", new.display());
        write_checked(&new, verified_exe)?;
        if let Err(e) = retrying(|| rename(&exe, &old, false)) {
            let _ = fs::remove_file(&new);
            return Err(not_placed(&e, &format!("{exe_name} to {}", names.old)));
        }
        if let Err(e) = retrying(|| rename(&new, &exe, false)) {
            let _ = fs::remove_file(&new);
            return match retrying_for(ROLL_BACK_FOR, || rename(&old, &exe, false)) {
                Ok(()) => {
                    log!("update: {} is {exe_name} again", names.old);
                    Err(not_placed(&e, &format!("{} to {exe_name}", names.new)))
                }
                Err(back) => {
                    log!(
                        "update: rename {} to {exe_name}: {e}; and {} cannot be renamed back: {back}",
                        names.new,
                        names.old
                    );
                    Err(Refusal::NotBack(Failure::NotPlaced))
                }
            };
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
    /// sets once it is ready (step 2). The error says why it did not, and
    /// how, for the version before (see [`Failure`]); the new process has
    /// then ended.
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
    /// update failed (see [`start_old`]); then this copy may end.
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

    /// Gives up on the new version: ends it, and puts the version before
    /// back (see [`roll_back`]). `Ok` with the exe's path once it is back
    /// under its name; `Err` with the path of `wingspan.old.exe` if it is
    /// not.
    pub fn abandon(mut hand_over: HandOver) -> Result<PathBuf, PathBuf> {
        end(&mut hand_over.child);
        match roll_back(&hand_over.exe, &hand_over.old, &hand_over.failed) {
            Restored::InPlace => Ok(hand_over.exe),
            Restored::AsOld => Err(hand_over.old),
        }
    }

    /// Starts the version before again, from `exe` (its own name, or
    /// `wingspan.old.exe`, which then puts itself back), after `version`
    /// failed so: it tells the user (see `update::started`).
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

    /// Where [`roll_back`] left the version before.
    enum Restored {
        /// Under its name again.
        InPlace,
        /// Still as `wingspan.old.exe`.
        AsOld,
    }

    /// Puts the version before back at `exe`: the new one, which did not
    /// start, goes to `failed` (a rename works even while Windows still
    /// holds the file of a process that is ending), `old` back to `exe`,
    /// each tried for up to [`ROLL_BACK_FOR`]; then `failed` is deleted if
    /// it can be (else the next start does).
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
    /// first of the events of `stem` (see [`install`]). Until it says it is
    /// ready, it has not proven itself (see [`unready`]).
    pub fn say_runs(stem: &str) {
        UNREADY.store(true, Ordering::SeqCst);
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
        UNREADY.store(false, Ordering::SeqCst);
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

    /// What the swap counts on, checked against the Windows the tests run
    /// on (CI's, the test VM's; research §5): a running exe can be renamed,
    /// but not opened for writing, deleted, or replaced by a rename. If
    /// Windows ever changes that, this fails before an update does.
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

    // ---------------------------------------------------- wire contract

    /// The module's "Wire contract: never change", as literals: a test
    /// that compared the constants with themselves would pass a rename.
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

    /// The release workflow signs, and checks, the trusted comment that
    /// `update::expected_comment` wants, and `task release:check` checks
    /// the same: each spells it with the tag (`vX.Y.Z`) in a shell
    /// variable, so with the variable put in, each must be exactly what
    /// wingspan compares a signature's comment with.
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
