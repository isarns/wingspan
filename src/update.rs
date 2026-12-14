//! Updates (PRD section 7): download into memory, verify the minisign signature, swap (`install`).

use std::fmt;

use minisign_verify::{Error as SignatureError, PublicKey, Signature};

mod install;

pub use self::install::{
    FAILED_ARG, Failure, INSTANCE_MUTEX, MUTEX_WITHIN, READY_WITHIN, RUNS_WITHIN, SwapNames,
    UPDATED_ARG, event_stem, exit_code_text, failed_args, failed_from, ready_event, restored_name,
    runs_event, stem_pid, updated_from,
};
#[cfg(windows)]
pub use self::install::{
    HandOver, UNDO_AT_SESSION_END_WITHIN, close_swaps, install, say_runs, stop_swap, swap_begun,
    swap_handled, tidy_at_start, unready,
};
#[cfg(windows)]
pub use glue::*;

/// Cargo.toml's version, or a test build's `WINGSPAN_TEST_VERSION` (see build.rs).
pub const VERSION: &str = env!("WINGSPAN_VERSION");

pub const TEST_BUILD: bool = cfg!(feature = "update-test-key");

/// A test build's first log line. CI fails a build whose exe contains it.
pub const TEST_BUILD_LINE: &str = "TEST BUILD: trusts a test key";

pub const RELEASES: &str = "https://github.com/isarns/wingspan";

/// As published and as signed.
pub const EXE_NAME: &str = "wingspan.exe";

pub const SIG_NAME: &str = "wingspan.exe.minisig";

/// The target a release is built for, as signed.
pub const TARGET: &str = "x86_64-pc-windows-msvc";

/// The largest exe wingspan downloads (20 MiB; today's is about 1 MiB).
pub const MAX_EXE_BYTES: usize = 20 * 1024 * 1024;

pub const MAX_SIG_BYTES: usize = 4 * 1024;

pub const MAX_REDIRECTS: usize = 2;

/// Declared in this order so a pre-release sorts before its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    /// `-rc.N`.
    Rc(u32),
    /// The release itself.
    Final,
}

/// `X.Y.Z` or `X.Y.Z-rc.N`, shown without `v`; the derived order puts `1.0.0-rc.2` before `1.0.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    major: u32,
    minor: u32,
    patch: u32,
    pre: Pre,
}

impl Version {
    /// `X.Y.Z` or `X.Y.Z-rc.N`, with or without a `v` in front.
    pub fn parse(text: &str) -> Option<Version> {
        bare(text.strip_prefix('v').unwrap_or(text))
    }

    pub fn is_prerelease(&self) -> bool {
        matches!(self.pre, Pre::Rc(_))
    }
}

/// `X.Y.Z` or `X.Y.Z-rc.N`, without a `v`.
fn bare(text: &str) -> Option<Version> {
    let (core, pre) = match text.split_once('-') {
        None => (text, Pre::Final),
        Some((core, pre)) => (core, Pre::Rc(number(pre.strip_prefix("rc.")?)?)),
    };
    let mut parts = core.split('.');
    let version = Version {
        major: number(parts.next()?)?,
        minor: number(parts.next()?)?,
        patch: number(parts.next()?)?,
        pre,
    };
    parts.next().is_none().then_some(version)
}

/// Decimal digits only, `0` or without a leading zero, fitting in 32 bits.
fn number(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let leading_zero = text.len() > 1 && text.starts_with('0');
    if digits && !leading_zero {
        text.parse().ok()
    } else {
        None
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Pre::Rc(n) = self.pre {
            write!(f, "-rc.{n}")?;
        }
        Ok(())
    }
}

/// Always readable: build.rs checks it.
pub fn running() -> Option<Version> {
    Version::parse(VERSION)
}

/// Answers with a redirect to the latest stable release.
pub fn latest_url(base: &str) -> String {
    format!("{base}/releases/latest")
}

pub fn download_url(base: &str, version: &Version, file: &str) -> String {
    format!("{base}/releases/download/v{version}/{file}")
}

/// Only a `Location` ending in `/releases/tag/vX.Y.Z` (or `-rc.N`); `…/releases` gives `None`.
pub fn version_from_location(location: &str) -> Option<Version> {
    let (_, tag) = location.split_once("/releases/tag/")?;
    bare(tag.strip_prefix('v')?)
}

/// `Ok(None)`: no visible release (redirect to `/releases`, or 404); other addresses are errors.
pub fn latest_from_answer(base: &str, location: Option<&str>) -> Result<Option<Version>, String> {
    let Some(location) = location else {
        return Ok(None);
    };
    let releases = format!("{base}/releases");
    if location == releases {
        return Ok(None);
    }
    match location.strip_prefix(&releases) {
        Some(rest) if rest.starts_with("/tag/") => version_from_location(location)
            .map(Some)
            .ok_or_else(|| format!("the latest release's tag is not a version: {location:?}")),
        _ => Err(format!("unexpected answer: {location:?}")),
    }
}

/// A pre-release is never offered.
pub fn offer(latest: Option<Version>, running: &Version) -> Option<Version> {
    latest.filter(|v| !v.is_prerelease() && v > running)
}

/// Start at login never takes an unproven version: rolled back, the `Run` value would point at it.
pub fn start_at_login_waits(
    swap_begun: bool,
    quits_for_update: bool,
    unready: bool,
) -> Option<&'static str> {
    if swap_begun {
        Some("not while an update is being installed")
    } else if quits_for_update {
        Some("not while wingspan quits for an update")
    } else if unready {
        Some("not before this new version says it is ready")
    } else {
        None
    }
}

/// The trusted comment a release of version `v` is signed with.
pub fn expected_comment(v: &Version) -> String {
    format!("wingspan v{v} {EXE_NAME} {TARGET}")
}

/// The version a trusted comment of the expected shape names.
fn comment_version(comment: &str) -> Option<Version> {
    let version = comment
        .strip_prefix("wingspan v")?
        .strip_suffix(&format!(" {EXE_NAME} {TARGET}"))?;
    bare(version)
}

/// Why a download is not taken; nothing is ever installed after one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Not newer than the running one, or signed for such (an older release served as newer).
    NotNewer,
    Prerelease,
    /// The signature cannot be read, or does not match the file.
    BadSignature,
    /// The signature is made with a key wingspan does not trust.
    UntrustedKey,
    /// Not a kind wingspan accepts (legacy, not prehashed, or another algorithm).
    UnsupportedSignature,
    /// The signature is for another file, target or version.
    WrongComment,
    /// Over the cap it is downloaded with, in bytes ([`MAX_EXE_BYTES`] or [`MAX_SIG_BYTES`]).
    TooLarge(usize),
    /// The download ended before all of it arrived.
    Truncated,
    /// Redirected somewhere wingspan does not fetch from; its host (see [`redirect_host`]).
    Redirect(String),
    TooManyRedirects,
    /// The download did not work: no connection, a timeout, an HTTP error.
    Network(String),
    /// The folder the exe runs from cannot be written to (see `install`).
    NotWritable,
    /// An earlier update's `wingspan.old.exe` is still there and cannot be deleted, or this is it.
    Unfinished,
    /// The verified exe could not be written next to the running one or renamed into place; why.
    NotPlaced(String),
    /// The new version did not start or say it runs in time; the version before is back in place.
    DidNotStart(String),
    /// As `Failure`, but the old version is still `wingspan.old.exe` and must restart to go back.
    NotBack(Failure),
    /// wingspan runs as administrator: the new exe would start elevated from a folder others write.
    Elevated,
}

impl Refusal {
    /// A short word for the log.
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::NotNewer => "not-newer",
            Refusal::Prerelease => "pre-release",
            Refusal::BadSignature => "bad-signature",
            Refusal::UntrustedKey => "untrusted-key",
            Refusal::UnsupportedSignature => "unsupported-signature",
            Refusal::WrongComment => "wrong-file",
            Refusal::TooLarge(_) => "too-large",
            Refusal::Truncated => "truncated",
            Refusal::Redirect(_) => "redirect",
            Refusal::TooManyRedirects => "too-many-redirects",
            Refusal::Network(_) => "network",
            Refusal::NotWritable => "not-writable",
            Refusal::Unfinished => "unfinished",
            Refusal::NotPlaced(_) => "not-placed",
            Refusal::DidNotStart(_) => "did-not-start",
            Refusal::NotBack(_) => "not-back",
            Refusal::Elevated => "elevated",
        }
    }

    /// What the user is told, as one sentence.
    pub fn sentence(&self) -> String {
        match self {
            Refusal::NotNewer => "It is not newer than the version you have.".to_owned(),
            Refusal::Prerelease => "It is a pre-release.".to_owned(),
            Refusal::BadSignature => "Its signature does not match the download.".to_owned(),
            Refusal::UntrustedKey => "It is not signed with wingspan's key.".to_owned(),
            Refusal::UnsupportedSignature => {
                "Its signature is of a kind wingspan does not accept.".to_owned()
            }
            Refusal::WrongComment => "Its signature is for another file or version.".to_owned(),
            Refusal::TooLarge(cap) => {
                format!("The download is larger than {}.", size_text(*cap))
            }
            Refusal::Truncated => "The download was cut off.".to_owned(),
            Refusal::Redirect(host) => {
                format!("The download was sent on to an address wingspan does not trust ({host}).")
            }
            Refusal::TooManyRedirects => {
                format!("The download was sent on more than {MAX_REDIRECTS} times.")
            }
            Refusal::Network(why) => format!("It could not be downloaded ({why})."),
            Refusal::NotWritable => {
                "The folder wingspan runs from cannot be written to.".to_owned()
            }
            Refusal::Unfinished => {
                "An earlier update is not finished (its copy of the version before is still there)."
                    .to_owned()
            }
            Refusal::NotPlaced(why) => {
                format!("The new version could not be put in place ({why}).")
            }
            Refusal::DidNotStart(why) => format!("The new version did not start ({why})."),
            Refusal::NotBack(failure) => format!(
                "{} The version before is not back in its place yet.",
                failure.refusal().sentence()
            ),
            Refusal::Elevated => {
                "Updates are installed only while wingspan runs without administrator rights."
                    .to_owned()
            }
        }
    }

    /// What the user can do, where wingspan knows better than trying again later.
    pub fn next_step(&self) -> Option<String> {
        match self {
            Refusal::NotWritable => Some(format!("Get the new version from {RELEASES}/releases.")),
            Refusal::Unfinished => Some("Restart wingspan and try again.".to_owned()),
            _ => None,
        }
    }
}

pub fn refused_text(refusal: &Refusal, version: &Version, running: &str) -> String {
    let failed = match refusal {
        Refusal::Network(why) => Some(why.as_str()),
        Refusal::Truncated => Some("it was cut off"),
        _ => None,
    };
    match failed {
        Some(why) => format!("Could not download v{version}: {why}. You still have v{running}."),
        None if *refusal == Refusal::Elevated => format!(
            "To update to v{version}, run wingspan without administrator rights. You still have v{running}."
        ),
        None => format!(
            "wingspan v{version} was refused. {} You still have v{running}.",
            refusal.sentence()
        ),
    }
}

pub fn failed_text(refusal: &Refusal, running: &str) -> String {
    let sentence = refusal.sentence();
    let sentence = sentence.strip_suffix('.').unwrap_or(&sentence);
    let mut chars = sentence.chars();
    let clause: String = match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    };
    let mut text = format!("Update failed: {clause}. Still running v{running}.");
    if let Some(step) = refusal.next_step() {
        text.push(' ');
        text.push_str(&step);
    }
    text
}

/// A cap in bytes as the user reads it: `20 MiB`, `4 KiB`, `100 bytes`.
pub fn size_text(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else if bytes >= KIB && bytes.is_multiple_of(KIB) {
        format!("{} KiB", bytes / KIB)
    } else {
        format!("{bytes} bytes")
    }
}

/// The host only: the address itself is the server's, of any length, and is not shown.
pub fn redirect_host(location: &str) -> String {
    match Url::parse(location) {
        Some(url) => url.host,
        None => "no readable host".to_owned(),
    }
}

/// Trust the comment only once the signature holds; an older or same version is a downgrade.
pub fn verify(
    exe: &[u8],
    minisig: &str,
    wanted: &Version,
    running: &Version,
    keys: &[&str],
) -> Result<(), Refusal> {
    if wanted.is_prerelease() {
        return Err(Refusal::Prerelease);
    }
    if wanted <= running {
        return Err(Refusal::NotNewer);
    }
    let signature = Signature::decode(minisig).map_err(|_| Refusal::BadSignature)?;
    let mut other_kind = false;
    for key in keys {
        // A key that cannot be read trusts nothing.
        let Ok(key) = PublicKey::from_base64(key) else {
            continue;
        };
        // `false`: legacy (not prehashed) signatures are refused.
        match key.verify(exe, &signature, false) {
            // Only now is the trusted comment authentic.
            Ok(()) => return comment_matches(signature.trusted_comment(), wanted, running),
            // Made with another key: the next one may be it.
            Err(SignatureError::UnexpectedKeyId) => {}
            // Not this key's kind, or a refused legacy signature: the next key may be of its kind.
            Err(SignatureError::UnexpectedAlgorithm | SignatureError::UnsupportedAlgorithm) => {
                other_kind = true;
            }
            // This key's, but it does not match the file or the comment.
            Err(_) => return Err(Refusal::BadSignature),
        }
    }
    Err(if other_kind {
        Refusal::UnsupportedSignature
    } else {
        Refusal::UntrustedKey
    })
}

/// The authentic trusted `comment` against the version `wanted`.
fn comment_matches(comment: &str, wanted: &Version, running: &Version) -> Result<(), Refusal> {
    if comment == expected_comment(wanted) {
        return Ok(());
    }
    match comment_version(comment) {
        Some(signed) if signed <= *running => Err(Refusal::NotNewer),
        _ => Err(Refusal::WrongComment),
    }
}

/// Words for the WinHTTP errors (12000 and up) of an ordinary bad day; `None` for any other code.
pub fn network_error_text(code: u32) -> Option<&'static str> {
    Some(match code {
        12002 => "the server did not answer in time",
        12007 => "the server's name could not be found",
        12029 => "could not connect to the server",
        12030 => "the connection was broken",
        12152 => "the server's answer could not be read",
        12157 | 12175 => "the secure connection failed",
        _ => return None,
    })
}

/// An `http` or `https` address, as the HTTPS client uses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    /// `https`.
    pub secure: bool,
    /// In lower case: letters, digits, `-` and `.` only, no empty label.
    pub host: String,
    pub port: u16,
    /// The path and query; `/` when the address has none.
    pub path: String,
}

impl Url {
    /// Lower-case scheme; no user, IPv6 literal, fragment, spaces or controls; port 1 to 65535.
    pub fn parse(text: &str) -> Option<Url> {
        let (secure, rest) = match text.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix("http://")?),
        };
        let (authority, path) = match rest.find('/') {
            Some(at) => rest.split_at(at),
            None => (rest, "/"),
        };
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => {
                let digits = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
                (host, port.parse().ok().filter(|&p: &u16| digits && p != 0)?)
            }
            None => (authority, if secure { 443 } else { 80 }),
        };
        let host_ok = host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        let path_ok = !path.contains('#') && !path.bytes().any(|b| b <= b' ' || b == 0x7f);
        (host_ok && path_ok).then(|| Url {
            secure,
            host: host.to_ascii_lowercase(),
            port,
            path: path.to_owned(),
        })
    }
}

/// Assets come from `*.githubusercontent.com`; the signature, not this list, keeps them honest.
pub fn redirect_allowed(first: &Url, next: &Url) -> bool {
    if first.secure && first.host == "github.com" && first.port == 443 {
        next.secure
            && next.port == 443
            && (next.host == "github.com" || next.host.ends_with(".githubusercontent.com"))
    } else {
        next.secure == first.secure && next.host == first.host && next.port == first.port
    }
}

/// A test build's `WINGSPAN_UPDATE_URL`: `https`, or `http` to `127.0.0.1`; no query or fragment.
pub fn override_base(text: &str) -> Option<String> {
    let url = Url::parse(text)?;
    let allowed = url.secure || url.host == "127.0.0.1";
    (allowed && !url.path.contains('?')).then(|| text.trim_end_matches('/').to_owned())
}

/// The key in base64 from a minisign public key file's second line; empty if there is none.
pub const fn key_line(file: &str) -> &str {
    let bytes = file.as_bytes();
    let mut start = 0;
    while start < bytes.len() && bytes[start] != b'\n' {
        start += 1;
    }
    start += 1;
    if start >= bytes.len() {
        return "";
    }
    let mut end = start;
    while end < bytes.len() && bytes[end] != b'\n' && bytes[end] != b'\r' {
        end += 1;
    }
    let (_, rest) = bytes.split_at(start);
    let (line, _) = rest.split_at(end - start);
    match std::str::from_utf8(line) {
        Ok(line) => line,
        Err(_) => "",
    }
}

/// The secret key lives only in the release workflow's protected environment.
#[cfg(any(test, not(feature = "update-test-key")))]
const RELEASE_PUB: &str = include_str!("../keys/release.pub");

/// From `keys/release.pub`, the one place it is written.
#[cfg(any(test, not(feature = "update-test-key")))]
const RELEASE_KEY: &str = key_line(RELEASE_PUB);

// The build fails unless keys/release.pub's second line is an Ed25519 key (56 base64 characters).
#[cfg(any(test, not(feature = "update-test-key")))]
const _: () = assert!(
    RELEASE_KEY.len() == 56,
    "keys/release.pub: no key on its second line"
);

/// The public keys a download's signature may be made with.
#[cfg(not(feature = "update-test-key"))]
pub const TRUSTED_KEYS: &[&str] = &[RELEASE_KEY];

/// Only `WINGSPAN_TEST_PUBKEY` from build time (unset: nothing verifies), never the release key.
#[cfg(feature = "update-test-key")]
pub const TRUSTED_KEYS: &[&str] = &[match option_env!("WINGSPAN_TEST_PUBKEY") {
    Some(key) => key,
    None => "",
}];

/// Network and disk work: one worker thread, a job at a time; its news comes as [`WM_UPDATE`].
#[cfg(windows)]
mod glue {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Mutex, PoisonError};
    use std::thread;
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SetTimer, WM_APP, WM_CLOSE};

    use super::install::{abandon, delete_old, say_ready, start_old, wait_until_ready};
    use super::{
        EXE_NAME, Failure, HandOver, MAX_EXE_BYTES, MAX_SIG_BYTES, RELEASES, Refusal, SIG_NAME,
        SwapNames, TEST_BUILD, TRUSTED_KEYS, UNDO_AT_SESSION_END_WITHIN, VERSION, Version,
        close_swaps, download_url, failed_text, install, latest_from_answer, latest_url, offer,
        refused_text, restored_name, running, start_at_login_waits, stem_pid, stop_swap,
        swap_begun, swap_handled, unready, verify,
    };
    use crate::{http, log, settings, tray};

    /// Posted bare (news waits in [`NEWS`]); `WM_APP + 1..5` are taken (the overlay has `+ 4`).
    pub const WM_UPDATE: u32 = WM_APP + 6;

    /// Timer ids share wingspan's window: `watch` has 1, 3 and 5, settings reload 2, the tray 4.
    pub const UPDATE_TIMER: usize = 6;

    /// So the start (and a sign-in) is not slowed by it.
    pub const FIRST_CHECK_AFTER: Duration = if TEST_BUILD {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(30)
    };

    /// How often wingspan checks after that ("about once a day").
    pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

    enum Job {
        /// Ask which release is the latest; `asked`: the user asked.
        Check { asked: bool },
        /// Download this version, verify it, and install it.
        Update(Version),
    }

    enum News {
        Checked {
            asked: bool,
            latest: Result<Option<Version>, String>,
        },
        /// The download was refused; nothing was installed.
        Refused { version: Version, refusal: Refusal },
        /// `Ok`: the new version runs (not ready yet); `Err`: the version before is back, running.
        Installed {
            version: Version,
            result: Result<HandOver, Refusal>,
        },
    }

    /// The worker's news not yet handled on wingspan's window.
    static NEWS: Mutex<VecDeque<News>> = Mutex::new(VecDeque::new());

    /// Set on wingspan's window, read from any thread (see [`holds_start_at_login`]).
    static HAND_OVER_AT_QUIT: AtomicBool = AtomicBool::new(false);

    #[derive(Default)]
    struct State {
        window: HWND,
        /// The worker's jobs (none if it could not be started).
        jobs: Option<Sender<Job>>,
        offered: Option<Version>,
        /// The last version an automatic check notified about: each is notified once.
        notified: Option<Version>,
        /// From the click until it is refused, has failed, or wingspan quits for the new version.
        updating: bool,
        /// A quit came while a swap was under way (see [`puts_off_quit`]).
        quit_put_off: bool,
    }

    /// What wingspan does once its window is gone after quitting for an update.
    enum AfterQuit {
        /// Wait for the new version to be ready (step 2).
        Wait(HandOver),
        /// Start the version before (still `wingspan.old.exe`) again: it puts itself back.
        Restart {
            old: std::path::PathBuf,
            version: Version,
            failure: Failure,
        },
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
        static AFTER_QUIT: RefCell<Option<AfterQuit>> = const { RefCell::new(None) };
    }

    /// Call once ready; `window` hands [`WM_UPDATE`] to [`on_news`], `WM_TIMER` to [`on_timer`].
    pub fn start(window: HWND) {
        STATE.with_borrow_mut(|s| s.window = window);
        let base = source();
        let target = window.0 as isize;
        let (jobs, inbox) = mpsc::channel::<Job>();
        let spawned = thread::Builder::new()
            .name("updates".to_owned())
            .spawn(move || {
                for job in inbox {
                    let news = work(&base, job);
                    NEWS.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(news);
                    // SAFETY: posting to wingspan's window; no pointers; harmless once it is gone.
                    let _ = unsafe {
                        PostMessageW(HWND(target as *mut _), WM_UPDATE, WPARAM(0), LPARAM(0))
                    };
                }
            });
        match spawned {
            Ok(_) => STATE.with_borrow_mut(|s| s.jobs = Some(jobs)),
            Err(e) => {
                log!("update: no thread for checks: {e}; wingspan does not check for updates");
                return;
            }
        }
        let first = FIRST_CHECK_AFTER.as_millis() as u32;
        // SAFETY: a window of this thread; no callback, so `WM_TIMER` comes via its message loop.
        if unsafe { SetTimer(window, UPDATE_TIMER, first, None) } == 0 {
            log!(
                "update: no timer: {}; wingspan checks only when asked",
                windows::core::Error::from_win32()
            );
        }
    }

    /// Only a test build's source is logged: a release build adds no line to the start's log.
    fn source() -> String {
        #[cfg(feature = "update-test-key")]
        if let Some(text) = std::env::var_os("WINGSPAN_UPDATE_URL") {
            match text.to_str().and_then(super::override_base) {
                Some(base) => {
                    log!("update: source {base} (WINGSPAN_UPDATE_URL)");
                    return base;
                }
                None => log!(
                    "update: WINGSPAN_UPDATE_URL {text:?} ignored: it must be https, or http to 127.0.0.1"
                ),
            }
        }
        RELEASES.to_owned()
    }

    fn work(base: &str, job: Job) -> News {
        match job {
            Job::Check { asked } => News::Checked {
                asked,
                latest: http::get_location(&latest_url(base))
                    .and_then(|answer| latest_from_answer(base, answer.as_deref())),
            },
            Job::Update(version) => match fetch(base, &version) {
                Ok(exe) => {
                    log!("update: verified v{version}");
                    News::Installed {
                        version,
                        result: install(&exe, &version),
                    }
                }
                Err(refusal) => News::Refused { version, refusal },
            },
        }
    }

    /// The version is checked first, so one that would be refused is never downloaded.
    fn fetch(base: &str, version: &Version) -> Result<Vec<u8>, Refusal> {
        // Never: build.rs checks the version.
        let running = running().ok_or(Refusal::NotNewer)?;
        if version.is_prerelease() {
            return Err(Refusal::Prerelease);
        }
        if *version <= running {
            return Err(Refusal::NotNewer);
        }
        if crate::desktops::runs_elevated() {
            return Err(Refusal::Elevated);
        }
        let signature = http::download(&download_url(base, version, SIG_NAME), MAX_SIG_BYTES)?;
        let signature = String::from_utf8(signature).map_err(|_| Refusal::BadSignature)?;
        let exe = http::download(&download_url(base, version, EXE_NAME), MAX_EXE_BYTES)?;
        verify(&exe, &signature, version, &running, TRUSTED_KEYS)?;
        Ok(exe)
    }

    /// False if there is no worker.
    fn send(job: Job) -> bool {
        STATE.with_borrow(|s| s.jobs.as_ref().is_some_and(|jobs| jobs.send(job).is_ok()))
    }

    /// From now on the timer runs every [`CHECK_EVERY`].
    pub fn on_timer() {
        let window = STATE.with_borrow(|s| s.window);
        let every = CHECK_EVERY.as_millis() as u32;
        // SAFETY: as in `start`; this replaces the first, shorter wait.
        if unsafe { SetTimer(window, UPDATE_TIMER, every, None) } == 0 {
            log!(
                "update: no daily timer: {}; wingspan checks only when asked",
                windows::core::Error::from_win32()
            );
        }
        if !settings::in_force().check_for_updates {
            log!("update: automatic check skipped: check_for_updates is off");
        } else if send(Job::Check { asked: false }) {
            log!("update: checking");
        }
    }

    /// Checks whatever the setting says, and always says what it found.
    pub fn check_now() {
        if send(Job::Check { asked: true }) {
            log!("update: checking (asked)");
        } else {
            log!("update: cannot check: no thread for checks");
            tray::notify("Could not check for updates.");
        }
    }

    pub fn offered() -> Option<Version> {
        STATE.with_borrow(|s| s.offered)
    }

    /// The menu greys `Update to vX.Y.Z…` out meanwhile.
    pub fn updating() -> bool {
        STATE.with_borrow(|s| s.updating)
    }

    pub fn update_now() {
        let (offered, updating) = STATE.with_borrow(|s| (s.offered, s.updating));
        let Some(version) = offered else {
            log!("update: nothing is offered");
            return;
        };
        if updating {
            log!("update: an update is under way; this one is dropped");
            return;
        }
        if send(Job::Update(version)) {
            STATE.with_borrow_mut(|s| s.updating = true);
            log!("update: downloading v{version}");
            tray::notify(&format!("Updating to v{version}…"));
        } else {
            log!("update: cannot download v{version}: no thread for checks");
        }
    }

    /// Then the mutex goes once every window is home (rule 8), before anything slow.
    pub fn hands_over_at_quit() -> bool {
        HAND_OVER_AT_QUIT.load(Ordering::SeqCst)
    }

    /// From any thread; see `start_at_login_waits`.
    pub fn holds_start_at_login() -> Option<&'static str> {
        start_at_login_waits(swap_begun(), hands_over_at_quit(), unready())
    }

    /// Once a swap began a quit waits: ending the worker between two renames strands the exe.
    pub fn puts_off_quit() -> bool {
        if close_swaps() {
            return false;
        }
        let first = STATE.with_borrow_mut(|s| !std::mem::replace(&mut s.quit_put_off, true));
        if first {
            log!("quit: put off until the update under way is done");
            tray::notify(
                "Quitting waits for the update under way. If the update works, the new version keeps running.",
            );
        }
        true
    }

    /// If a quit waited and wingspan does not quit for the update itself (`quits`), it quits now.
    fn swap_done(quits: bool) {
        swap_handled();
        let put_off = STATE.with_borrow_mut(|s| std::mem::take(&mut s.quit_put_off));
        if put_off && !quits {
            log!("quit: the update is done; wingspan quits now");
            post_close();
        }
    }

    fn post_close() -> bool {
        let window = STATE.with_borrow(|s| s.window);
        // SAFETY: posting to wingspan's own window.
        match unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) } {
            Ok(()) => true,
            Err(e) => {
                log!("update: cannot post WM_CLOSE: {e}");
                false
            }
        }
    }

    /// Undoes a swap or an unready hand-over (it cannot be waited for now), for the next sign-in.
    pub fn session_ends() {
        stop_swap(UNDO_AT_SESSION_END_WITHIN);
        if let Some(AfterQuit::Wait(hand_over)) = AFTER_QUIT.take() {
            let version = hand_over.version();
            log!(
                "update: the session ends before v{version} is ready; the version before goes back in its place"
            );
            let _ = abandon(hand_over);
        }
    }

    /// New version: says ready; restarted old one: says the update failed. Then the old exe goes.
    pub fn started(updated: Option<&str>, failed: Option<(Version, Failure)>) {
        if let Some(stem) = updated {
            say_ready(stem);
            tray::notify(&format!("wingspan was updated to v{VERSION}"));
        }
        if let Some((version, failure)) = failed {
            // Offered again, as after a failed update; no automatic check announces it again.
            let again = running().and_then(|running| offer(Some(version), &running));
            STATE.with_borrow_mut(|s| {
                s.notified = Some(version);
                if again.is_some() {
                    s.offered = again;
                }
            });
            let refusal = failure.refusal();
            log!(
                "update: v{version} failed ({}): {}; this copy, v{VERSION}, runs again",
                refusal.code(),
                refusal.sentence()
            );
            let mut told = failed_text(&refusal, VERSION);
            // Its startup repair could not put it back (`install::tidy_at_start`): no "all well".
            let running = crate::autostart::current_exe().ok().and_then(|exe| {
                exe.file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
            });
            if let Some(proper) = running.as_deref().and_then(restored_name) {
                told.push_str(&format!(
                    " It could not be put back as {proper}: it runs as {}.",
                    running.as_deref().unwrap_or_default()
                ));
            }
            tray::notify(&told);
        }
        delete_old(updated.and_then(stem_pid));
    }

    /// After the message loop: waits for the new version to be ready, or restarts the old one.
    pub fn finish_hand_over() {
        match AFTER_QUIT.take() {
            Some(AfterQuit::Wait(hand_over)) => wait_until_ready(hand_over),
            Some(AfterQuit::Restart {
                old,
                version,
                failure,
            }) => start_old(&old, &version, failure),
            None => {}
        }
    }

    pub fn on_news() {
        loop {
            let news = NEWS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            match news {
                Some(News::Checked { asked, latest }) => checked(asked, latest),
                Some(News::Refused { version, refusal }) => refused(version, &refusal),
                Some(News::Installed { version, result }) => installed(version, result),
                None => return,
            }
        }
    }

    /// An automatic check notifies only of a newer version, once each; an asked one always says.
    fn checked(asked: bool, latest: Result<Option<Version>, String>) {
        let Some(running) = running() else {
            // Never in a release (build.rs checks); a test build's version may slip its laxer test.
            log!(
                "update: cannot compare: this wingspan's version {VERSION:?} is not X.Y.Z or X.Y.Z-rc.N"
            );
            return;
        };
        match latest {
            Err(e) => {
                log!("update: could not check: {e}");
                if asked {
                    tray::notify(&format!("Could not check for updates: {e}"));
                }
            }
            Ok(None) => {
                STATE.with_borrow_mut(|s| s.offered = None);
                log!("update: no releases found");
                if asked {
                    tray::notify("No wingspan releases found.");
                }
            }
            Ok(Some(latest)) => match offer(Some(latest), &running) {
                Some(newer) => {
                    let first = STATE.with_borrow_mut(|s| {
                        s.offered = Some(newer);
                        s.notified.replace(newer) != Some(newer)
                    });
                    log!("update: v{newer} is available");
                    if asked || first {
                        tray::notify(&format!("wingspan v{newer} is available"));
                    }
                }
                None => {
                    STATE.with_borrow_mut(|s| s.offered = None);
                    log!("update: up to date (the latest release is v{latest})");
                    if asked {
                        tray::notify("wingspan is up to date.");
                    }
                }
            },
        }
    }

    fn refused(version: Version, refusal: &Refusal) {
        STATE.with_borrow_mut(|s| s.updating = false);
        log!(
            "update: refused v{version} ({}): {}",
            refusal.code(),
            refusal.sentence()
        );
        tray::notify(&refused_text(refusal, &version, VERSION));
    }

    /// On success, quits as Quit does (rule 8) and waits for it; else runs on and tells the user.
    fn installed(version: Version, result: Result<HandOver, Refusal>) {
        match result {
            Ok(hand_over) => {
                log!(
                    "update: v{version} runs; wingspan quits for it, every tracked window going home first (rule 8)"
                );
                // Before the swap counts as handled: start at login finds wingspan busy throughout.
                HAND_OVER_AT_QUIT.store(true, Ordering::SeqCst);
                swap_done(true);
                AFTER_QUIT.set(Some(AfterQuit::Wait(hand_over)));
                if !post_close() {
                    // No quit to wait behind: give up on it at once, as when it does not start.
                    HAND_OVER_AT_QUIT.store(false, Ordering::SeqCst);
                    if let Some(AfterQuit::Wait(hand_over)) = AFTER_QUIT.take() {
                        let failure =
                            Refusal::DidNotStart("wingspan could not quit for it".to_owned());
                        match abandon(hand_over) {
                            Ok(_) => {
                                STATE.with_borrow_mut(|s| s.updating = false);
                                tray::notify(&failed_text(&failure, VERSION));
                            }
                            Err(old) => restart_after_quit(old, version, Failure::Unwatched),
                        }
                    }
                }
            }
            Err(Refusal::NotBack(failure)) => {
                log!(
                    "update: v{version} not installed (not-back): {}",
                    Refusal::NotBack(failure).sentence()
                );
                // The restart is set up before the swap counts as handled (see the branch above).
                match old_copy() {
                    Some(old) => restart_after_quit(old, version, failure),
                    None => {
                        log!("update: the version before cannot be named; nothing is started again")
                    }
                }
                swap_done(true);
            }
            Err(refusal) => {
                STATE.with_borrow_mut(|s| s.updating = false);
                log!(
                    "update: v{version} not installed ({}): {}",
                    refusal.code(),
                    refusal.sentence()
                );
                tray::notify(&failed_text(&refusal, VERSION));
                swap_done(false);
            }
        }
    }

    /// Next to the exe this wingspan was started from (it runs from that file now).
    fn old_copy() -> Option<std::path::PathBuf> {
        let exe = crate::autostart::current_exe().ok()?;
        let name = exe.file_name()?.to_str()?;
        Some(exe.with_file_name(SwapNames::of(name).old))
    }

    /// Quits as for a hand-over, then starts `old`, which puts itself back and tells the user.
    fn restart_after_quit(old: std::path::PathBuf, version: Version, failure: Failure) {
        log!(
            "update: wingspan quits, every tracked window going home first (rule 8), then starts {} again",
            old.display()
        );
        AFTER_QUIT.set(Some(AfterQuit::Restart {
            old,
            version,
            failure,
        }));
        HAND_OVER_AT_QUIT.store(true, Ordering::SeqCst);
        if !post_close() {
            log!("update: it is started again at the next quit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY_PUB: &str = include_str!("../tests/data/update/key.pub");
    const PAYLOAD: &str = include_str!("../tests/data/update/payload.txt");
    const SIG_V9: &str = include_str!("../tests/data/update/v9.9.9.minisig");
    const SIG_V0_9: &str = include_str!("../tests/data/update/v0.9.0.minisig");
    const SIG_OTHER_FILE: &str = include_str!("../tests/data/update/other-file.minisig");
    const SIG_WRONG_FILE: &str = include_str!("../tests/data/update/wrong-file.minisig");
    const SIG_OTHER_KEY: &str = include_str!("../tests/data/update/other-key.minisig");
    const SIG_LEGACY: &str = include_str!("../tests/data/update/legacy.minisig");

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text:?} does not parse"))
    }

    /// The vectors' key, as the trusted list.
    fn test_keys() -> [&'static str; 1] {
        [key_line(KEY_PUB)]
    }

    /// `verify` for the payload with `sig`, offered v9.9.9 while 1.0.0 runs.
    fn verify_v9(sig: &str) -> Result<(), Refusal> {
        verify(
            PAYLOAD.as_bytes(),
            sig,
            &v("9.9.9"),
            &v("1.0.0"),
            &test_keys(),
        )
    }

    #[test]
    fn version_parsing() {
        for (text, shown) in [
            ("0.0.0", "0.0.0"),
            ("1.2.3", "1.2.3"),
            ("v1.2.3", "1.2.3"),
            ("10.20.30", "10.20.30"),
            ("1.2.3-rc.1", "1.2.3-rc.1"),
            ("v1.2.3-rc.0", "1.2.3-rc.0"),
            ("4294967295.0.0", "4294967295.0.0"),
        ] {
            assert_eq!(
                Version::parse(text).map(|v| v.to_string()),
                Some(shown.to_owned()),
                "{text}"
            );
        }
        for bad in [
            "",
            "v",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "1.2.3-rc",
            "1.2.3-rc.",
            "1.2.3-rc.01",
            "1.2.3-beta.1",
            "1.2.3-RC.1",
            "1.2.3+build",
            "vv1.2.3",
            "V1.2.3",
            " 1.2.3",
            "1.2.3 ",
            "1..3",
            "-1.2.3",
            "+1.2.3",
            "1.+2.3",
            "4294967296.0.0",
            "1.2.3-rc.1.2",
            "1.2.3-rc.-1",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn version_ordering() {
        let ascending = [
            "0.0.0",
            "0.0.1",
            "0.1.0",
            "0.9.9",
            "0.10.0",
            "1.0.0-rc.1",
            "1.0.0-rc.2",
            "1.0.0-rc.10",
            "1.0.0",
            "1.0.1",
            "1.1.0",
            "2.0.0-rc.0",
            "2.0.0",
            "10.0.0",
        ];
        for (i, a) in ascending.iter().enumerate() {
            for (j, b) in ascending.iter().enumerate() {
                assert_eq!(v(a).cmp(&v(b)), i.cmp(&j), "{a} vs {b}");
            }
        }
        assert_eq!(v("v1.2.3"), v("1.2.3"));
        assert!(v("1.2.3-rc.4").is_prerelease());
        assert!(!v("1.2.3").is_prerelease());
    }

    #[test]
    fn location_parsing() {
        let base = "https://github.com/isarns/wingspan";
        assert_eq!(
            version_from_location(&format!("{base}/releases/tag/v1.2.3")),
            Some(v("1.2.3"))
        );
        assert_eq!(
            version_from_location(&format!("{base}/releases/tag/v1.2.3-rc.4")),
            Some(v("1.2.3-rc.4"))
        );
        for bad in [
            format!("{base}/releases"),
            format!("{base}/releases/"),
            format!("{base}/releases/tag/"),
            format!("{base}/releases/tag/1.2.3"),
            format!("{base}/releases/tag/vv1.2.3"),
            format!("{base}/releases/tag/v1.2.3/"),
            format!("{base}/releases/tag/v1.2.3?x=1"),
            format!("{base}/releases/tag/nightly"),
            format!("{base}/releases/tag/x/releases/tag/v1.2.3"),
            format!("{base}/tags/v1.2.3"),
            String::new(),
        ] {
            assert_eq!(version_from_location(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn latest_answer_is_read_against_the_source() {
        let base = "https://github.com/isarns/wingspan";
        let answer = |location: Option<&str>| latest_from_answer(base, location);
        assert_eq!(
            answer(Some(
                "https://github.com/isarns/wingspan/releases/tag/v0.2.0"
            )),
            Ok(Some(v("0.2.0")))
        );
        // No release yet, or none visible (a private repository: 404).
        assert_eq!(
            answer(Some("https://github.com/isarns/wingspan/releases")),
            Ok(None)
        );
        assert_eq!(answer(None), Ok(None));
        // Anything else is an error: another repository or host, a tag that is not a version.
        for bad in [
            "https://github.com/someone/wingspan/releases/tag/v0.2.0",
            "https://github.com/isarns/wingspan-fork/releases/tag/v0.2.0",
            "https://example.com/isarns/wingspan/releases/tag/v0.2.0",
            "http://github.com/isarns/wingspan/releases/tag/v0.2.0",
            "https://github.com/isarns/wingspan/releases/tag/nightly",
            "/isarns/wingspan/releases/tag/v0.2.0",
            "",
        ] {
            assert!(answer(Some(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            latest_from_answer(
                "http://127.0.0.1:8080",
                Some("http://127.0.0.1:8080/releases/tag/v9.9.9")
            ),
            Ok(Some(v("9.9.9")))
        );
    }

    #[test]
    fn offer_ignores_prerelease_and_older() {
        let running = v("1.0.0");
        assert_eq!(offer(Some(v("1.0.1")), &running), Some(v("1.0.1")));
        assert_eq!(offer(Some(v("2.0.0")), &running), Some(v("2.0.0")));
        assert_eq!(offer(Some(v("1.0.0")), &running), None);
        assert_eq!(offer(Some(v("0.9.9")), &running), None);
        assert_eq!(offer(Some(v("1.0.1-rc.1")), &running), None);
        assert_eq!(offer(Some(v("9.0.0-rc.1")), &running), None);
        assert_eq!(offer(None, &running), None);
        // An rc build is offered its final release.
        assert_eq!(offer(Some(v("1.0.0")), &v("1.0.0-rc.2")), Some(v("1.0.0")));
    }

    #[test]
    fn start_at_login_waits_for_an_update() {
        assert_eq!(start_at_login_waits(false, false, false), None);
        assert_eq!(
            start_at_login_waits(true, false, false),
            Some("not while an update is being installed")
        );
        assert_eq!(
            start_at_login_waits(false, true, false),
            Some("not while wingspan quits for an update")
        );
        assert_eq!(
            start_at_login_waits(false, false, true),
            Some("not before this new version says it is ready")
        );
        // Any of them is enough; the swap says the most.
        for (begun, quits, unready) in
            [(true, true, false), (true, false, true), (true, true, true)]
        {
            assert_eq!(
                start_at_login_waits(begun, quits, unready),
                Some("not while an update is being installed")
            );
        }
        assert!(start_at_login_waits(false, true, true).is_some());
    }

    #[test]
    fn comment_names_version_file_and_target() {
        assert_eq!(
            expected_comment(&v("1.2.3")),
            "wingspan v1.2.3 wingspan.exe x86_64-pc-windows-msvc"
        );
    }

    #[test]
    fn verify_accepts_valid() {
        assert_eq!(verify_v9(SIG_V9), Ok(()));
        // Another trusted key before it changes nothing.
        let keys = [key_line(RELEASE_PUB), key_line(KEY_PUB)];
        assert_eq!(
            verify(PAYLOAD.as_bytes(), SIG_V9, &v("9.9.9"), &v("1.0.0"), &keys),
            Ok(())
        );
        // Windows line ends in the signature file are fine.
        assert_eq!(verify_v9(&SIG_V9.replace('\n', "\r\n")), Ok(()));
    }

    #[test]
    fn rejects_bad_signature() {
        // One byte of the file changed.
        let mut tampered = PAYLOAD.as_bytes().to_vec();
        tampered[0] ^= 1;
        assert_eq!(
            verify(&tampered, SIG_V9, &v("9.9.9"), &v("1.0.0"), &test_keys()),
            Err(Refusal::BadSignature)
        );
        // One character of the signature (line 2, after the key id) changed.
        let lines: Vec<&str> = SIG_V9.lines().collect();
        let mut sig_line: Vec<u8> = lines[1].bytes().collect();
        let at = sig_line.len() - 10;
        sig_line[at] = if sig_line[at] == b'A' { b'B' } else { b'A' };
        let tampered_sig = format!(
            "{}\n{}\n{}\n{}\n",
            lines[0],
            String::from_utf8(sig_line).unwrap(),
            lines[2],
            lines[3]
        );
        assert_eq!(verify_v9(&tampered_sig), Err(Refusal::BadSignature));
        // The trusted comment changed: the global signature fails.
        let forged = SIG_V9.replace("v9.9.9", "v9.9.8");
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                &forged,
                &v("9.9.8"),
                &v("1.0.0"),
                &test_keys()
            ),
            Err(Refusal::BadSignature)
        );
        // Not a signature at all.
        assert_eq!(verify_v9(""), Err(Refusal::BadSignature));
        assert_eq!(
            verify_v9("<html>Not Found</html>"),
            Err(Refusal::BadSignature)
        );
    }

    #[test]
    fn rejects_signature_of_other_file() {
        assert_eq!(verify_v9(SIG_OTHER_FILE), Err(Refusal::BadSignature));
    }

    #[test]
    fn rejects_wrong_comment() {
        assert_eq!(verify_v9(SIG_WRONG_FILE), Err(Refusal::WrongComment));
        // Signed for v0.9.0, offered as v9.9.9 while 0.1.0 runs: newer, but not what was offered.
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V0_9,
                &v("9.9.9"),
                &v("0.1.0"),
                &test_keys()
            ),
            Err(Refusal::WrongComment)
        );
    }

    #[test]
    fn rejects_older_signed_version() {
        // A genuine older release (v0.9.0) served as v9.9.9: a downgrade.
        assert_eq!(verify_v9(SIG_V0_9), Err(Refusal::NotNewer));
        // The same, when the release address itself names the older version.
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V0_9,
                &v("0.9.0"),
                &v("1.0.0"),
                &test_keys()
            ),
            Err(Refusal::NotNewer)
        );
        // The running version itself is not newer either.
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V9,
                &v("9.9.9"),
                &v("9.9.9"),
                &test_keys()
            ),
            Err(Refusal::NotNewer)
        );
    }

    #[test]
    fn rejects_prerelease() {
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V9,
                &v("9.9.9-rc.1"),
                &v("1.0.0"),
                &test_keys()
            ),
            Err(Refusal::Prerelease)
        );
    }

    #[test]
    fn rejects_untrusted_key() {
        // Signed by a key that is not in the list.
        assert_eq!(verify_v9(SIG_OTHER_KEY), Err(Refusal::UntrustedKey));
        // A list without the vectors' key (the release key only).
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V9,
                &v("9.9.9"),
                &v("1.0.0"),
                &[RELEASE_KEY]
            ),
            Err(Refusal::UntrustedKey)
        );
        // No key, or one that cannot be read, trusts nothing.
        assert_eq!(
            verify(PAYLOAD.as_bytes(), SIG_V9, &v("9.9.9"), &v("1.0.0"), &[]),
            Err(Refusal::UntrustedKey)
        );
        assert_eq!(
            verify(
                PAYLOAD.as_bytes(),
                SIG_V9,
                &v("9.9.9"),
                &v("1.0.0"),
                &["", "not base64"]
            ),
            Err(Refusal::UntrustedKey)
        );
    }

    #[test]
    fn rejects_legacy_signature() {
        assert_eq!(verify_v9(SIG_LEGACY), Err(Refusal::UnsupportedSignature));
    }

    #[test]
    fn refusals_say_what_happened() {
        let all = [
            Refusal::NotNewer,
            Refusal::Prerelease,
            Refusal::BadSignature,
            Refusal::UntrustedKey,
            Refusal::UnsupportedSignature,
            Refusal::WrongComment,
            Refusal::TooLarge(MAX_EXE_BYTES),
            Refusal::Truncated,
            Refusal::Redirect(redirect_host("http://example.com/x?a=b")),
            Refusal::TooManyRedirects,
            Refusal::Network("timed out".to_owned()),
            Refusal::NotWritable,
            Refusal::Unfinished,
            Refusal::NotPlaced("rename: access denied".to_owned()),
            Refusal::DidNotStart("it ended with exit code 3".to_owned()),
            Refusal::NotBack(Failure::Late),
            Refusal::Elevated,
        ];
        let mut codes: Vec<&str> = all.iter().map(Refusal::code).collect();
        for refusal in &all {
            let sentence = refusal.sentence();
            assert!(
                sentence.starts_with(char::is_uppercase) && sentence.ends_with('.'),
                "{refusal:?}: {sentence:?}"
            );
            assert!(!refusal.code().is_empty() && !refusal.code().contains(' '));
        }
        assert!(
            Refusal::Network("timed out".to_owned())
                .sentence()
                .contains("timed out")
        );
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), all.len());
    }

    #[test]
    fn too_large_names_the_cap_that_tripped() {
        assert_eq!(
            Refusal::TooLarge(MAX_EXE_BYTES).sentence(),
            "The download is larger than 20 MiB."
        );
        assert_eq!(
            Refusal::TooLarge(MAX_SIG_BYTES).sentence(),
            "The download is larger than 4 KiB."
        );
        assert_eq!(size_text(1536), "1536 bytes");
        assert_eq!(size_text(3 * 1024), "3 KiB");
    }

    #[test]
    fn a_refused_redirect_names_only_the_host() {
        let long = format!(
            "https://evil.example.com:8443/{}?token=secret",
            "x".repeat(5000)
        );
        let sentence = Refusal::Redirect(redirect_host(&long)).sentence();
        assert_eq!(
            sentence,
            "The download was sent on to an address wingspan does not trust (evil.example.com)."
        );
        assert_eq!(
            redirect_host("http://localhost:8080/cdn/wingspan.exe"),
            "localhost"
        );
        assert_eq!(redirect_host("not an address at all"), "no readable host");
        assert_eq!(
            Refusal::TooManyRedirects.sentence(),
            "The download was sent on more than 2 times."
        );
    }

    #[test]
    fn a_failed_update_says_so_and_what_still_runs() {
        assert_eq!(
            failed_text(
                &Refusal::DidNotStart("it ended with exit code 3".to_owned()),
                "0.0.1"
            ),
            "Update failed: the new version did not start (it ended with exit code 3). Still running v0.0.1."
        );
        assert_eq!(
            failed_text(&Refusal::NotWritable, "1.2.3"),
            "Update failed: the folder wingspan runs from cannot be written to. Still running v1.2.3. Get the new version from https://github.com/isarns/wingspan/releases."
        );
        assert_eq!(
            failed_text(&Refusal::Unfinished, "1.2.3"),
            "Update failed: an earlier update is not finished (its copy of the version before is still there). Still running v1.2.3. Restart wingspan and try again."
        );
        // Nothing better than trying again: no next step.
        assert_eq!(
            failed_text(&Refusal::NotPlaced("a rename failed".to_owned()), "1.2.3"),
            "Update failed: the new version could not be put in place (a rename failed). Still running v1.2.3."
        );
    }

    #[test]
    fn a_refused_download_says_whether_it_came_at_all() {
        let (nine, running) = (v("9.9.9"), "0.1.0-rc.1");
        assert_eq!(
            refused_text(
                &Refusal::Network("could not connect to the server".to_owned()),
                &nine,
                running
            ),
            "Could not download v9.9.9: could not connect to the server. You still have v0.1.0-rc.1."
        );
        assert_eq!(
            refused_text(&Refusal::Truncated, &nine, running),
            "Could not download v9.9.9: it was cut off. You still have v0.1.0-rc.1."
        );
        assert_eq!(
            refused_text(&Refusal::BadSignature, &nine, running),
            "wingspan v9.9.9 was refused. Its signature does not match the download. You still have v0.1.0-rc.1."
        );
        assert_eq!(
            refused_text(&Refusal::NotNewer, &nine, running),
            "wingspan v9.9.9 was refused. It is not newer than the version you have. You still have v0.1.0-rc.1."
        );
        for refusal in [
            Refusal::Prerelease,
            Refusal::UntrustedKey,
            Refusal::UnsupportedSignature,
            Refusal::WrongComment,
            Refusal::TooLarge(MAX_EXE_BYTES),
            Refusal::Redirect("example.com".to_owned()),
            Refusal::TooManyRedirects,
        ] {
            let told = refused_text(&refusal, &nine, running);
            assert!(
                told.starts_with("wingspan v9.9.9 was refused. "),
                "{refusal:?}: {told:?}"
            );
        }
        // Nothing was refused: it was not downloaded.
        assert_eq!(
            refused_text(&Refusal::Elevated, &nine, running),
            "To update to v9.9.9, run wingspan without administrator rights. You still have v0.1.0-rc.1."
        );
    }

    #[test]
    fn network_errors_in_words() {
        assert_eq!(
            network_error_text(12029),
            Some("could not connect to the server")
        );
        assert_eq!(
            network_error_text(12002),
            Some("the server did not answer in time")
        );
        assert_eq!(
            network_error_text(12175),
            Some("the secure connection failed")
        );
        assert_eq!(network_error_text(5), None);
        assert_eq!(network_error_text(12001), None);
    }

    #[test]
    fn url_parsing() {
        let url = |text: &str| Url::parse(text);
        assert_eq!(
            url("https://github.com/isarns/wingspan/releases/latest"),
            Some(Url {
                secure: true,
                host: "github.com".to_owned(),
                port: 443,
                path: "/isarns/wingspan/releases/latest".to_owned(),
            })
        );
        assert_eq!(
            url("http://127.0.0.1:8080"),
            Some(Url {
                secure: false,
                host: "127.0.0.1".to_owned(),
                port: 8080,
                path: "/".to_owned(),
            })
        );
        assert_eq!(
            url("https://Release-Assets.GitHubUserContent.com:443/a?b=c&d=%2F")
                .map(|u| (u.host, u.port, u.path)),
            Some((
                "release-assets.githubusercontent.com".to_owned(),
                443,
                "/a?b=c&d=%2F".to_owned()
            ))
        );
        for bad in [
            "",
            "github.com/x",
            "ftp://github.com/x",
            "HTTPS://github.com/x",
            "https://",
            "https:///x",
            "https://user@github.com/x",
            "https://user:pass@github.com/x",
            "https://github.com:/x",
            "https://github.com:0/x",
            "https://github.com:65536/x",
            "https://github.com:+443/x",
            "https://github.com:44a/x",
            "https://[::1]/x",
            "https://github.com?x",
            "https://github.com#x",
            "https://git hub.com/x",
            "https://github.com/a b",
            "https://github.com/a\tb",
            "https://.githubusercontent.com/x",
            "https://a..githubusercontent.com/x",
            "https://github.com\\@evil.com/x",
            "https://gïthub.com/x",
        ] {
            assert_eq!(url(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn redirects_stay_with_github_or_the_test_source() {
        let url = |text: &str| Url::parse(text).unwrap_or_else(|| panic!("{text:?}"));
        let github =
            url("https://github.com/isarns/wingspan/releases/download/v1.0.0/wingspan.exe");
        for allowed in [
            "https://release-assets.githubusercontent.com/x?sig=1",
            "https://objects.githubusercontent.com/x",
            "https://github.com/other/path",
            "https://github.com:443/x",
        ] {
            assert!(redirect_allowed(&github, &url(allowed)), "{allowed}");
        }
        for refused in [
            "http://release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com:8443/x",
            "https://githubusercontent.com/x",
            "https://evilgithubusercontent.com/x",
            "https://githubusercontent.com.evil.com/x",
            "https://api.github.com/x",
            "https://example.com/x",
            "http://127.0.0.1:8080/x",
        ] {
            assert!(!redirect_allowed(&github, &url(refused)), "{refused}");
        }
        // A test source: the same scheme, host and port only.
        let local = url("http://127.0.0.1:8080/releases/download/v9.9.9/wingspan.exe");
        assert!(redirect_allowed(
            &local,
            &url("http://127.0.0.1:8080/cdn/wingspan.exe")
        ));
        for refused in [
            "http://localhost:8080/cdn/wingspan.exe",
            "http://127.0.0.1:8081/cdn/wingspan.exe",
            "https://127.0.0.1:8080/cdn/wingspan.exe",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(!redirect_allowed(&local, &url(refused)), "{refused}");
        }
    }

    #[test]
    fn test_source_is_https_or_local_http() {
        assert_eq!(
            override_base("http://127.0.0.1:8080"),
            Some("http://127.0.0.1:8080".to_owned())
        );
        assert_eq!(
            override_base("http://127.0.0.1:8080/repo/"),
            Some("http://127.0.0.1:8080/repo".to_owned())
        );
        assert_eq!(
            override_base("https://example.com/mirror"),
            Some("https://example.com/mirror".to_owned())
        );
        for bad in [
            "",
            "http://localhost:8080",
            "http://127.0.0.2:8080",
            "http://192.168.1.2",
            "http://example.com",
            "https://example.com/x?y",
            "https://example.com/x#y",
            "ftp://127.0.0.1",
            "127.0.0.1:8080",
        ] {
            assert_eq!(override_base(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn key_is_the_second_line() {
        assert_eq!(key_line("untrusted comment: x\nRWABC\n"), "RWABC");
        assert_eq!(key_line("untrusted comment: x\r\nRWABC\r\n"), "RWABC");
        assert_eq!(key_line("untrusted comment: x\nRWABC"), "RWABC");
        assert_eq!(key_line("untrusted comment: x\nRWABC\nmore\n"), "RWABC");
        assert_eq!(key_line("untrusted comment: x\n"), "");
        assert_eq!(key_line("untrusted comment: x"), "");
        assert_eq!(key_line(""), "");
        assert_eq!(key_line("\n\n"), "");
    }

    #[test]
    fn release_key_comes_from_keys_release_pub() {
        let second = RELEASE_PUB
            .lines()
            .nth(1)
            .expect("keys/release.pub has two lines");
        assert_eq!(RELEASE_KEY, second);
        assert!(RELEASE_PUB.starts_with("untrusted comment: minisign public key "));
        assert!(PublicKey::from_base64(RELEASE_KEY).is_ok());
        #[cfg(not(feature = "update-test-key"))]
        assert_eq!(TRUSTED_KEYS, [RELEASE_KEY]);
    }
}
