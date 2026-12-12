//! Updates (PRD section 7). wingspan looks for a newer release at start
//! and about once a day while `check_for_updates` is on, and whenever the
//! user picks `Check for updates now`. A newer stable version is offered
//! with one tray notification and the menu item `Update to vX.Y.Z…`;
//! nothing is downloaded until the user picks that item. Then the exe and
//! its minisign signature are downloaded into memory and verified: the
//! signature must be made with a key built into wingspan, and its signed
//! trusted comment must say `wingspan vX.Y.Z wingspan.exe
//! x86_64-pc-windows-msvc` for exactly the version offered, which must be
//! newer than the running one. Only then is the exe swapped and the new
//! version started, with the previous exe kept until the new one has
//! started (it says so twice: once it runs, and once its full start is
//! done), and put back and started again if it does not (see `install`).
//!
//! Where it looks (it never sends anything about the user or the machine):
//! `https://github.com/isarns/wingspan/releases/latest`, whose redirect is
//! not followed but read (it names the latest stable release's tag), then
//! `…/releases/download/vX.Y.Z/wingspan.exe` and `wingspan.exe.minisig`,
//! following at most [`MAX_REDIRECTS`] redirects, to GitHub only (see
//! [`redirect_allowed`]).
//!
//! The pure part (versions, the release address, URLs and the redirect
//! policy, the signature check, the swap's file names) has no Windows
//! imports and is tested on any host. The worker thread, the timer and the
//! tray's side are Windows glue (see `glue`), and so are the swap and the
//! hand-over (see `install`); the HTTPS client is `http`.
//!
//! A test build (the cargo feature `update-test-key`, never a release)
//! trusts only the key given in `WINGSPAN_TEST_PUBKEY` at build time, may
//! be pointed at another source with `WINGSPAN_UPDATE_URL` (see
//! [`override_base`]), checks 2 s after it is ready instead of 30 s, and
//! says it is a test build. Nothing can switch the verification off.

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

/// The version wingspan reports: Cargo.toml's, or a test build's
/// `WINGSPAN_TEST_VERSION` (see build.rs).
pub const VERSION: &str = env!("WINGSPAN_VERSION");

/// This is a test build (the cargo feature `update-test-key`).
pub const TEST_BUILD: bool = cfg!(feature = "update-test-key");

/// A test build's first log line. CI fails a build whose exe contains it.
pub const TEST_BUILD_LINE: &str = "TEST BUILD: trusts a test key";

/// Where releases come from: this project's GitHub repository.
pub const RELEASES: &str = "https://github.com/isarns/wingspan";

/// The released exe's file name, as published and as signed.
pub const EXE_NAME: &str = "wingspan.exe";

/// Its signature's file name.
pub const SIG_NAME: &str = "wingspan.exe.minisig";

/// The target a release is built for, as signed.
pub const TARGET: &str = "x86_64-pc-windows-msvc";

/// The largest exe wingspan downloads (20 MiB; today's is about 1 MiB).
pub const MAX_EXE_BYTES: usize = 20 * 1024 * 1024;

/// The largest signature file wingspan downloads.
pub const MAX_SIG_BYTES: usize = 4 * 1024;

/// How many redirects a download may follow.
pub const MAX_REDIRECTS: usize = 2;

// ------------------------------------------------------------- versions

/// Whether a version is a pre-release. Declared in this order so that a
/// pre-release sorts before its release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pre {
    /// `-rc.N`.
    Rc(u32),
    /// The release itself.
    Final,
}

/// A release version: `X.Y.Z` or `X.Y.Z-rc.N` (each number `0` or without
/// a leading zero, fitting in 32 bits). Ordered as the numbers, then the
/// pre-release before its release (`1.0.0-rc.2 < 1.0.0`). Shown without
/// the `v`.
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

/// The running version, if it can be read (it always can: build.rs
/// checks it).
pub fn running() -> Option<Version> {
    Version::parse(VERSION)
}

// ------------------------------------------------------- what to offer

/// The address that answers with the latest stable release (a redirect).
pub fn latest_url(base: &str) -> String {
    format!("{base}/releases/latest")
}

/// The address of `file` of the release `version`.
pub fn download_url(base: &str, version: &Version, file: &str) -> String {
    format!("{base}/releases/download/v{version}/{file}")
}

/// The version a `/releases/latest` redirect names: a `Location` that ends
/// in `/releases/tag/vX.Y.Z` (or `-rc.N`), with nothing after it. Anything
/// else, including `…/releases` (no release yet), is `None`.
pub fn version_from_location(location: &str) -> Option<Version> {
    let (_, tag) = location.split_once("/releases/tag/")?;
    bare(tag.strip_prefix('v')?)
}

/// What `/releases/latest` at the release address `base` answered:
/// `location` is its redirect's `Location`, `None` for 404. `Ok(None)`
/// when there is no release to see (a redirect to `{base}/releases`, or
/// 404, as for a private repository); `Ok(Some(_))` for a redirect to
/// `{base}/releases/tag/vX.Y.Z`; an error for any other address (another
/// repository or host, a tag that is not a version).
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

/// What to offer: the latest release, if it is a stable version newer
/// than the running one. A pre-release is never offered.
pub fn offer(latest: Option<Version>, running: &Version) -> Option<Version> {
    latest.filter(|v| !v.is_prerelease() && v > running)
}

/// Why start at login may not put a copy of this wingspan in place, nor
/// hand over to the installed copy, now (`None`: it may). The exe this
/// wingspan was started from holds a version that has not proven itself
/// while an update's swap is under way (`swap_begun`: from its first write
/// until wingspan's window has handled what came of it) or wingspan quits
/// for the version an update started (`quits_for_update`); and the new
/// version an update started has not proven itself until it says it is
/// ready (`unready`). Start at login never takes such a version: if it
/// then failed and was rolled back, the installed copy and the `Run` value
/// would point at it.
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

// ---------------------------------------------------- the signature check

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

/// Why a download is not taken. Nothing is ever installed after one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The version is not newer than the running one, or the signature is
    /// for such a version (an older release served as a newer one).
    NotNewer,
    /// The version is a pre-release.
    Prerelease,
    /// The signature cannot be read, or does not match the file.
    BadSignature,
    /// The signature is made with a key wingspan does not trust.
    UntrustedKey,
    /// The signature is not of the kind wingspan accepts (a legacy one,
    /// not prehashed, or another algorithm).
    UnsupportedSignature,
    /// The signature is for another file, target or version.
    WrongComment,
    /// The download is larger than the cap it is downloaded with (in
    /// bytes: [`MAX_EXE_BYTES`] or [`MAX_SIG_BYTES`]).
    TooLarge(usize),
    /// The download ended before all of it arrived.
    Truncated,
    /// The download was redirected to an address wingspan does not fetch
    /// from; its host (see [`redirect_host`]).
    Redirect(String),
    /// The download was redirected more than [`MAX_REDIRECTS`] times.
    TooManyRedirects,
    /// The download did not work: no connection, a timeout, an HTTP error.
    Network(String),
    /// The folder the exe runs from cannot be written to (see `install`).
    NotWritable,
    /// An earlier update is not finished: its copy of the version before
    /// (`wingspan.old.exe`) is still there and cannot be deleted, or this
    /// is that copy.
    Unfinished,
    /// The verified exe could not be written next to the running one, or
    /// renamed into its place; why.
    NotPlaced(String),
    /// The new version did not start, or did not say it runs in time
    /// (see `install`); why. The version before it is back in its place.
    DidNotStart(String),
    /// The new version failed so, and the version before it could not be
    /// put back under its name: it is still `wingspan.old.exe`, and must
    /// be started again to put itself back (see `install::start_old`).
    NotBack(Failure),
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
        }
    }

    /// What the user can do about it, as one sentence, where wingspan
    /// knows something better than trying again later.
    pub fn next_step(&self) -> Option<String> {
        match self {
            Refusal::NotWritable => Some(format!("Get the new version from {RELEASES}/releases.")),
            Refusal::Unfinished => Some("Restart wingspan and try again.".to_owned()),
            _ => None,
        }
    }
}

/// What the user is told when the download of `version` was refused
/// (nothing was installed): `Could not download vX.Y.Z: <why>.` when the
/// download did not work (the network, or it was cut off), `wingspan
/// vX.Y.Z was refused. <the refusal's sentence>` for anything wingspan
/// refused (the signature, the version, the size, a redirect); then `You
/// still have v<running>.`
pub fn refused_text(refusal: &Refusal, version: &Version, running: &str) -> String {
    let failed = match refusal {
        Refusal::Network(why) => Some(why.as_str()),
        Refusal::Truncated => Some("it was cut off"),
        _ => None,
    };
    match failed {
        Some(why) => format!("Could not download v{version}: {why}. You still have v{running}."),
        None => format!(
            "wingspan v{version} was refused. {} You still have v{running}.",
            refusal.sentence()
        ),
    }
}

/// What the user is told when an update that was verified could not be
/// installed: `Update failed: <the refusal's sentence>. Still running
/// v<running>.`, then what to do about it, if wingspan knows (see
/// [`Refusal::next_step`]).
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

/// What the user is told about a redirect wingspan does not follow: the
/// host of the address it names, or that it cannot be read (the address
/// itself is the server's, of any length, and is not shown).
pub fn redirect_host(location: &str) -> String {
    match Url::parse(location) {
        Some(url) => url.host,
        None => "no readable host".to_owned(),
    }
}

/// Checks a downloaded exe before anything is done with it: `exe` is the
/// exact bytes that would be installed, `minisig` the text of its minisign
/// signature, `wanted` the version that was offered (and asked for),
/// `running` this wingspan's, `keys` the trusted public keys (base64, see
/// [`TRUSTED_KEYS`]).
///
/// It takes: `wanted` is a stable version newer than `running`; the
/// signature is a prehashed Ed25519 one (`allow_legacy = false`) made with
/// one of `keys` and matches `exe`; and its trusted comment, authentic only
/// once that holds, is exactly [`expected_comment`] of `wanted`. A
/// signature for an older or the same version is a downgrade
/// ([`Refusal::NotNewer`]); one for anything else is
/// [`Refusal::WrongComment`].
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
        match key.verify(exe, &signature, false) {
            // Only now is the trusted comment authentic.
            Ok(()) => return comment_matches(signature.trusted_comment(), wanted, running),
            // Made with another key: the next one may be it.
            Err(SignatureError::UnexpectedKeyId) => {}
            // Not of this key's kind, or a legacy (not prehashed)
            // signature, which is refused: the next key may be of its kind.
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

/// The words for a WinHTTP error code (12000 and up) that a check or a
/// download meets on an ordinary bad day; `None` for any other code.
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

// ------------------------------------------------------- addresses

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
    /// `http://` or `https://` (in lower case), a host (no user name or
    /// password, no IPv6 literal), an optional port (1 to 65535), then the
    /// path and query (no fragment, no white space or control characters).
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

/// Whether a download that began at `first` may follow a redirect to
/// `next`. From GitHub (`https://github.com`): `https` on port 443 to
/// `github.com` or a host ending in `.githubusercontent.com` (release
/// downloads are sent on to `release-assets.githubusercontent.com` today;
/// the signature, not this list, is what keeps a download honest). From
/// any other source (only a test build can have one, see
/// [`override_base`]): the same scheme, host and port only.
pub fn redirect_allowed(first: &Url, next: &Url) -> bool {
    if first.secure && first.host == "github.com" && first.port == 443 {
        next.secure
            && next.port == 443
            && (next.host == "github.com" || next.host.ends_with(".githubusercontent.com"))
    } else {
        next.secure == first.secure && next.host == first.host && next.port == first.port
    }
}

/// The update source a test build was given (`WINGSPAN_UPDATE_URL`, used
/// in place of [`RELEASES`]): an `https` address, or plain `http` to
/// `127.0.0.1` only; without a query or fragment; returned without a `/`
/// at its end. `None` for anything else.
pub fn override_base(text: &str) -> Option<String> {
    let url = Url::parse(text)?;
    let allowed = url.secure || url.host == "127.0.0.1";
    (allowed && !url.path.contains('?')).then(|| text.trim_end_matches('/').to_owned())
}

// ------------------------------------------------------- trusted keys

/// The second line of a minisign public key file, the key itself in
/// base64, without its line end; empty if there is none.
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

/// `keys/release.pub`, the project's release public key as minisign wrote
/// it. The secret key lives only in the release workflow's protected
/// environment.
#[cfg(any(test, not(feature = "update-test-key")))]
const RELEASE_PUB: &str = include_str!("../keys/release.pub");

/// The release key, from `keys/release.pub` (the one place it is written).
#[cfg(any(test, not(feature = "update-test-key")))]
const RELEASE_KEY: &str = key_line(RELEASE_PUB);

// The build fails if keys/release.pub holds no Ed25519 key (56 base64
// characters) on its second line.
#[cfg(any(test, not(feature = "update-test-key")))]
const _: () = assert!(
    RELEASE_KEY.len() == 56,
    "keys/release.pub: no key on its second line"
);

/// The public keys a download's signature may be made with.
#[cfg(not(feature = "update-test-key"))]
pub const TRUSTED_KEYS: &[&str] = &[RELEASE_KEY];

/// A test build trusts only the key in `WINGSPAN_TEST_PUBKEY` at build
/// time (none if it was not set: then nothing verifies), never the
/// release key.
#[cfg(feature = "update-test-key")]
pub const TRUSTED_KEYS: &[&str] = &[match option_env!("WINGSPAN_TEST_PUBKEY") {
    Some(key) => key,
    None => "",
}];

// ------------------------------------------------------- Windows glue

/// The Windows side: the checks' timer and worker thread on wingspan's
/// window, and what the tray shows (`Update to vX.Y.Z…`) and runs
/// (`Check for updates now`, the update itself).
///
/// The work that waits on the network or the disk runs on one worker
/// thread, a job at a time: a check, or an update (the download, the
/// signature check, then the swap and the hand-over, see `install`). Its
/// news comes back to wingspan's window as [`WM_UPDATE`], and everything
/// else (the state, the notifications, the quit once the new version
/// runs) happens on the window's thread. Nothing here can touch the core
/// behaviour: a check or an update that fails is logged (and, when the
/// user asked, said in a notification), and wingspan carries on.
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

    /// The worker's news, posted to wingspan's window without parameters
    /// (the news itself waits in [`NEWS`]; see [`on_news`]). wingspan's
    /// window has `WM_APP + 1..3` and `+ 5`; the overlay's `+ 4`.
    pub const WM_UPDATE: u32 = WM_APP + 6;

    /// The id of the checks' timer on wingspan's window (`watch` has 1, 3
    /// and 5, the settings reload 2, the tray 4).
    pub const UPDATE_TIMER: usize = 6;

    /// How long after wingspan is ready the first automatic check waits,
    /// so the start (and a sign-in) is not slowed by it. A test build waits
    /// 2 s.
    pub const FIRST_CHECK_AFTER: Duration = if TEST_BUILD {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(30)
    };

    /// How often wingspan checks after that ("about once a day").
    pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

    /// What the worker does.
    enum Job {
        /// Ask which release is the latest; `asked`: the user asked.
        Check { asked: bool },
        /// Download this version, verify it, and install it.
        Update(Version),
    }

    /// What the worker found.
    enum News {
        Checked {
            asked: bool,
            latest: Result<Option<Version>, String>,
        },
        /// The download was refused; nothing was installed.
        Refused { version: Version, refusal: Refusal },
        /// The verified download was installed and the new version says it
        /// runs (`Ok`: its readiness is still to come), or it was not, and
        /// the version before it is in its place, running as before
        /// (`Err`).
        Installed {
            version: Version,
            result: Result<HandOver, Refusal>,
        },
    }

    /// The worker's news not yet handled on wingspan's window.
    static NEWS: Mutex<VecDeque<News>> = Mutex::new(VecDeque::new());

    /// wingspan quits for the version an update started, or to start the
    /// version before again (see [`hands_over_at_quit`]). Set on wingspan's
    /// window; read from any thread (see [`holds_start_at_login`]).
    static HAND_OVER_AT_QUIT: AtomicBool = AtomicBool::new(false);

    #[derive(Default)]
    struct State {
        /// wingspan's window.
        window: HWND,
        /// The worker's jobs (none if it could not be started).
        jobs: Option<Sender<Job>>,
        /// The version `Update to vX.Y.Z…` offers.
        offered: Option<Version>,
        /// The last version an automatic check notified about: each one is
        /// notified once.
        notified: Option<Version>,
        /// An update is under way (from the click until it is refused, has
        /// failed, or wingspan quits for the new version).
        updating: bool,
        /// A quit came while a swap was under way (see [`puts_off_quit`]).
        quit_put_off: bool,
    }

    /// What wingspan does once its window is gone after quitting for an
    /// update (see [`finish_hand_over`]).
    enum AfterQuit {
        /// Wait for the new version to be ready (step 2).
        Wait(HandOver),
        /// Start the version before, still `wingspan.old.exe`, again: it
        /// puts itself back (see `install::start_old`).
        Restart {
            old: std::path::PathBuf,
            version: Version,
            failure: Failure,
        },
    }

    thread_local! {
        static STATE: RefCell<State> = RefCell::new(State::default());
        /// What is left to do once wingspan's window is gone (see
        /// [`finish_hand_over`]).
        static AFTER_QUIT: RefCell<Option<AfterQuit>> = const { RefCell::new(None) };
    }

    /// Starts the worker and the timer of the first automatic check, for
    /// `window`, wingspan's window on this thread, whose procedure passes
    /// [`WM_UPDATE`] to [`on_news`] and `WM_TIMER` for [`UPDATE_TIMER`] to
    /// [`on_timer`]. Call once wingspan is ready.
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
                    // SAFETY: posting to wingspan's window; no pointers.
                    // Fails harmlessly once the window is gone.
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
        // SAFETY: a window of this thread; no callback, so `WM_TIMER`
        // arrives through its message loop.
        if unsafe { SetTimer(window, UPDATE_TIMER, first, None) } == 0 {
            log!(
                "update: no timer: {}; wingspan checks only when asked",
                windows::core::Error::from_win32()
            );
        }
    }

    /// Where releases come from: [`RELEASES`], or in a test build the
    /// source `WINGSPAN_UPDATE_URL` names (see `override_base`). Only a
    /// source given that way is logged: a release build adds no line to
    /// the start's log.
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

    /// Does `job` (on the worker thread) against the source `base`.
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

    /// Downloads the signature, then the exe, of `version` into memory and
    /// verifies them (see `verify`); returns the exe's bytes, exactly those
    /// verified. The version is checked first as well, so a version that
    /// would be refused is never downloaded.
    fn fetch(base: &str, version: &Version) -> Result<Vec<u8>, Refusal> {
        // Never: build.rs checks the version.
        let running = running().ok_or(Refusal::NotNewer)?;
        if version.is_prerelease() {
            return Err(Refusal::Prerelease);
        }
        if *version <= running {
            return Err(Refusal::NotNewer);
        }
        let signature = http::download(&download_url(base, version, SIG_NAME), MAX_SIG_BYTES)?;
        let signature = String::from_utf8(signature).map_err(|_| Refusal::BadSignature)?;
        let exe = http::download(&download_url(base, version, EXE_NAME), MAX_EXE_BYTES)?;
        verify(&exe, &signature, version, &running, TRUSTED_KEYS)?;
        Ok(exe)
    }

    /// Hands `job` to the worker; false if there is none.
    fn send(job: Job) -> bool {
        STATE.with_borrow(|s| s.jobs.as_ref().is_some_and(|jobs| jobs.send(job).is_ok()))
    }

    /// `WM_TIMER` for [`UPDATE_TIMER`]: from now on the timer runs every
    /// [`CHECK_EVERY`]; checks now if `check_for_updates` is on.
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

    /// `Check for updates now`: checks whatever the setting says, and says
    /// what it found in a notification.
    pub fn check_now() {
        if send(Job::Check { asked: true }) {
            log!("update: checking (asked)");
        } else {
            log!("update: cannot check: no thread for checks");
            tray::notify("Could not check for updates.");
        }
    }

    /// The version `Update to vX.Y.Z…` offers, if any.
    pub fn offered() -> Option<Version> {
        STATE.with_borrow(|s| s.offered)
    }

    /// Whether an update is under way (see [`update_now`]): the menu then
    /// greys `Update to vX.Y.Z…` out.
    pub fn updating() -> bool {
        STATE.with_borrow(|s| s.updating)
    }

    /// `Update to vX.Y.Z…`: downloads, verifies and installs the offered
    /// version (`Updating to vX.Y.Z…`).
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

    /// Whether wingspan quits for the new version an update started (see
    /// [`on_news`]): then the single-instance mutex is let go of as soon as
    /// every window is home (rule 8), before anything that may be slow, so
    /// the new version can take it.
    pub fn hands_over_at_quit() -> bool {
        HAND_OVER_AT_QUIT.load(Ordering::SeqCst)
    }

    /// Why start at login may not put a copy of this wingspan in place, nor
    /// hand over to the installed copy, now (see `start_at_login_waits`):
    /// a swap is under way, wingspan quits for an update, or this is the
    /// new version an update started and it is not ready yet. From any
    /// thread.
    pub fn holds_start_at_login() -> Option<&'static str> {
        start_at_login_waits(swap_begun(), hands_over_at_quit(), unready())
    }

    /// A quit (`WM_CLOSE`: the tray's `Quit`, or any other) once a swap has
    /// begun waits for it: quitting then would end the worker wherever it
    /// is, between two renames, say, or after it started the new version
    /// but before anything watches it. Before that (the download, the
    /// signature check: only memory holds the update) it goes ahead at
    /// once, and no swap begins any more (see `install::close_swaps`).
    /// Returns true if the quit is put off (said once, in the log and a
    /// notification); it comes once the swap's news is handled (see
    /// [`installed`]: a hand-over quits anyway).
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

    /// What came of the swap is handled: no quit waits for it any more
    /// (see `install::swap_handled`). If one did and wingspan does not quit
    /// for the update itself (`quits`), it quits now.
    fn swap_done(quits: bool) {
        swap_handled();
        let put_off = STATE.with_borrow_mut(|s| std::mem::take(&mut s.quit_put_off));
        if put_off && !quits {
            log!("quit: the update is done; wingspan quits now");
            post_close();
        }
    }

    /// Posts `WM_CLOSE` to wingspan's window; false (logged) if it fails.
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

    /// The session ends (`WM_ENDSESSION`): a swap under way is undone first
    /// (see `install::stop_swap`), and so is a hand-over whose new version
    /// is not ready yet (it cannot be waited for now): the version before
    /// goes back in its place, for the next sign-in.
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

    /// Once wingspan's start is done (its work started, its tray icon
    /// added): the new version an update started (`updated`, the stem of
    /// its events) says it is ready and tells the user (`wingspan was
    /// updated to vX.Y.Z`); the version before, started again because the
    /// new one was not ready (`failed`), tells the user that (`Update
    /// failed: …`), offers that version again, and no automatic check
    /// announces it once more; and the copy of the version before this one
    /// (`wingspan.old.exe`) is deleted, once the copy that started this one
    /// has ended (see `install::delete_old`).
    pub fn started(updated: Option<&str>, failed: Option<(Version, Failure)>) {
        if let Some(stem) = updated {
            say_ready(stem);
            tray::notify(&format!("wingspan was updated to v{VERSION}"));
        }
        if let Some((version, failure)) = failed {
            // Offered again, as after an update that failed in the copy that
            // runs on (the menu's item can try again at once), but an
            // automatic check does not announce it once more.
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
            // Its startup repair could not put it back (see
            // `install::tidy_at_start`): the user is not told all is well.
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

    /// After the message loop of a wingspan that quit for an update: waits
    /// for the new version to say it is ready, and puts the version before
    /// back and starts it again if it does not (see
    /// `install::wait_until_ready`); or, if the update failed and the
    /// version before is not back under its name, starts it again (see
    /// `install::start_old`). Does nothing otherwise.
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

    /// [`WM_UPDATE`]: handles the worker's news.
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

    /// A check found `latest` (`None`: no release to see). An automatic
    /// check notifies only of a newer version, once per version; one the
    /// user asked for always says what it found.
    fn checked(asked: bool, latest: Result<Option<Version>, String>) {
        let Some(running) = running() else {
            // Never in a release (build.rs checks the version); a test
            // build's own version may slip through its laxer check.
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

    /// The download of `version` was refused: nothing was installed.
    fn refused(version: Version, refusal: &Refusal) {
        STATE.with_borrow_mut(|s| s.updating = false);
        log!(
            "update: refused v{version} ({}): {}",
            refusal.code(),
            refusal.sentence()
        );
        tray::notify(&refused_text(refusal, &version, VERSION));
    }

    /// The verified `version` was installed and runs: wingspan quits for
    /// it as Quit does (rule 8: every tracked window goes home first, see
    /// `watch::shutdown`), lets go of the single-instance mutex (see
    /// [`hands_over_at_quit`]), and once its window is gone waits for the
    /// new version to be ready (see [`finish_hand_over`]). Or it could not
    /// be installed: the version before it is in its place, this wingspan
    /// runs on, and the user is told; or, if the version before could not
    /// be put back under its name, wingspan quits the same way and starts
    /// it again, and it tells the user.
    fn installed(version: Version, result: Result<HandOver, Refusal>) {
        match result {
            Ok(hand_over) => {
                log!(
                    "update: v{version} runs; wingspan quits for it, every tracked window going home first (rule 8)"
                );
                // Before the swap counts as handled: start at login finds
                // this wingspan busy throughout (see `holds_start_at_login`).
                HAND_OVER_AT_QUIT.store(true, Ordering::SeqCst);
                swap_done(true);
                AFTER_QUIT.set(Some(AfterQuit::Wait(hand_over)));
                if !post_close() {
                    // No quit to wait behind: the new version is given up
                    // on at once, as when it does not start.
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
                // The restart is set up before the swap counts as handled
                // (see the branch above).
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

    /// The path of `wingspan.old.exe` next to the exe this wingspan was
    /// started from (it runs from that file now).
    fn old_copy() -> Option<std::path::PathBuf> {
        let exe = crate::autostart::current_exe().ok()?;
        let name = exe.file_name()?.to_str()?;
        Some(exe.with_file_name(SwapNames::of(name).old))
    }

    /// The version before could not be put back under its name (it is
    /// `old`): wingspan quits as for a hand-over (rule 8, the mutex let go
    /// of), and once its window is gone starts `old` again, which puts
    /// itself back and tells the user (see `install::start_old`).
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
        // Anything else is an error: another repository, another host, a
        // tag that is not a version.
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
        // Signed for v0.9.0 but offered as v9.9.9 while 0.1.0 runs: a
        // newer version than the running one, but not the one offered.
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
