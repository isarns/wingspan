//! The scenarios for the update checks, the verified download, and the
//! install with its hand-over and roll-back (PRD section 7), against a
//! release server inside the driver.
//!
//! They run the test build from the fixtures folder (`--fixtures <dir>`,
//! made by `tests/update-fixtures.sh`), not `--app`: a build with the cargo
//! feature `update-test-key`, version [`APP_VERSION`], that trusts only the
//! fixtures' throw-away key, checks 2 s after it is ready (a release build
//! waits 30 s), and takes its update source from `WINGSPAN_UPDATE_URL`,
//! which the driver points at its own [`Server`] on `127.0.0.1`. Each
//! start runs a copy of it in a folder of its own ([`AppFolder`]): an
//! update replaces the exe it runs from. The server answers as GitHub
//! does:
//!
//! - `/releases/latest`: 302 to `/releases/tag/v<tag>`, 302 to `/releases`
//!   (no release yet), or 404 (what an anonymous request to a private
//!   repository gets), as the scenario says;
//! - `/releases/download/v<X>/<file>`: 302 to `/cdn/<file>` (GitHub sends
//!   downloads on to another host);
//! - `/cdn/wingspan.exe.minisig` and `/cdn/wingspan.exe`: the files, or a
//!   broken download as the scenario says (see [`Served`]).
//!
//! Every request is recorded, so a scenario checks what wingspan asked for
//! and that it asked for nothing more. Outcomes are read from wingspan's
//! log (the new version an update starts goes on with the same log): the
//! checks', downloads' and installs' `update:` lines and the
//! notifications' `tray: notify "…"` lines; the menu is read back from its
//! window.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
use wingspan::settings::Settings;
use wingspan::tray::{CMD_CHECK_NOW, CMD_START_AT_LOGIN, CMD_UPDATE};
use wingspan::update::{
    Failure, MAX_EXE_BYTES, MAX_REDIRECTS, Refusal, SwapNames, TEST_BUILD_LINE, failed_text,
};

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_autostart::*;
use crate::scenarios_core::*;
use crate::scenarios_life::*;
use crate::scenarios_rules::*;
use crate::scenarios_tray::*;
use crate::windows::*;

/// The version of the app under test (`wingspan.exe` in the fixtures).
const APP_VERSION: &str = "0.0.1";

/// The version of `newer.exe` in the fixtures.
const NEWER: &str = "9.9.9";

/// The version of `older.exe` in the fixtures.
const OLDER: &str = "0.0.0";

/// The version of `newest.exe` in the fixtures (the second of two updates).
const NEWEST: &str = "10.0.0";

/// The version of `rc.exe` in the fixtures: a release candidate, newer
/// than [`APP_VERSION`].
const RC: &str = "0.1.0-rc.1";

/// The exit code of `broken.exe` in the fixtures, which ends at once when
/// it is started with `--handover` (see `tests/fixtures/broken-updates`).
const BROKEN_EXIT: i32 = 3;

/// The exit code of `crashes.exe` in the fixtures, which says it runs and
/// then ends before it is ready (see `tests/fixtures/broken-updates`).
const CRASH_EXIT: i32 = 4;

/// How long the copy an update started has, once it runs, to have
/// deleted the version before it (`wingspan.old.exe`).
const OLD_GONE_WITHIN: Duration = Duration::from_secs(10);

/// How long an update may take to say it failed: the download, the swap,
/// and the new version starting and ending (the first start of a new exe
/// under emulation, which Windows scans first, is slow).
const INSTALL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long `declining_changes_nothing` watches a notification nobody
/// acts on.
const DECLINED_FOR: Duration = Duration::from_secs(5);

/// How long a check or a download may take to show its outcome in the
/// log: the first check comes 2 s after `ready:`, and the emulated exe's
/// first HTTP request is slow.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(20);

/// For `auto_check_respects_setting`: how long after `ready:` no request
/// may reach the server (a test build's first check is due 2 s after it).
const QUIET_AFTER_READY: Duration = Duration::from_secs(10);

/// How many bytes the server sends at most for an endless download.
const ENDLESS: u64 = 64 * 1024 * 1024;

// ---------------------------------------------------------------- fixtures

/// The fixtures folder (`--fixtures`).
struct Fixtures {
    dir: PathBuf,
}

impl Fixtures {
    fn of(ctx: &Ctx) -> Result<Fixtures, String> {
        let dir = ctx.fixtures.clone().ok_or(
            "no --fixtures: the update scenarios need the folder tests/update-fixtures.sh makes",
        )?;
        let fixtures = Fixtures { dir };
        ensure!(
            fixtures.app().is_file(),
            "no {} in --fixtures",
            fixtures.app().display()
        );
        Ok(fixtures)
    }

    /// The app under test.
    fn app(&self) -> PathBuf {
        self.dir.join("wingspan.exe")
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn read(&self, name: &str) -> Arc<Vec<u8>> {
        let path = self.path(name);
        Arc::new(fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
    }

    /// A plan that names `latest` as the latest release and serves
    /// `newer.exe` with its good signature, whole.
    fn plan(&self, latest: Latest) -> Plan {
        Plan {
            latest,
            exe: self.read("newer.exe"),
            sig: self.read("newer.exe.minisig"),
            served: Served::Whole,
        }
    }
}

/// The files in `dir` and their sizes, to see what was written there.
fn listing(dir: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("list {}: {e}", dir.display()))
        .filter_map(Result::ok)
        .map(|entry| {
            let size = entry.metadata().map_or(0, |m| m.len());
            (entry.file_name().to_string_lossy().into_owned(), size)
        })
        .collect();
    files.sort();
    files
}

/// App folders made so far, for their names.
static APP_FOLDERS: AtomicU32 = AtomicU32::new(0);

/// A folder of its own for the app under test (as the user's downloads,
/// or wherever the user keeps wingspan), with a copy of the fixtures'
/// `wingspan.exe` in it: an update replaces the exe it runs from, and the
/// fixtures stay as they are.
struct AppFolder {
    dir: PathBuf,
}

impl AppFolder {
    fn new(fx: &Fixtures) -> AppFolder {
        AppFolder::of(fx, "wingspan.exe")
    }

    /// A folder with the fixture `name` in it as `wingspan.exe`.
    fn of(fx: &Fixtures, name: &str) -> AppFolder {
        let n = APP_FOLDERS.fetch_add(1, Ordering::Relaxed);
        let dir = scratch().join(format!("update-app-{n}"));
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("create {}: {e}", dir.display()));
        let folder = AppFolder { dir };
        fs::copy(fx.path(name), folder.exe())
            .unwrap_or_else(|e| panic!("copy {name} to {}: {e}", folder.dir.display()));
        folder
    }

    /// The Mark-of-the-Web of the exe (its `Zone.Identifier` stream, as a
    /// browser writes for a download).
    fn mark(&self) -> PathBuf {
        let mut path = self.exe().into_os_string();
        path.push(":Zone.Identifier");
        PathBuf::from(path)
    }

    /// The exe that runs.
    fn exe(&self) -> PathBuf {
        self.file("wingspan.exe")
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn listing(&self) -> Vec<(String, u64)> {
        listing(&self.dir)
    }
}

// ------------------------------------------------------------------ server

/// What `/releases/latest` answers.
#[derive(Clone)]
enum Latest {
    /// 302 to `/releases/tag/v<tag>`.
    Tag(&'static str),
    /// 302 to `/releases`: no release yet.
    NoReleases,
    /// 404: what an anonymous request to a private repository gets.
    NotFound,
}

/// How the exe is served.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Served {
    /// As it is.
    Whole,
    /// With one byte in its middle changed.
    OneByteChanged,
    /// Its `Content-Length` says all of it, but the connection closes after
    /// half.
    CutOff,
    /// No `Content-Length`; zeros until the client stops reading (or
    /// [`ENDLESS`] bytes).
    Endless,
    /// A `Content-Length` of [`ENDLESS`], then zeros as for `Endless`.
    DeclaredHuge,
    /// The download redirects to `localhost` (the same server under
    /// another host name).
    ElsewhereRedirect,
    /// The download redirects three times (on the same host).
    LongRedirects,
    /// Its `Content-Length` says all of it; half comes at once, the rest
    /// only [`STALL`] later.
    Stalled,
}

/// How long a [`Served::Stalled`] download holds back its second half.
const STALL: Duration = Duration::from_secs(20);

/// What the server serves.
#[derive(Clone)]
struct Plan {
    latest: Latest,
    exe: Arc<Vec<u8>>,
    sig: Arc<Vec<u8>>,
    served: Served,
}

/// One request the server got.
#[derive(Clone, Debug)]
struct Hit {
    path: String,
    host: String,
    /// The body's bytes sent (once `done`).
    sent: u64,
    /// The answer is complete (or the connection broke).
    done: bool,
}

struct Shared {
    plan: Plan,
    hits: Vec<Hit>,
}

/// A release server on `127.0.0.1`, a thread per connection, every answer
/// with `Connection: close`. Stopped when dropped.
struct Server {
    port: u16,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    accepting: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens on a port of its own.
    fn start(plan: Plan) -> Server {
        Server::start_on(0, plan)
    }

    /// Listens on `port` (0: any free one).
    fn start_on(port: u16, plan: Plan) -> Server {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .unwrap_or_else(|e| panic!("server: listen on 127.0.0.1:{port}: {e}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|e| panic!("server: its address: {e}"))
            .port();
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|e| panic!("server: non-blocking: {e}"));
        let shared = Arc::new(Mutex::new(Shared {
            plan,
            hits: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let accepting = {
            let (shared, stop) = (Arc::clone(&shared), Arc::clone(&stop));
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let shared = Arc::clone(&shared);
                            thread::spawn(move || serve(stream, &shared, port));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => thread::sleep(Duration::from_millis(5)),
                    }
                }
            })
        };
        Server {
            port,
            shared,
            stop,
            accepting: Some(accepting),
        }
    }

    /// The source wingspan is given: `http://127.0.0.1:<port>`.
    fn base(&self) -> String {
        base(self.port)
    }

    fn set(&self, change: impl FnOnce(&mut Plan)) {
        change(
            &mut self
                .shared
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .plan,
        );
    }

    fn hits(&self) -> Vec<Hit> {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .hits
            .clone()
    }

    /// The paths asked for, in order.
    fn paths(&self) -> Vec<String> {
        self.hits().into_iter().map(|h| h.path).collect()
    }

    /// The paths asked for since the first `from` requests.
    fn paths_from(&self, from: usize) -> Vec<String> {
        self.paths().into_iter().skip(from).collect()
    }

    /// The last request for `path`, once its answer is complete.
    fn finished(&self, path: &str) -> Result<Hit, String> {
        wait_for(TIMEOUT, || {
            let hit = self
                .hits()
                .into_iter()
                .rev()
                .find(|h| h.path == path)
                .ok_or_else(|| format!("no request for {path}"))?;
            ensure!(hit.done, "the answer to {path} is not complete");
            Ok(hit)
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(accepting) = self.accepting.take() {
            let _ = accepting.join();
        }
    }
}

fn base(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// A port nothing listens on (it was free a moment ago).
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .unwrap_or_else(|e| panic!("find a free port: {e}"))
        .port()
}

/// The request's path and `Host`, read up to the blank line that ends its
/// head (a `GET` has no body).
fn read_head(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() > 16 * 1024 {
            return None;
        }
        let n = stream.read(&mut byte).ok().filter(|&n| n > 0)?;
        head.extend_from_slice(&byte[..n]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let path = lines.next()?.split(' ').nth(1)?.to_owned();
    let host = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host")
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default();
    Some((path, host))
}

/// Answers one connection as the plan says.
fn serve(mut stream: TcpStream, shared: &Mutex<Shared>, port: u16) {
    // An accepted socket inherits the listener's non-blocking mode.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Some((path, host)) = read_head(&mut stream) else {
        return;
    };
    let (plan, at) = {
        let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
        shared.hits.push(Hit {
            path: path.clone(),
            host,
            sent: 0,
            done: false,
        });
        (shared.plan.clone(), shared.hits.len() - 1)
    };
    let sent = answer(&mut stream, &path, &plan, port);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let mut shared = shared.lock().unwrap_or_else(PoisonError::into_inner);
    shared.hits[at].sent = sent;
    shared.hits[at].done = true;
}

/// Writes the answer to `path`; returns how many body bytes went out.
fn answer(stream: &mut TcpStream, path: &str, plan: &Plan, port: u16) -> u64 {
    let base = base(port);
    let cdn = |file: &str| format!("{base}/cdn/{file}");
    match path {
        "/releases/latest" => match plan.latest {
            Latest::Tag(tag) => redirect(stream, &format!("{base}/releases/tag/v{tag}")),
            Latest::NoReleases => redirect(stream, &format!("{base}/releases")),
            Latest::NotFound => not_found(stream),
        },
        _ if path.starts_with("/releases/download/") => {
            match (path.rsplit('/').next().unwrap_or_default(), plan.served) {
                ("wingspan.exe.minisig", _) => redirect(stream, &cdn("wingspan.exe.minisig")),
                ("wingspan.exe", Served::ElsewhereRedirect) => {
                    redirect(stream, &format!("http://localhost:{port}/cdn/wingspan.exe"))
                }
                ("wingspan.exe", Served::LongRedirects) => redirect(stream, &cdn("hop/1")),
                ("wingspan.exe", _) => redirect(stream, &cdn("wingspan.exe")),
                _ => not_found(stream),
            }
        }
        "/cdn/hop/1" => redirect(stream, &cdn("hop/2")),
        "/cdn/hop/2" => redirect(stream, &cdn("wingspan.exe")),
        "/cdn/wingspan.exe.minisig" => whole(stream, &plan.sig),
        "/cdn/wingspan.exe" => match plan.served {
            Served::OneByteChanged => {
                let mut changed = plan.exe.to_vec();
                let middle = changed.len() / 2;
                changed[middle] ^= 0x01;
                whole(stream, &changed)
            }
            Served::CutOff => {
                let half = plan.exe.len() / 2;
                head(
                    stream,
                    "200 OK",
                    &[("Content-Length", plan.exe.len().to_string())],
                );
                send_all(stream, &plan.exe[..half])
            }
            Served::Endless => {
                head(stream, "200 OK", &[]);
                zeros(stream)
            }
            Served::DeclaredHuge => {
                head(stream, "200 OK", &[("Content-Length", ENDLESS.to_string())]);
                zeros(stream)
            }
            Served::Stalled => {
                let half = plan.exe.len() / 2;
                head(
                    stream,
                    "200 OK",
                    &[("Content-Length", plan.exe.len().to_string())],
                );
                let first = send_all(stream, &plan.exe[..half]);
                let _ = stream.flush();
                thread::sleep(STALL);
                first + send_all(stream, &plan.exe[half..])
            }
            Served::Whole | Served::ElsewhereRedirect | Served::LongRedirects => {
                whole(stream, &plan.exe)
            }
        },
        _ => not_found(stream),
    }
}

fn head(stream: &mut TcpStream, status: &str, headers: &[(&str, String)]) {
    let mut text = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    let _ = stream.write_all(text.as_bytes());
}

fn redirect(stream: &mut TcpStream, to: &str) -> u64 {
    head(
        stream,
        "302 Found",
        &[
            ("Location", to.to_owned()),
            ("Content-Length", "0".to_owned()),
        ],
    );
    0
}

fn not_found(stream: &mut TcpStream) -> u64 {
    head(
        stream,
        "404 Not Found",
        &[("Content-Length", "0".to_owned())],
    );
    0
}

fn whole(stream: &mut TcpStream, body: &[u8]) -> u64 {
    head(
        stream,
        "200 OK",
        &[("Content-Length", body.len().to_string())],
    );
    send_all(stream, body)
}

/// Sends `body` in pieces; how much went out before an error.
fn send_all(stream: &mut TcpStream, body: &[u8]) -> u64 {
    let mut sent = 0;
    for piece in body.chunks(64 * 1024) {
        if stream.write_all(piece).is_err() {
            break;
        }
        sent += piece.len() as u64;
    }
    sent
}

/// Zeros until the client stops taking them, at most [`ENDLESS`] bytes.
fn zeros(stream: &mut TcpStream) -> u64 {
    let piece = vec![0u8; 64 * 1024];
    let mut sent = 0;
    while sent < ENDLESS {
        if stream.write_all(&piece).is_err() {
            break;
        }
        sent += piece.len() as u64;
    }
    sent
}

// ----------------------------------------------------------------- helpers

/// The driver's settings (see [`defaults`]), but checking for updates, as
/// wingspan's own default is.
fn checking() -> Settings {
    Settings {
        check_for_updates: true,
        ..defaults()
    }
}

/// Starts a copy of the app under test in a folder of its own, with
/// `settings` ([`checking`] when `None`) and its update source the server
/// at `base`, and waits for it to be ready.
fn start_app(fx: &Fixtures, base: &str, settings: Option<&Settings>) -> (App, AppFolder) {
    start_app_after(fx, base, settings, |_| {})
}

/// [`start_app`], with `prepare` done to the folder before the start.
fn start_app_after(
    fx: &Fixtures,
    base: &str,
    settings: Option<&Settings>,
    prepare: impl FnOnce(&AppFolder),
) -> (App, AppFolder) {
    set_update_url(Some(base.to_owned()));
    let text = wingspan::settings::render(&settings.cloned().unwrap_or_else(checking));
    let folder = AppFolder::new(fx);
    prepare(&folder);
    (App::start_with(&folder.exe(), Some(&text)), folder)
}

/// Whether a log line is the outcome of a check.
fn is_outcome(line: &str) -> bool {
    (line.starts_with("update: v") && line.ends_with(" is available"))
        || line.starts_with("update: up to date ")
        || line == "update: no releases found"
        || line.starts_with("update: could not check: ")
}

/// Waits for the `n`-th (from 1) outcome of a check in the log; returns it.
fn outcome(n: usize) -> Result<String, String> {
    wait_for(UPDATE_TIMEOUT, || {
        log_lines()
            .into_iter()
            .filter(|l| is_outcome(l))
            .nth(n - 1)
            .ok_or_else(|| format!("no check outcome #{n} in the log; tail: {:?}", log_tail(6)))
    })
}

/// Waits for the `n`-th (from 1) outcome of a download in the log
/// (`update: verified v…` or `update: refused v… (…)`); returns it.
fn verdict(n: usize) -> Result<String, String> {
    wait_for(UPDATE_TIMEOUT, || {
        log_lines()
            .into_iter()
            .filter(|l| l.starts_with("update: verified ") || l.starts_with("update: refused "))
            .nth(n - 1)
            .ok_or_else(|| {
                format!(
                    "no download outcome #{n} in the log; tail: {:?}",
                    log_tail(6)
                )
            })
    })
}

/// The notifications shown so far, as their log lines say.
fn notifications() -> Vec<String> {
    lines_starting_with("tray: notify ")
}

fn lines_starting_with(start: &str) -> Vec<String> {
    log_lines()
        .into_iter()
        .filter(|l| l.starts_with(start))
        .collect()
}

/// A notification's log line.
fn notified(text: &str) -> String {
    format!("tray: notify {text:?}")
}

/// The `available` notification for `version`.
fn available(version: &str) -> String {
    notified(&format!("wingspan v{version} is available"))
}

/// Waits for exactly `want` as the notifications shown so far, in order.
fn notifications_are(want: &[String]) -> Result<(), String> {
    wait_for(TIMEOUT, || {
        let shown = notifications();
        ensure!(shown == want, "notifications {shown:?}, want {want:?}");
        Ok(())
    })
}

/// The tray menu's item texts, read from the open menu (which is closed
/// again). (A notification left on screen cannot keep the driver from
/// opening it: see `open_menu`.)
fn menu_texts(app: &App) -> Result<Vec<String>, String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).map(|(_, items)| items);
    close_menu(app)?;
    Ok(shown?.into_iter().map(|item| item.text).collect())
}

/// The tray menu's `Update to v…` item, as it shows: its text, and whether
/// it is greyed out (`None`: the menu has none).
fn update_item(app: &App) -> Result<Option<(String, bool)>, String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).map(|(_, items)| items);
    close_menu(app)?;
    Ok(shown?
        .into_iter()
        .find(|item| item.text.starts_with("Update to v"))
        .map(|item| (item.text, item.grayed)))
}

/// The menu, as PRD section 6 orders it, with `Update to v<offered>…` when
/// a version is offered.
fn want_menu(offered: Option<&str>) -> Vec<String> {
    let label = format!("wingspan v{APP_VERSION} (test build)");
    let mut want: Vec<String> = [
        label.as_str(),
        "",
        "Enabled",
        "Animation",
        "Excluded apps",
        "Start at login",
        "Check for updates automatically",
        "Check for updates now",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(version) = offered {
        want.push(format!("Update to v{version}…"));
    }
    want.extend(["", "Open log", "Quit"].map(str::to_owned));
    want
}

/// The paths of a download of `version`: the signature, then the exe, each
/// through one redirect.
fn download_paths(version: &str) -> Vec<String> {
    [
        format!("/releases/download/v{version}/wingspan.exe.minisig"),
        "/cdn/wingspan.exe.minisig".to_owned(),
        format!("/releases/download/v{version}/wingspan.exe"),
        "/cdn/wingspan.exe".to_owned(),
    ]
    .to_vec()
}

/// The app under test, started against a server naming [`NEWER`] as the
/// latest release, with its automatic check offering it. Keep `server`
/// bound (`server: _server` at least): a field left to `..` is dropped at
/// once, and the server with it, so a download then cannot connect.
struct Offered {
    fx: Fixtures,
    server: Server,
    app: App,
    s: Start,
    folder: AppFolder,
}

/// [`Offered`]; `change` sets up how the server serves the download.
fn offered_newer(ctx: &Ctx, change: impl FnOnce(&Fixtures, &mut Plan)) -> Result<Offered, String> {
    offered_newer_after(ctx, change, |_| {})
}

/// [`offered_newer`], with `prepare` done to the app's folder before the
/// start.
fn offered_newer_after(
    ctx: &Ctx,
    change: impl FnOnce(&Fixtures, &mut Plan),
    prepare: impl FnOnce(&AppFolder),
) -> Result<Offered, String> {
    let fx = Fixtures::of(ctx)?;
    let mut plan = fx.plan(Latest::Tag(NEWER));
    change(&fx, &mut plan);
    let server = Server::start(plan);
    let (app, folder) = start_app_after(&fx, &server.base(), None, prepare);
    let s = Start::now();
    let found = outcome(1)?;
    ensure!(
        found == format!("update: v{NEWER} is available"),
        "set-up: the check found {found:?}"
    );
    notifications_are(&[available(NEWER)]).map_err(|e| format!("set-up: {e}"))?;
    Ok(Offered {
        fx,
        server,
        app,
        s,
        folder,
    })
}

/// The notification an update click gives at once.
fn updating(version: &str) -> String {
    notified(&format!("Updating to v{version}…"))
}

/// The notification the new version gives once it runs.
fn updated(version: &str) -> String {
    notified(&format!("wingspan was updated to v{version}"))
}

/// Picks `Update to v9.9.9…` and waits for the `n`-th download outcome;
/// checks it is the refusal `code` with its sentence, said in a new
/// notification (`Could not download v9.9.9: …` for a download cut off,
/// `wingspan v9.9.9 was refused. …` for the rest), that the same wingspan
/// runs on, and that nothing in its folder was touched. Returns the paths
/// asked for since the pick.
fn refused(
    app: &mut App,
    server: &Server,
    folder: &AppFolder,
    n: usize,
    code: &str,
    sentence: &str,
) -> Result<Vec<String>, String> {
    let from = server.hits().len();
    let pid = app.pid();
    let before = folder.listing();
    let exe = fs::read(folder.exe()).map_err(|e| format!("read the exe: {e}"))?;
    let told = notified(&match code {
        "truncated" => {
            format!("Could not download v{NEWER}: it was cut off. You still have v{APP_VERSION}.")
        }
        _ => format!("wingspan v{NEWER} was refused. {sentence} You still have v{APP_VERSION}."),
    });
    let told_before = count(&told);
    command(app, CMD_UPDATE)?;
    let got = verdict(n)?;
    let want = format!("update: refused v{NEWER} ({code}): {sentence}");
    ensure!(got == want, "download outcome {got:?}, want {want:?}");
    wait_for(TIMEOUT, || {
        ensure!(count(&told) > told_before, "no log line {told:?}");
        Ok(())
    })?;
    ensure!(
        app.is_running() && app.pid() == pid,
        "wingspan is not running on after the refusal"
    );
    ensure!(
        folder.listing() == before && fs::read(folder.exe()).ok() == Some(exe),
        "the app's folder changed: {:?}, was {before:?}",
        folder.listing()
    );
    Ok(server.paths_from(from))
}

/// Waits for the log line that starts with `start`; returns it.
fn line_starting(start: &str, timeout: Duration) -> Result<String, String> {
    wait_for(timeout, || {
        lines_starting_with(start)
            .pop()
            .ok_or_else(|| format!("no log line starting {start:?}; tail: {:?}", log_tail(6)))
    })
}

/// Picks `Update to v<version>…` and follows the hand-over: the wingspan
/// that ran ends once the new version said it is ready, the new version
/// runs from `exe` (see `App::follow`), said `wingspan <version> started`,
/// and its folder holds no `wingspan.old.exe` within [`OLD_GONE_WITHIN`].
/// Returns the new version's process id.
fn update_to(app: &mut App, version: &str, exe: &Path) -> Result<u32, String> {
    let before = count(&format!("wingspan {version} started"));
    command(app, CMD_UPDATE)?;
    let pid = app
        .follow("update: started ", exe, UPDATE_HANDOVER_TIMEOUT)
        .map_err(|e| format!("the update to v{version}: {e}"))?;
    let started = format!("wingspan {version} started");
    ensure!(
        count(&started) == before + 1,
        "want one more {started:?} line: {:?}",
        log_lines()
    );
    let ready = format!("update: v{version} (pid {pid}) is ready; this copy ends");
    ensure!(
        count(&ready) == 1,
        "the wingspan that ended did not say it saw the new version ready ({ready:?}): {:?}",
        log_lines()
    );
    let folder = exe.parent().ok_or("the exe has no folder")?;
    let names = SwapNames::of("wingspan.exe");
    let old = folder.join(&names.old);
    let gone = Instant::now();
    ensure!(
        wait_until(OLD_GONE_WITHIN, || !old.exists()),
        "{} is still there {:?} after the new version runs; log: {:?}",
        names.old,
        patient(OLD_GONE_WITHIN),
        log_tail(8)
    );
    // How long the old copy took to end once the new version was ready:
    // the new version deletes the file as soon as that process is gone.
    let deleted = lines_starting_with(&format!("update: deleted {}", names.old))
        .pop()
        .unwrap_or_default();
    note(format!(
        "v{version} runs (pid {pid}); {} gone {} ms after that; {deleted}",
        names.old,
        gone.elapsed().as_millis()
    ));
    Ok(pid)
}

// --------------------------------------------------------------- scenarios

/// A newer release: the automatic check (2 s after `ready:` in a test
/// build) finds it, notifies once, and the menu offers `Update to v9.9.9…`
/// between `Check for updates now` and `Open log`. Nothing is downloaded:
/// the only request is for the latest release. The test build says it is
/// one (first log line, the menu's label).
pub fn check_finds_newer(ctx: &Ctx) -> Result<(), String> {
    let Offered { server, app, s, .. } = offered_newer(ctx, |_, _| {})?;
    let lines = log_lines();
    ensure!(
        lines.first().map(String::as_str) == Some(TEST_BUILD_LINE),
        "first log line {:?}, want {TEST_BUILD_LINE:?}",
        lines.first()
    );
    let started = format!("wingspan {APP_VERSION} started");
    ensure!(
        lines.get(1) == Some(&started),
        "second log line {:?}, want {started:?}",
        lines.get(1)
    );
    let menu = menu_texts(&app)?;
    ensure!(
        menu == want_menu(Some(NEWER)),
        "menu {menu:?}, want {:?}",
        want_menu(Some(NEWER))
    );
    holds(OBSERVE, || {
        let paths = server.paths();
        ensure!(
            paths == ["/releases/latest"],
            "requests {paths:?}, want only the latest release"
        );
        ensure!(
            notifications() == [available(NEWER)],
            "notifications {:?}",
            notifications()
        );
        Ok(())
    })?;
    app.quit();
    finish(&s)
}

/// The latest release is the running version: the automatic check says
/// nothing (no notification); `Check for updates now` says it is up to
/// date; so it does when the latest is older. No `Update to` item.
pub fn check_up_to_date(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::Tag(APP_VERSION)));
    let (app, _folder) = start_app(&fx, &server.base(), None);
    let s = Start::now();
    let want = format!("update: up to date (the latest release is v{APP_VERSION})");
    let got = outcome(1)?;
    ensure!(got == want, "automatic check: {got:?}, want {want:?}");
    holds(OBSERVE, || {
        ensure!(
            notifications().is_empty(),
            "the automatic check notified {:?}",
            notifications()
        );
        Ok(())
    })?;
    let up_to_date = notified("wingspan is up to date.");
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(2)?;
    ensure!(got == want, "check now: {got:?}, want {want:?}");
    notifications_are(std::slice::from_ref(&up_to_date))?;

    server.set(|plan| plan.latest = Latest::Tag(OLDER));
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(3)?;
    let want = format!("update: up to date (the latest release is v{OLDER})");
    ensure!(
        got == want,
        "check now, older latest: {got:?}, want {want:?}"
    );
    notifications_are(&[up_to_date.clone(), up_to_date])?;
    let menu = menu_texts(&app)?;
    ensure!(menu == want_menu(None), "menu {menu:?}");
    let paths = server.paths();
    ensure!(
        paths == ["/releases/latest"; 3],
        "requests {paths:?}, want three for the latest release"
    );
    app.quit();
    finish(&s)
}

/// No release to see: a redirect to `/releases` (none yet), then 404 (an
/// anonymous request to a private repository): the automatic check says
/// nothing; `Check for updates now` says no releases were found, both
/// times.
pub fn check_no_releases(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::NoReleases));
    let (app, _folder) = start_app(&fx, &server.base(), None);
    let s = Start::now();
    let want = "update: no releases found";
    let got = outcome(1)?;
    ensure!(got == want, "automatic check: {got:?}");
    holds(OBSERVE, || {
        ensure!(
            notifications().is_empty(),
            "the automatic check notified {:?}",
            notifications()
        );
        Ok(())
    })?;
    let none = notified("No wingspan releases found.");
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(2)?;
    ensure!(got == want, "check now: {got:?}");
    notifications_are(std::slice::from_ref(&none))?;

    server.set(|plan| plan.latest = Latest::NotFound);
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(3)?;
    ensure!(got == want, "check now, 404: {got:?}");
    notifications_are(&[none.clone(), none])?;
    let paths = server.paths();
    ensure!(
        paths == ["/releases/latest"; 3],
        "requests {paths:?}, want three for the latest release"
    );
    app.quit();
    finish(&s)
}

/// The update source does not answer (nothing listens): the automatic
/// check is logged and says nothing; the core is unaffected (a maximize
/// enters, a restore comes home); and the next check still happens: once
/// the server is up, `Check for updates now` finds the newer release.
pub fn offline_check_is_quiet(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let port = free_port();
    let (app, _folder) = start_app(&fx, &base(port), None);
    let s = Start::now();
    let got = outcome(1)?;
    ensure!(
        got.starts_with("update: could not check: "),
        "automatic check while offline: {got:?}"
    );
    holds(OBSERVE, || {
        ensure!(
            notifications().is_empty(),
            "the check notified {:?}",
            notifications()
        );
        Ok(())
    })?;

    let w = TestWindow::open("e2e update offline");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("after the check: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the check: {e}"))?;

    let server = Server::start_on(port, fx.plan(Latest::Tag(NEWER)));
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(2)?;
    ensure!(
        got == format!("update: v{NEWER} is available"),
        "the check once the server is up: {got:?}"
    );
    notifications_are(&[available(NEWER)])?;
    ensure!(
        server.paths() == ["/releases/latest"],
        "requests {:?}",
        server.paths()
    );
    app.quit();
    finish(&s)
}

/// `check_for_updates = false` in the settings file before the start: no
/// request reaches the server within 10 s of `ready:` (the timer did
/// fire: the log says the check was skipped). `Check for updates now`
/// still checks, and the server does get that request.
pub fn auto_check_respects_setting(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::Tag(NEWER)));
    let settings = Settings {
        check_for_updates: false,
        ..checking()
    };
    let (app, _folder) = start_app(&fx, &server.base(), Some(&settings));
    let ready = Instant::now();
    let s = Start::now();
    let skipped = "update: automatic check skipped: check_for_updates is off";
    let silent = || {
        let paths = server.paths();
        ensure!(paths.is_empty(), "requests {paths:?} with checking off");
        Ok(())
    };
    wait_for(UPDATE_TIMEOUT, || {
        silent()?;
        ensure!(count(skipped) == 1, "no log line {skipped:?}");
        Ok(())
    })?;
    holds(QUIET_AFTER_READY.saturating_sub(ready.elapsed()), silent)?;
    ensure!(
        lines_starting_with("update: checking").is_empty() && notifications().is_empty(),
        "a check ran with checking off: {:?}",
        log_lines()
    );

    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(1)?;
    ensure!(
        got == format!("update: v{NEWER} is available"),
        "check now: {got:?}"
    );
    notifications_are(&[available(NEWER)])?;
    ensure!(
        server.paths() == ["/releases/latest"],
        "requests {:?}",
        server.paths()
    );
    app.quit();
    finish(&s)
}

/// The latest release is a pre-release (`v9.9.9-rc.1`): not offered, no
/// notification, no `Update to` item, and the update command does
/// nothing (no download).
pub fn prerelease_is_not_offered(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::Tag("9.9.9-rc.1")));
    let (app, _folder) = start_app(&fx, &server.base(), None);
    let s = Start::now();
    let got = outcome(1)?;
    let want = "update: up to date (the latest release is v9.9.9-rc.1)";
    ensure!(got == want, "automatic check: {got:?}, want {want:?}");
    let menu = menu_texts(&app)?;
    ensure!(menu == want_menu(None), "menu {menu:?}");
    command(&app, CMD_UPDATE)?;
    logs("update: nothing is offered")?;
    holds(OBSERVE, || {
        ensure!(notifications().is_empty(), "notified {:?}", notifications());
        let paths = server.paths();
        ensure!(
            paths == ["/releases/latest"],
            "requests {paths:?}, want only the latest release"
        );
        Ok(())
    })?;
    app.quit();
    finish(&s)
}

/// A download whose bytes do not match the signature (one byte of the exe
/// changed) is refused, and so is one signed with a key wingspan does not
/// trust; each is said in a notification, and wingspan runs on.
pub fn bad_signature_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        server,
        mut app,
        s,
        folder,
    } = offered_newer(ctx, |_, plan| {
        plan.served = Served::OneByteChanged;
    })?;
    let paths = refused(
        &mut app,
        &server,
        &folder,
        1,
        "bad-signature",
        "Its signature does not match the download.",
    )?;
    ensure!(
        paths == download_paths(NEWER),
        "requests {paths:?}, want {:?}",
        download_paths(NEWER)
    );
    server.set(|plan| {
        plan.served = Served::Whole;
        plan.sig = fx.read("newer.other-key.minisig");
    });
    refused(
        &mut app,
        &server,
        &folder,
        2,
        "untrusted-key",
        "It is not signed with wingspan's key.",
    )?;
    app.quit();
    finish(&s)
}

/// A genuine signature with the right key, but for another file (its
/// signed comment names `other.exe`): refused.
pub fn wrong_file_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        mut app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |fx, plan| {
        plan.sig = fx.read("newer.wrong-file.minisig");
    })?;
    refused(
        &mut app,
        &server,
        &folder,
        1,
        "wrong-file",
        "Its signature is for another file or version.",
    )?;
    app.quit();
    finish(&s)
}

/// A genuine, correctly signed older release (v0.0.0) served as v9.9.9:
/// a downgrade, refused.
pub fn downgrade_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        mut app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("older.exe");
        plan.sig = fx.read("older.exe.minisig");
    })?;
    refused(
        &mut app,
        &server,
        &folder,
        1,
        "not-newer",
        "It is not newer than the version you have.",
    )?;
    app.quit();
    finish(&s)
}

/// The exe's download is cut off after half (its `Content-Length` says
/// all of it): refused as cut off.
pub fn truncated_download_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        server,
        mut app,
        s,
        folder,
    } = offered_newer(ctx, |_, plan| {
        plan.served = Served::CutOff;
    })?;
    refused(
        &mut app,
        &server,
        &folder,
        1,
        "truncated",
        "The download was cut off.",
    )?;
    let exe = server.finished("/cdn/wingspan.exe")?;
    let half = fx.read("newer.exe").len() as u64 / 2;
    ensure!(
        exe.sent == half,
        "set-up: the server sent {} bytes, want half, {half}",
        exe.sent
    );
    app.quit();
    finish(&s)
}

/// An exe larger than 20 MiB: refused at once when its `Content-Length`
/// says so, and, with none, once 20 MiB have come (the server never gets
/// to send all it would). The refusal names that cap.
pub fn oversized_download_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        mut app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |_, plan| {
        plan.served = Served::DeclaredHuge;
    })?;
    let sentence = "The download is larger than 20 MiB.";
    ensure!(
        Refusal::TooLarge(MAX_EXE_BYTES).sentence() == sentence,
        "the cap is no longer 20 MiB: {:?}",
        Refusal::TooLarge(MAX_EXE_BYTES).sentence()
    );
    refused(&mut app, &server, &folder, 1, "too-large", sentence)?;
    let declared = server.finished("/cdn/wingspan.exe")?;
    note(format!(
        "Content-Length {ENDLESS}: the server got {} bytes out",
        declared.sent
    ));
    ensure!(
        declared.sent < MAX_EXE_BYTES as u64,
        "the server got {} bytes out though the Content-Length was refused",
        declared.sent
    );

    server.set(|plan| plan.served = Served::Endless);
    refused(&mut app, &server, &folder, 2, "too-large", sentence)?;
    let endless = server.finished("/cdn/wingspan.exe")?;
    note(format!(
        "no Content-Length: the server got {} bytes out",
        endless.sent
    ));
    ensure!(
        endless.sent < ENDLESS,
        "the server sent all {ENDLESS} bytes: the download was not stopped"
    );
    app.quit();
    finish(&s)
}

/// The exe's download is sent on to another host (`localhost`, the same
/// server under another name): refused before it is followed, and the
/// user is told the host only, never the address. Then a chain of three
/// redirects on the same host: refused at the third.
pub fn redirect_to_other_host_is_refused(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        mut app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |_, plan| {
        plan.served = Served::ElsewhereRedirect;
    })?;
    let port = server.port;
    let sentence = "The download was sent on to an address wingspan does not trust (localhost).";
    let paths = refused(&mut app, &server, &folder, 1, "redirect", sentence)?;
    let want = &download_paths(NEWER)[..3];
    ensure!(
        paths == want,
        "requests {paths:?}, want {want:?} (and nothing from the other host)"
    );
    ensure!(
        server
            .hits()
            .iter()
            .all(|h| h.host == format!("127.0.0.1:{port}")),
        "a request came for another host: {:?}",
        server.hits()
    );

    server.set(|plan| plan.served = Served::LongRedirects);
    let sentence = format!("The download was sent on more than {MAX_REDIRECTS} times.");
    let paths = refused(
        &mut app,
        &server,
        &folder,
        2,
        "too-many-redirects",
        &sentence,
    )?;
    let mut want = download_paths(NEWER)[..3].to_vec();
    want.extend(["/cdn/hop/1".to_owned(), "/cdn/hop/2".to_owned()]);
    ensure!(paths == want, "requests {paths:?}, want {want:?}");
    app.quit();
    finish(&s)
}

// ------------------------------------------------------- install, roll back

/// `Update to v9.9.9…`: `Updating to v9.9.9…` is said at once; the
/// signature, then the exe, each through one redirect, are downloaded and
/// verified; the exe is swapped, and the new version runs: the process
/// running is 9.9.9 (its log's `started` line says so), from the same
/// path, with the exe's bytes (`newer.exe`'s), and the version before
/// (`wingspan.old.exe`) is gone within [`OLD_GONE_WITHIN`]. The settings
/// file is as it was, the new version's tray icon is there and says it
/// was updated, and a maximize enters. The exe the user started carried a
/// Mark-of-the-Web (as a download does); the installed one carries none
/// (wingspan writes its bytes itself), so Windows asks nothing when it
/// starts.
pub fn update_installs_and_restarts(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        server,
        mut app,
        s,
        folder,
    } = offered_newer_after(
        ctx,
        |_, _| {},
        |folder| {
            fs::write(folder.mark(), "[ZoneTransfer]\r\nZoneId=3\r\n")
                .unwrap_or_else(|e| panic!("mark the exe as downloaded: {e}"));
        },
    )?;
    ensure!(
        fs::read_to_string(folder.mark()).is_ok_and(|mark| mark.contains("ZoneId=3")),
        "set-up: the exe carries no Mark-of-the-Web"
    );
    let settings = fs::read(app.settings_file()).map_err(|e| format!("read the settings: {e}"))?;
    let old_pid = app.pid();
    update_to(&mut app, NEWER, &folder.exe())?;
    ensure!(app.pid() != old_pid, "the same process runs");
    logs(&updating(NEWER))?;
    logs(&updated(NEWER))?;
    let paths = server.paths_from(1);
    ensure!(
        paths.starts_with(&download_paths(NEWER)),
        "requests {paths:?}, want {:?} first",
        download_paths(NEWER)
    );
    let exe = server.finished("/cdn/wingspan.exe")?;
    ensure!(
        exe.sent == fx.read("newer.exe").len() as u64,
        "the exe went out as {} bytes",
        exe.sent
    );
    same_bytes(&folder.exe(), &fx.path("newer.exe"))?;
    ensure!(
        fs::metadata(folder.mark()).is_err(),
        "the installed exe carries a Mark-of-the-Web"
    );
    let want = [("wingspan.exe".to_owned(), fx.read("newer.exe").len() as u64)];
    ensure!(
        folder.listing() == want,
        "the app's folder holds {:?}, want only the new exe",
        folder.listing()
    );
    ensure!(
        fs::read(app.settings_file()).ok() == Some(settings),
        "the settings file changed"
    );
    wait_for(TIMEOUT, || icon_rect(app.window()?))
        .map_err(|e| format!("the new version's tray icon: {e}"))?;
    let w = TestWindow::open("e2e updated");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("after the update: {e}"))?;
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the update: {e}"))?;
    app.quit();
    finish(&s)
}

/// Start at login on, so wingspan runs from the installed copy (handed
/// over to from the copy the user started): the update replaces the
/// installed copy in place, and the `Run` value, unchanged, still starts
/// it: the new version.
pub fn update_keeps_start_at_login(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::Tag(NEWER)));
    set_update_url(Some(server.base()));
    let download = AppFolder::new(&fx);
    fresh_folders(Some(&wingspan::settings::render(&Settings {
        start_at_login: true,
        ..checking()
    })));
    let installed = installed()?;
    let mut app = App::launch_here(&download.exe(), &[]);
    app.follow_handover()
        .map_err(|e| format!("set-up: the hand-over to the installed copy: {e}"))?;
    let s = Start::now();
    let value = wanted(&installed);
    run_value_is(Some(&value))?;
    same_bytes(&installed, &fx.app())?;
    let found = outcome(1)?;
    ensure!(
        found == format!("update: v{NEWER} is available"),
        "set-up: the installed copy's check found {found:?}"
    );
    update_to(&mut app, NEWER, &installed)?;
    same_bytes(&installed, &fx.path("newer.exe"))?;
    run_value_is(Some(&value))?;
    ensure!(
        lines_starting_with("hand-over: started ").len() == 1,
        "a second hand-over: {:?}",
        lines_starting_with("hand-over:")
    );
    app.quit();
    finish(&s)
}

/// Start at login on, with the fixture `on_disk` as the installed copy;
/// the user starts the fixture `started` from a folder of its own, and it
/// hands over to the installed copy (see `App::follow_handover`). Returns
/// the wingspan that runs then, the installed copy's path and the log's
/// `hand-over:` lines.
fn hand_over_between(
    fx: &Fixtures,
    on_disk: &str,
    started: &str,
) -> Result<(App, PathBuf, Vec<String>), String> {
    fresh_folders(Some(&wingspan::settings::render(&written_at_login(true))));
    let place = installed()?;
    let folder = place.parent().ok_or("the installed copy has no folder")?;
    fs::create_dir_all(folder).map_err(|e| format!("set-up: {e}"))?;
    fs::copy(fx.path(on_disk), &place).map_err(|e| format!("set-up: {e}"))?;
    set_run_value(&wanted(&place))?;
    let download = AppFolder::of(fx, started);
    let mut app = App::launch_here(&download.exe(), &[]);
    let handed = app.follow_handover()?;
    run_value_is(Some(&wanted(&place)))?;
    Ok((app, place, handed))
}

/// Start at login on, and the installed copy is a release candidate,
/// v0.1.0-rc.1 (`rc.exe`), newer than the copy the user starts, v0.0.1:
/// that copy keeps the installed one (an installed copy is never replaced
/// by an older one), says so, and hands over to it. The installed copy,
/// with its own bytes, is what runs, and it says it is v0.1.0-rc.1.
pub fn handover_keeps_newer_installed_rc(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let fx = Fixtures::of(ctx)?;
    let s = Start::now();
    let (app, installed, handed) = hand_over_between(&fx, "rc.exe", "wingspan.exe")?;
    let kept = format!(
        "hand-over: kept {} (version {RC}, not older than {APP_VERSION})",
        installed.display()
    );
    ensure!(
        handed.contains(&kept),
        "want {kept:?} among the hand-over lines: {handed:?}"
    );
    same_bytes(&installed, &fx.path("rc.exe"))?;
    logs(&format!("wingspan {RC} started"))?;
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// Start at login on, and the installed copy is v0.0.1 (`wingspan.exe`);
/// the user starts a release candidate, v0.1.0-rc.1 (`rc.exe`), which is
/// newer: it copies itself over the installed copy, says why, and hands
/// over to it. The installed copy, now `rc.exe`'s exact bytes, is what
/// runs, and v0.0.1 never started.
pub fn handover_rc_replaces_older_installed_copy(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let fx = Fixtures::of(ctx)?;
    let s = Start::now();
    let (app, installed, handed) = hand_over_between(&fx, "wingspan.exe", "rc.exe")?;
    let copied = format!(
        "hand-over: copied version {RC} over {} (it is version {APP_VERSION})",
        installed.display()
    );
    ensure!(
        handed.contains(&copied),
        "want {copied:?} among the hand-over lines: {handed:?}"
    );
    same_bytes(&installed, &fx.path("rc.exe"))?;
    let started = format!("wingspan {RC} started");
    ensure!(
        count(&started) == 2 && count(&format!("wingspan {APP_VERSION} started")) == 0,
        "want {started:?} twice (the copy started, then the installed one) and no v{APP_VERSION}: {:?}",
        log_lines()
    );
    note(handed.join("; "));
    app.quit();
    finish(&s)
}

/// A newer version is offered and the notification is not acted on:
/// nothing is downloaded (the only request is for the latest release) and
/// the exe is as it was; a check asked for later offers it again, and
/// still nothing is downloaded, up to the quit.
pub fn declining_changes_nothing(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    let before = folder.listing();
    let exe = fs::read(folder.exe()).map_err(|e| format!("read the exe: {e}"))?;
    let unchanged = |checks: usize| {
        let paths = server.paths();
        ensure!(
            paths == vec!["/releases/latest"; checks],
            "requests {paths:?}, want {checks} for the latest release"
        );
        ensure!(
            folder.listing() == before && fs::read(folder.exe()).ok().as_ref() == Some(&exe),
            "the app's folder changed: {:?}, was {before:?}",
            folder.listing()
        );
        Ok(())
    };
    holds(DECLINED_FOR, || unchanged(1))?;
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(2)?;
    ensure!(
        got == format!("update: v{NEWER} is available"),
        "check now: {got:?}"
    );
    let menu = menu_texts(&app)?;
    ensure!(
        menu == want_menu(Some(NEWER)),
        "menu {menu:?}, want {:?}",
        want_menu(Some(NEWER))
    );
    holds(OBSERVE, || unchanged(2))?;
    ensure!(
        lines_starting_with("update: downloading").is_empty(),
        "a download started: {:?}",
        log_lines()
    );
    app.quit();
    unchanged(2)?;
    finish(&s)
}

/// The "newer" exe is signed as it should be but cannot start: it ends at
/// once when it is started with `--handover` (`broken.exe`, see
/// `tests/fixtures/broken-updates`). The update says it failed and that
/// v0.0.1 still runs; the same wingspan runs on, from an exe with its own
/// bytes again, nothing else is left in its folder, and its work never
/// stopped: a window that had its own desktop before the click still has
/// it, and restored it comes home.
pub fn failed_start_rolls_back(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        mut app,
        s,
        folder,
        server: _server,
        ..
    } = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("broken.exe");
        plan.sig = fx.read("broken.exe.minisig");
    })?;
    let pid = app.pid();
    let w = TestWindow::open("e2e update rolled back");
    maximize_by_api(&w);
    let own = entered(&w, s.home, &s.desktops).map_err(|e| format!("set-up: {e}"))?;
    command(&app, CMD_UPDATE)?;
    let refusal = Refusal::DidNotStart(format!("it ended with exit code {BROKEN_EXIT}"));
    let want = format!(
        "update: v{NEWER} not installed ({}): {}",
        refusal.code(),
        refusal.sentence()
    );
    let got = line_starting(&format!("update: v{NEWER} not installed"), INSTALL_TIMEOUT)?;
    ensure!(got == want, "outcome {got:?}, want {want:?}");
    logs(&notified(&failed_text(&refusal, APP_VERSION)))?;
    logs(&format!(
        "update: rolled back: wingspan.exe is v{APP_VERSION} again"
    ))?;
    ensure!(
        app.is_running() && app.pid() == pid,
        "the wingspan that ran is not running on"
    );
    same_bytes(&folder.exe(), &fx.app())?;
    wait_for(TIMEOUT, || {
        let left = folder.listing();
        ensure!(
            left.len() == 1 && left[0].0 == "wingspan.exe",
            "the app's folder holds {left:?}, want only wingspan.exe"
        );
        Ok(())
    })?;
    let running = running_wingspans()?;
    ensure!(
        running == [pid],
        "wingspans running: {running:?}, want {pid}"
    );
    ensure!(
        desktop_of(w.hwnd()) == Some(own) && current() == own,
        "the window is no longer on its own desktop, on screen"
    );
    restore_by_api(&w);
    back_home(&w, s.home, &s.desktops, None).map_err(|e| format!("after the roll-back: {e}"))?;
    app.quit();
    finish(&s)
}

/// The current user may not write to a folder (a deny entry for the
/// folder's "add a file", which a folder like Program Files gives a user
/// in effect); removed again when dropped.
struct WriteDenied {
    dir: PathBuf,
    who: String,
}

impl WriteDenied {
    fn on(dir: &Path) -> Result<WriteDenied, String> {
        let me = Command::new("whoami")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("whoami: {e}"))?;
        let who = String::from_utf8_lossy(&me.stdout).trim().to_owned();
        ensure!(
            me.status.success() && !who.is_empty(),
            "whoami: {}",
            me.status
        );
        let denied = WriteDenied {
            dir: dir.to_owned(),
            who,
        };
        denied.icacls(&["/deny", &format!("{}:(WD)", denied.who)])?;
        Ok(denied)
    }

    fn icacls(&self, args: &[&str]) -> Result<(), String> {
        let done = Command::new("icacls")
            .arg(&self.dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("icacls: {e}"))?;
        ensure!(done.success(), "icacls {args:?}: {done}");
        Ok(())
    }
}

impl Drop for WriteDenied {
    fn drop(&mut self) {
        let _ = self.icacls(&["/remove:d", &self.who.clone()]);
    }
}

/// The folder wingspan runs from cannot be written to: the update says it
/// failed because of that, and nothing changes (the same wingspan runs,
/// its folder holds what it held). Nothing is retried elevated.
pub fn read_only_folder_changes_nothing(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        mut app,
        s,
        folder,
        server: _server,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    let denied = WriteDenied::on(&folder.dir)?;
    ensure!(
        fs::write(folder.file("probe.txt"), "x").is_err(),
        "set-up: the folder can still be written to"
    );
    let before = folder.listing();
    let exe = fs::read(folder.exe()).map_err(|e| format!("read the exe: {e}"))?;
    let pid = app.pid();
    command(&app, CMD_UPDATE)?;
    let want = format!(
        "update: v{NEWER} not installed (not-writable): {}",
        Refusal::NotWritable.sentence()
    );
    let got = line_starting(&format!("update: v{NEWER} not installed"), INSTALL_TIMEOUT)?;
    ensure!(got == want, "outcome {got:?}, want {want:?}");
    logs(&notified(&format!(
        "Update failed: the folder wingspan runs from cannot be written to. Still running v{APP_VERSION}. Get the new version from https://github.com/isarns/wingspan/releases."
    )))?;
    ensure!(
        app.is_running() && app.pid() == pid,
        "the wingspan that ran is not running on"
    );
    ensure!(
        folder.listing() == before && fs::read(folder.exe()).ok() == Some(exe),
        "the app's folder changed: {:?}, was {before:?}",
        folder.listing()
    );
    drop(denied);
    app.quit();
    finish(&s)
}

/// A window has its own desktop when the update is picked: before the
/// wingspan that ran ends, it sends it home (rule 8, said in its log), so
/// it is home, still maximized, with no desktop left over; the new version
/// leaves it alone (it was maximized before it started), and restored and
/// maximized again, it enters with the new version.
pub fn update_during_tracking_sends_windows_home(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        mut app,
        s,
        folder,
        server: _server,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    let w = TestWindow::open("e2e update tracked");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("set-up: {e}"))?;
    update_to(&mut app, NEWER, &folder.exe())?;
    settles(|| all_home_maximized(&s, &[("the window", &w)]))
        .map_err(|e| format!("after the update: {e}"))?;
    let lines = log_lines();
    let position = |want: &str| lines.iter().position(|l| l.starts_with(want));
    let quits = position(&format!("update: v{NEWER} runs; wingspan quits for it"));
    let leave = position(&format!("leave {} reason=quit", log_id(&w)));
    let free = position("update: hand-over: letting go of the single-instance mutex");
    let taken = position("hand-over: this copy has the single-instance mutex");
    ensure!(
        quits.is_some() && leave > quits && free > leave && taken > free,
        "want the quit for the new version, the window's quit leave, the mutex let go of, then taken by the new version: {lines:?}"
    );
    ensure!(
        logged("enter", &log_id(&w)).len() == 1,
        "the new version entered the window: {:?}",
        logged("enter", &log_id(&w))
    );
    still_enters(&s, &w).map_err(|e| format!("with the new version: {e}"))?;
    app.quit();
    finish(&s)
}

/// Power was lost between the update's two renames: in the installed
/// copy's folder (start at login on) there is no `wingspan.exe`, only the
/// version before as `wingspan.old.exe` and the new one, written, as
/// `wingspan.exe.update`. Started, `wingspan.old.exe` puts itself back as
/// `wingspan.exe` (said in its log), deletes the new file, and runs
/// without a hand-over (it runs from the installed copy's place now); the
/// `Run` value is as it was. Started again from there, it starts as any
/// other time.
pub fn power_loss_repair(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let fx = Fixtures::of(ctx)?;
    let s = Start::now();
    fresh_folders(Some(&wingspan::settings::render(&written_at_login(true))));
    let installed = installed()?;
    let dir = installed
        .parent()
        .ok_or("the installed copy has no folder")?
        .to_owned();
    let names = SwapNames::of("wingspan.exe");
    fs::create_dir_all(&dir).map_err(|e| format!("set-up: {e}"))?;
    fs::copy(fx.app(), dir.join(&names.old)).map_err(|e| format!("set-up: {e}"))?;
    fs::copy(fx.path("newer.exe"), dir.join(&names.new)).map_err(|e| format!("set-up: {e}"))?;
    let value = wanted(&installed);
    set_run_value(&value)?;
    let mut app = App::launch_here(&dir.join(&names.old), &[]);
    app.ready();
    logs(
        "update: wingspan.exe was missing (an update was cut off); this copy, wingspan.old.exe, put itself back in its place",
    )?;
    same_bytes(&installed, &fx.app())?;
    let left = listing(&dir);
    ensure!(
        left.len() == 1 && left[0].0 == "wingspan.exe",
        "the installed copy's folder holds {left:?}, want only wingspan.exe"
    );
    ensure!(
        lines_starting_with("hand-over").is_empty(),
        "a hand-over: {:?}",
        lines_starting_with("hand-over")
    );
    run_value_is(Some(&value))?;
    // Windows keeps naming the process after the file it was started from
    // (`wingspan.old.exe`): no process named `wingspan.exe` runs.
    let others = running_wingspans()?;
    ensure!(
        app.is_running() && others.is_empty(),
        "want only the repaired copy (pid {}) running: it runs {}, wingspan.exe processes {others:?}",
        app.pid(),
        app.is_running()
    );
    note(format!(
        "Windows names the running exe {:?}",
        exe_path(app.pid())
    ));
    app.quit();

    let app = App::start_again(&installed);
    let said: Vec<String> = lines_starting_with("update:")
        .into_iter()
        .filter(|l| !l.starts_with("update: automatic check skipped"))
        .collect();
    ensure!(said.is_empty(), "started again: {said:?}");
    app.quit();
    finish(&s)
}

/// Two updates in a row: to v9.9.9, then, once the new version's own check
/// (asked for) finds v10.0.0, from it to v10.0.0; each time the version
/// before is gone, and the last one runs from the same path with
/// `newest.exe`'s bytes.
pub fn second_update_after_first(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        server,
        mut app,
        s,
        folder,
    } = offered_newer(ctx, |_, _| {})?;
    update_to(&mut app, NEWER, &folder.exe())?;
    server.set(|plan| {
        plan.latest = Latest::Tag(NEWEST);
        plan.exe = fx.read("newest.exe");
        plan.sig = fx.read("newest.exe.minisig");
    });
    command(&app, CMD_CHECK_NOW)?;
    let available = format!("update: v{NEWEST} is available");
    line_starting(&available, UPDATE_TIMEOUT)?;
    update_to(&mut app, NEWEST, &folder.exe())?;
    same_bytes(&folder.exe(), &fx.path("newest.exe"))?;
    logs(&updated(NEWEST))?;
    ensure!(
        folder.listing().len() == 1,
        "the app's folder holds {:?}",
        folder.listing()
    );
    app.quit();
    finish(&s)
}

/// `SetErrorMode`'s "no message box for a critical error": a program that
/// cannot load a DLL then just ends, with no box waiting for a click.
const SEM_FAILCRITICALERRORS: u32 = 0x0001;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Sets the driver's error mode, which the processes it starts inherit.
    fn SetErrorMode(mode: u32) -> u32;
}

/// The planted `winhttp.dll` of `planted_dll_is_ignored`.
const PLANTED_DLL: &str = "not a DLL: a planted winhttp.dll that wingspan must never load\n";

/// A file named `winhttp.dll` that is no DLL lies next to the exe (as one
/// planted in a downloads folder would): wingspan loads the DLLs it
/// imports from System32 only, so it starts as ever, and its checks, which
/// go through WinHTTP, work.
///
/// So that this can fail: `winhttp.dll` must not be one of Windows' known
/// DLLs (those are never looked for next to an exe), and the control, the
/// same build linked without that search order (`nodllflag.exe`), next to
/// the same planted file, must not start at all (the loader takes the
/// planted file and gives up before wingspan's first line).
pub fn planted_dll_is_ignored(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let known = Command::new("reg")
        .args([
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("set-up: reg query: {e}"))?;
    let known = String::from_utf8_lossy(&known.stdout).to_ascii_lowercase();
    ensure!(
        known.contains("kernel32.dll") && !known.contains("winhttp.dll"),
        "set-up: winhttp.dll is one of the known DLLs, or they cannot be read: {known:?}"
    );

    let control = AppFolder::of(&fx, "nodllflag.exe");
    fs::write(control.file("winhttp.dll"), PLANTED_DLL)
        .map_err(|e| format!("set-up: plant winhttp.dll: {e}"))?;
    fresh_folders(Some(&wingspan::settings::render(&defaults())));
    // SAFETY: plain calls; the mode is put back right after the start.
    let before = unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let started = launch(&control.exe());
    // SAFETY: as above.
    unsafe { SetErrorMode(before) };
    let mut child = started.map_err(|e| format!("set-up: start the control: {e}"))?;
    let ended = wait_for_exit(&mut child, patient(READY_TIMEOUT));
    if ended.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let control_log = log_lines();
    ensure!(
        ended.is_some_and(|status| !status.success()) && control_log.is_empty(),
        "set-up: the control (no DLL search order) started next to the planted winhttp.dll, so this scenario would prove nothing: ended {ended:?}, log {control_log:?}"
    );
    note(format!(
        "the control ended before its first line: {}",
        ended.map_or_else(String::new, |status| status.to_string())
    ));

    let server = Server::start(fx.plan(Latest::Tag(NEWER)));
    set_update_url(Some(server.base()));
    let folder = AppFolder::new(&fx);
    fs::write(folder.file("winhttp.dll"), PLANTED_DLL)
        .map_err(|e| format!("set-up: plant winhttp.dll: {e}"))?;
    fresh_folders(Some(&wingspan::settings::render(&checking())));
    let mut app = App::launch_here(&folder.exe(), &[]);
    app.ready();
    let s = Start::now();
    let want = format!("update: v{NEWER} is available");
    let got = outcome(1)?;
    ensure!(got == want, "the automatic check: {got:?}");
    command(&app, CMD_CHECK_NOW)?;
    let got = outcome(2)?;
    ensure!(got == want, "check now: {got:?}");
    ensure!(app.is_running(), "wingspan stopped");
    app.quit();
    finish(&s)
}

/// Posts `WM_CLOSE` to `app`'s window, as the tray's `Quit` does, without
/// waiting for anything.
fn ask_to_quit(app: &App) -> Result<(), String> {
    let window = app.window()?;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }
        .map_err(|e| format!("post WM_CLOSE: {e}"))
}

/// A quit once the swap has begun waits for it (it is put off, said in the
/// log and a notification), so it never cuts the swap or its roll-back
/// short: the new version (`slow-broken.exe`) ends 5 s after it was
/// started, never saying it runs, and the quit comes in between. The
/// version before goes back in its place, and only then wingspan quits:
/// its exe is its own again, nothing else is in its folder, and no wingspan
/// runs.
pub fn quit_during_update_waits_for_it(ctx: &Ctx) -> Result<(), String> {
    let put_off = "quit: put off until the update under way is done";
    let Offered {
        fx,
        mut app,
        s,
        folder,
        server: _server,
        ..
    } = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("slow-broken.exe");
        plan.sig = fx.read("slow-broken.exe.minisig");
    })?;
    let pid = app.pid();
    command(&app, CMD_UPDATE)?;
    // The new version runs, and nothing has said it runs yet: the swap is
    // under way, and stays so for about 5 s.
    line_starting("update: started ", INSTALL_TIMEOUT)?;
    ask_to_quit(&app)?;
    logs(put_off)?;
    logs(&notified(
        "Quitting waits for the update under way. If the update works, the new version keeps running.",
    ))?;
    app.ends_within(patient(UPDATE_HANDOVER_TIMEOUT))
        .ok_or("wingspan still runs long after the quit")?;
    let lines = log_lines();
    let at = |want: &str| lines.iter().position(|l| l == want);
    let (waited, back, quits) = (
        at(put_off),
        at(&format!(
            "update: rolled back: wingspan.exe is v{APP_VERSION} again"
        )),
        at("quit: the update is done; wingspan quits now"),
    );
    ensure!(
        waited.is_some()
            && back > waited
            && quits > back
            && lines.last().map(String::as_str) == Some("quit"),
        "want the quit put off, the roll-back, then the quit: {lines:?}"
    );
    same_bytes(&folder.exe(), &fx.app())?;
    ensure!(
        folder.listing().len() == 1,
        "the app's folder holds {:?}",
        folder.listing()
    );
    ensure!(
        !process_alive(pid) && running_wingspans()?.is_empty(),
        "a wingspan still runs"
    );
    finish(&s)
}

/// `Start at login` picked while an update's swap is under way (the new
/// version, `slow-broken.exe`, ends 5 s after it was started, never saying
/// it runs): the exe in the app's folder is the new version then, which has
/// not proven itself, so the pick is refused, said in the log, and nothing
/// is copied or registered. Once the version before is back and runs on,
/// the same pick turns start at login on, with the version before's exe as
/// the installed copy.
pub fn start_at_login_waits_for_the_swap(ctx: &Ctx) -> Result<(), String> {
    let _cleanup = RunValueCleanup;
    let Offered {
        fx,
        app,
        s,
        server: _server,
        ..
    } = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("slow-broken.exe");
        plan.sig = fx.read("slow-broken.exe.minisig");
    })?;
    let installed = installed()?;
    let registered = wingspan::autostart::registered;
    ensure!(
        registered().is_none() && !installed.exists(),
        "set-up: a Run value or an installed copy is there"
    );
    let whose = |path: &Path| match fs::read(path) {
        Err(_) => "none".to_owned(),
        Ok(bytes) if bytes == *fx.read("slow-broken.exe") => {
            "slow-broken.exe's bytes (the new version, not yet proven)".to_owned()
        }
        Ok(bytes) if bytes == *fx.read("wingspan.exe") => "wingspan.exe's bytes".to_owned(),
        Ok(bytes) => format!("{} other bytes", bytes.len()),
    };
    // The `n`-th (from 0) outcome of a change of start at login.
    let change = |n: usize| {
        wait_for(TIMEOUT, || {
            log_lines()
                .into_iter()
                .filter(|l| {
                    l.starts_with("start at login: turned ")
                        || l.starts_with("start at login: cannot turn it ")
                })
                .nth(n)
                .ok_or_else(|| {
                    format!(
                        "no outcome #{} of a change of start at login; tail: {:?}",
                        n + 1,
                        log_tail(6)
                    )
                })
        })
    };
    command(&app, CMD_UPDATE)?;
    // The new version runs, and nothing has said it runs yet: the swap is
    // under way, and stays so for about 5 s.
    line_starting("update: started ", INSTALL_TIMEOUT)?;
    command(&app, CMD_START_AT_LOGIN)?;
    let during = change(0)?;
    ensure!(
        during == "start at login: cannot turn it on: not while an update is being installed"
            && !installed.exists()
            && registered().is_none(),
        "the pick during the swap: {during:?}; the installed copy: {}; the Run value: {:?}",
        whose(&installed),
        registered()
    );
    line_starting(&format!("update: v{NEWER} not installed"), INSTALL_TIMEOUT)?;
    let lines = log_lines();
    let at = |want: &str| lines.iter().position(|l| l == want);
    let back = at(&format!(
        "update: rolled back: wingspan.exe is v{APP_VERSION} again"
    ));
    ensure!(
        at(&during).is_some() && at(&during) < back,
        "set-up: the pick did not come while the swap was under way: {lines:?}"
    );
    logs("menu: start_at_login=false")?;
    command(&app, CMD_START_AT_LOGIN)?;
    let after = change(1)?;
    ensure!(
        after.starts_with("start at login: turned on in "),
        "the pick once the version before is back: {after:?}"
    );
    run_value_is(Some(&wanted(&installed)))?;
    same_bytes(&installed, &fx.app())?;
    app.quit();
    finish(&s)
}

/// A quit while the exe is still downloading (the server holds back its
/// second half) goes ahead at once: only memory holds the update, so
/// nothing waits for it. wingspan is gone within the usual quit time, the
/// download was still under way, its exe and folder are as they were, and
/// its log has neither a put-off quit nor a swap. Before the quit, while
/// the update runs, the menu's `Update to v9.9.9…` is greyed out.
pub fn quit_during_download_quits_at_once(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        server,
        app,
        s,
        folder,
        ..
    } = offered_newer(ctx, |_, plan| plan.served = Served::Stalled)?;
    let before = folder.listing();
    let exe = fs::read(folder.exe()).map_err(|e| format!("read the exe: {e}"))?;
    command(&app, CMD_UPDATE)?;
    wait_for(UPDATE_TIMEOUT, || {
        ensure!(
            server.paths().iter().any(|p| p == "/cdn/wingspan.exe"),
            "the exe's download has not begun: {:?}",
            server.paths()
        );
        Ok(())
    })?;
    let item = update_item(&app)?;
    ensure!(
        item == Some((format!("Update to v{NEWER}…"), true)),
        "while the update runs, the menu's item is {item:?}, want it greyed out"
    );
    let took = app.quit();
    let download = server
        .hits()
        .into_iter()
        .rev()
        .find(|h| h.path == "/cdn/wingspan.exe")
        .ok_or("no request for the exe")?;
    ensure!(
        !download.done,
        "set-up: the download was over before the quit"
    );
    let lines = log_lines();
    ensure!(
        !lines
            .iter()
            .any(|l| l.starts_with("quit: put off") || l.starts_with("update: writing"))
            && lines.last().map(String::as_str) == Some("quit"),
        "want a plain quit, with no swap: {lines:?}"
    );
    ensure!(
        folder.listing() == before && fs::read(folder.exe()).ok() == Some(exe),
        "the app's folder changed: {:?}, was {before:?}",
        folder.listing()
    );
    note(format!("ended {} ms after WM_CLOSE", took.as_millis()));
    finish(&s)
}

/// The "newer" exe is signed as it should be, says it runs, and then
/// crashes in its own start, before it is ready (`crashes.exe`, see
/// `tests/fixtures/broken-updates`). The wingspan that ran has already sent
/// its tracked window home (rule 8) and let go of the mutex; it puts the
/// version before back under its name, starts it again and ends. So the
/// version before runs again, from the same path, with its own bytes, no
/// `wingspan.old.exe` (nor anything else) is left in its folder, the window
/// is home and still maximized, the user is told by the version that runs
/// again, and that version works (a maximize enters). It offers v9.9.9
/// again at once (`Update to v9.9.9…`, not greyed out), though its own
/// check fails (the server's latest release no longer has a version tag).
pub fn crash_after_start_rolls_back(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        mut app,
        s,
        folder,
        server,
    } = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("crashes.exe");
        plan.sig = fx.read("crashes.exe.minisig");
    })?;
    // The download does not ask for the latest release: only the check of
    // the version that runs again does.
    server.set(|plan| plan.latest = Latest::Tag("nightly"));
    let w = TestWindow::open("e2e update crashed");
    maximize_by_api(&w);
    entered(&w, s.home, &s.desktops).map_err(|e| format!("set-up: {e}"))?;
    let old_pid = app.pid();
    let started_before = count(&format!("wingspan {APP_VERSION} started"));
    command(&app, CMD_UPDATE)?;
    let pid = app
        .follow(
            "update: started the version before again: ",
            &folder.exe(),
            UPDATE_HANDOVER_TIMEOUT,
        )
        .map_err(|e| format!("the roll-back: {e}"))?;
    ensure!(pid != old_pid, "the same process runs");
    let refusal = Failure::Ended(Some(CRASH_EXIT)).refusal();
    // It passed the first step, and failed the second.
    let about_it = lines_starting_with(&format!("update: v{NEWER} (pid "));
    let not_ready_line = format!(
        "is not ready ({}): {}; the version before goes back in its place",
        refusal.code(),
        refusal.sentence()
    );
    ensure!(
        about_it.len() == 2
            && about_it[0].ends_with(") says it runs")
            && about_it[1].ends_with(&not_ready_line),
        "want the new version to have said it runs, then not to be ready: {about_it:?}"
    );
    logs(&format!(
        "update: rolled back: wingspan.exe is v{APP_VERSION} again"
    ))?;
    let started = format!("wingspan {APP_VERSION} started");
    ensure!(
        count(&started) == started_before + 1,
        "want the version before started once more: {:?}",
        log_lines()
    );
    logs(&format!(
        "update: v{NEWER} failed ({}): {}; this copy, v{APP_VERSION}, runs again",
        refusal.code(),
        refusal.sentence()
    ))?;
    logs(&notified(&failed_text(&refusal, APP_VERSION)))?;
    same_bytes(&folder.exe(), &fx.app())?;
    wait_for(TIMEOUT, || {
        let left = folder.listing();
        ensure!(
            left.len() == 1 && left[0].0 == "wingspan.exe",
            "the app's folder holds {left:?}, want only wingspan.exe"
        );
        Ok(())
    })?;
    settles(|| all_home_maximized(&s, &[("the window", &w)]))
        .map_err(|e| format!("after the roll-back: {e}"))?;
    still_enters(&s, &w).map_err(|e| format!("with the version before again: {e}"))?;
    let checked = outcome(2)?;
    ensure!(
        checked.starts_with("update: could not check: "),
        "set-up: the check of the version that runs again: {checked:?}"
    );
    let item = update_item(&app)?;
    ensure!(
        item == Some((format!("Update to v{NEWER}…"), false)),
        "the version that runs again shows the menu's item as {item:?}, want it offered"
    );
    app.quit();
    finish(&s)
}

/// For a screenshot (`--hold-update-menu <secs>`): the test build offered
/// v9.9.9 (as `check_finds_newer` sets it up), its tray menu open with
/// `Update to v9.9.9…` for `hold`; then everything is put back.
pub fn hold_update_menu(ctx: &Ctx, hold: Duration) -> Result<(), String> {
    let Offered {
        server: _server,
        app,
        s,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    open_menu(&app)?;
    thread::sleep(hold);
    close_menu(&app)?;
    app.quit();
    finish(&s)
}
