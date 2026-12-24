//! Update scenarios (PRD section 7), against the driver's release server, on the fixtures build.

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
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE, WM_COMMAND};
use wingspan::settings::Settings;
use wingspan::tray::{CMD_CHECK_NOW, CMD_START_AT_LOGIN, CMD_UPDATE};
use wingspan::update::{
    Failure, MAX_EXE_BYTES, MAX_REDIRECTS, Refusal, SwapNames, TEST_BUILD_LINE, Version,
    failed_text, refused_text,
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

/// The version of `rc.exe` in the fixtures: a release candidate, newer than [`APP_VERSION`].
const RC: &str = "0.1.0-rc.1";

/// `broken.exe`'s exit code: it ends at once when started with `--handover`.
const BROKEN_EXIT: i32 = 3;

/// `crashes.exe`'s exit code: it says it runs, then ends before it is ready.
const CRASH_EXIT: i32 = 4;

/// How long the copy an update started has, once it runs, to delete `wingspan.old.exe`.
const OLD_GONE_WITHIN: Duration = Duration::from_secs(10);

/// A new exe's first start under emulation, which Windows scans first, is slow.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long `declining_changes_nothing` watches a notification nobody acts on.
const DECLINED_FOR: Duration = Duration::from_secs(5);

/// The first check comes 2 s after `ready:`, and the emulated exe's first HTTP request is slow.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(20);

/// No request may reach the server this long after `ready:` (a test build checks after 2 s).
const QUIET_AFTER_READY: Duration = Duration::from_secs(10);

/// How many bytes the server sends at most for an endless download.
const ENDLESS: u64 = 64 * 1024 * 1024;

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

    /// Names `latest` as the latest release and serves `newer.exe` with its good signature, whole.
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

/// A copy of the fixtures' `wingspan.exe` in its own folder: an update replaces its exe.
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

    /// The exe's Mark-of-the-Web (`Zone.Identifier` stream, as a browser writes for downloads).
    fn mark(&self) -> PathBuf {
        let mut path = self.exe().into_os_string();
        path.push(":Zone.Identifier");
        PathBuf::from(path)
    }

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
    /// Its `Content-Length` says all of it, but the connection closes after half.
    CutOff,
    /// No `Content-Length`; zeros until the client stops reading (or [`ENDLESS`] bytes).
    Endless,
    /// A `Content-Length` of [`ENDLESS`], then zeros as for `Endless`.
    DeclaredHuge,
    /// Redirects to `localhost` (the same server under another host name).
    ElsewhereRedirect,
    /// The download redirects three times (on the same host).
    LongRedirects,
    /// Its `Content-Length` says all of it; half comes at once, the rest [`STALL`] later.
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

/// A release server on `127.0.0.1`, a thread per connection, `Connection: close`; stops on drop.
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

/// The request's path and `Host`, read up to the blank line ending its head (a `GET` has no body).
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

/// The driver's settings (see [`defaults`]) but checking for updates, as wingspan's own default is.
fn checking() -> Settings {
    Settings {
        check_for_updates: true,
        ..defaults()
    }
}

/// Its own folder, `settings` ([`checking`] if `None`), the server at `base`; waits until ready.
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

/// The `n`-th (from 1) download outcome (`update: verified v…` or `update: refused v… (…)`).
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

/// The tray menu's item texts, read from the open menu (closed again); `Updates ›` items follow it.
fn menu_texts(app: &App) -> Result<Vec<String>, String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).map(|(_, items)| items);
    close_menu(app)?;
    Ok(shown?
        .into_iter()
        .flat_map(|item| {
            let sub: Vec<String> = if item.text == "Updates" {
                item.sub
                    .iter()
                    .map(|i| format!("Updates › {}", i.text))
                    .collect()
            } else {
                Vec::new()
            };
            std::iter::once(item.text).chain(sub)
        })
        .collect())
}

/// The bold `Update to v…` item: its text and whether it is greyed out (`None`: no such item).
fn update_item(app: &App) -> Result<Option<(String, bool)>, String> {
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).map(|(_, items)| items);
    close_menu(app)?;
    let Some(item) = shown?
        .into_iter()
        .find(|item| item.text.starts_with("Update to v"))
    else {
        return Ok(None);
    };
    ensure!(item.bold, "the menu's {:?} is not bold", item.text);
    Ok(Some((item.text, item.grayed)))
}

/// The menu in PRD section 6's order, with `Update to v<offered>…` when a version is offered.
fn want_menu(offered: Option<&str>) -> Vec<String> {
    let label = format!("wingspan v{APP_VERSION} (test build)");
    let mut want: Vec<String> = [
        label.as_str(),
        "",
        "Enabled",
        "Animation",
        "Excluded apps",
        "",
        "Start at login",
        "Updates",
        "Updates › Check automatically",
        "Updates › Check now",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(version) = offered {
        want.push(format!("Update to v{version}…"));
    }
    want.extend(["", "Open log", "Show all windows", "Quit wingspan"].map(str::to_owned));
    want
}

/// The signature, then the exe, each through one redirect.
fn download_paths(version: &str) -> Vec<String> {
    [
        format!("/releases/download/v{version}/wingspan.exe.minisig"),
        "/cdn/wingspan.exe.minisig".to_owned(),
        format!("/releases/download/v{version}/wingspan.exe"),
        "/cdn/wingspan.exe".to_owned(),
    ]
    .to_vec()
}

/// Keep `server` bound (at least `server: _server`): left to `..` it drops and downloads fail.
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

/// [`offered_newer`], with `prepare` done to the app's folder before the start.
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

/// Picks the update; the `n`-th outcome must be refusal `code`, told the user; returns paths since.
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

/// The swap took its second-name path: two renames would leave a moment without `wingspan.exe`.
fn single_step_swap(lines: &[String]) -> Result<(), String> {
    let fallback: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("two renames instead"))
        .collect();
    ensure!(
        fallback.is_empty(),
        "the swap fell back to two renames: {fallback:?}"
    );
    Ok(())
}

/// Follows the hand-over to the version at `exe`; the old exe goes within [`OLD_GONE_WITHIN`].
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
    single_step_swap(&log_lines())?;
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
    // How long the old copy took to end after the new one was ready: its file goes with it.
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

pub fn check_finds_newer(ctx: &Ctx) -> Result<(), String> {
    let Offered { server, app, s, .. } = offered_newer(ctx, |_, _| {})?;
    logs("tray: icon update")?;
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("after the check: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the check: {e}"))?;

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

/// The log shows the timer did fire (the check was skipped), so the silence is the setting's doing.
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

/// The installed exe has no Mark-of-the-Web (wingspan writes its bytes): Windows asks nothing.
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("after the update: {e}"))?;
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the update: {e}"))?;
    app.quit();
    finish(&s)
}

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

/// Start at login on with fixture `on_disk` installed; `started`, from its own folder, hands over.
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
    let old = w.frame();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("set-up: {e}"))?;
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
        !is_cloaked(w.hwnd()) && !w.is_maximized() && covers(w.frame(), w.monitor()),
        "the window is no longer full screen and shown"
    );
    leave_by_api(&w);
    left_full_screen(&w, old).map_err(|e| format!("after the roll-back: {e}"))?;
    app.quit();
    finish(&s)
}

/// Denies the folder's "add a file" (as Program Files does a user, in effect); removed on drop.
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

/// The old version shows every window before the new one starts; none stays cloaked.
pub fn update_during_full_screen_shows_every_window(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        mut app,
        s,
        folder,
        server: _server,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    let h = TestWindow::open("e2e update home");
    let w = TestWindow::open("e2e update tracked");
    let old = w.rect();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("set-up: {e}"))?;
    update_to(&mut app, NEWER, &folder.exe())?;
    let state = settles(|| {
        at_start(&s)?;
        ensure!(!is_cloaked(h.hwnd()), "the home window is cloaked");
        back_from_full("the window", &w, old)
    })
    .map_err(|e| format!("after the update: {e}"))?;
    let lines = log_lines();
    let position = |want: &str| lines.iter().position(|l| l.starts_with(want));
    let quits = position(&format!("update: v{NEWER} runs; wingspan quits for it"));
    let shown = position("show all: ");
    let free = position("update: hand-over: letting go of the single-instance mutex");
    let taken = position("hand-over: this copy has the single-instance mutex");
    ensure!(
        quits.is_some() && shown > quits && free > shown && taken > free,
        "want the quit for the new version, `show all: …`, the mutex let go of, then taken by the new version: {lines:?}"
    );
    ensure!(
        enter_lines(&log_id(&w)).len() == 1,
        "the new version entered the window: {:?}",
        enter_lines(&log_id(&w))
    );
    note(format!("the window {state} with the new version"));
    still_enters(&s, &w).map_err(|e| format!("with the new version: {e}"))?;
    app.quit();
    finish(&s)
}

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
    // Windows keeps naming the process after the file it started from (`wingspan.old.exe`).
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

/// Which fixture's bytes `path` holds, if any.
fn whose(fx: &Fixtures, path: &Path) -> String {
    match fs::read(path) {
        Err(_) => "nothing (no such file)".to_owned(),
        Ok(bytes) => ["wingspan.exe", "newer.exe"]
            .into_iter()
            .find(|name| bytes == *fx.read(name))
            .map_or_else(
                || format!("{} other bytes", bytes.len()),
                |name| format!("{name}'s bytes"),
            ),
    }
}

/// Killed as soon as the version before has its second name, right where two renames left a gap.
pub fn kill_mid_swap_leaves_an_exe(ctx: &Ctx) -> Result<(), String> {
    let Offered {
        fx,
        server: _server,
        app,
        s,
        folder,
    } = offered_newer(ctx, |_, _| {})?;
    let w = TestWindow::open("e2e kill mid-swap");
    let full_old = w.rect();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("set-up: {e}"))?;
    let old = folder.file(&SwapNames::of("wingspan.exe").old);
    command(&app, CMD_UPDATE)?;
    let end = Instant::now() + patient(INSTALL_TIMEOUT);
    // No sleep between looks: the kill must land within the swap.
    while !old.exists() && Instant::now() < end {
        thread::yield_now();
    }
    let seen = old.exists();
    app.terminate();
    // A new version started meanwhile is killed too: one more kill mid-swap.
    let started = handed_over_pids();
    for &pid in &started {
        end_process(pid, Duration::ZERO);
        wait_until(TIMEOUT, || !process_alive(pid));
    }
    let (at_kill, lines) = (folder.listing(), log_lines());
    ensure!(
        seen,
        "set-up: no {} within {:?}; log: {lines:?}",
        SwapNames::of("wingspan.exe").old,
        patient(INSTALL_TIMEOUT)
    );
    single_step_swap(&lines)?;
    let holds = whose(&fx, &folder.exe());
    ensure!(
        holds == "wingspan.exe's bytes" || holds == "newer.exe's bytes",
        "after the kill wingspan.exe holds {holds}; folder {at_kill:?}; log tail {:?}",
        &lines[lines.len().saturating_sub(4)..]
    );
    let mut again = App::launch_here(&folder.exe(), &[]);
    again.ready();
    wait_for(TIMEOUT, || {
        let left = folder.listing();
        ensure!(
            left.len() == 1 && left[0].0 == "wingspan.exe",
            "the app's folder holds {left:?} after the start, want only wingspan.exe"
        );
        Ok(())
    })?;
    settles(|| {
        at_start(&s)?;
        back_from_full("the window", &w, full_old).map(|_| ())
    })
    .map_err(|e| format!("after the next start: {e}"))?;
    still_enters(&s, &w).map_err(|e| format!("after the next start: {e}"))?;
    again.quit();
    note(format!(
        "folder at the kill {at_kill:?}; wingspan.exe held {holds} and started; new versions started before the kill: {}; last line {:?}",
        started.len(),
        lines.last().cloned().unwrap_or_default()
    ));
    finish(&s)
}

/// The wingspan run as administrator; asked to quit, as only an elevated copy of the driver can.
struct Elevated(u32);

impl Drop for Elevated {
    fn drop(&mut self) {
        if process_alive(self.0)
            && let Ok(e2e) = std::env::current_exe()
            && run_elevated(&format!("\"{}\" --post close\r\n", e2e.display())).is_ok()
        {
            wait_until(TIMEOUT, || !process_alive(self.0));
        }
    }
}

/// Run as administrator, wingspan offers the update but never downloads it.
pub fn elevated_wingspan_does_not_update(ctx: &Ctx) -> Result<(), String> {
    let fx = Fixtures::of(ctx)?;
    let server = Server::start(fx.plan(Latest::Tag(NEWER)));
    let s = Start::now();
    let settings = fresh_folders(Some(&wingspan::settings::render(&checking())));
    let folder = AppFolder::new(&fx);
    let before = folder.listing();
    let (appdata, local, log) = (
        settings
            .parent()
            .and_then(Path::parent)
            .ok_or("no APPDATA")?,
        app_local().ok_or("no LOCALAPPDATA")?,
        app_log().ok_or("no log")?,
    );
    let temp = log.parent().ok_or("no TEMP")?;
    let e2e = std::env::current_exe().map_err(|e| format!("own exe: {e}"))?;
    run_elevated(&format!(
        "set APPDATA={}\r\nset LOCALAPPDATA={}\r\nset TEMP={}\r\nset TMP={}\r\nset WINGSPAN_UPDATE_URL={}\r\nstart \"\" \"{}\"\r\n",
        appdata.display(),
        local.display(),
        temp.display(),
        temp.display(),
        server.base(),
        folder.exe().display()
    ))?;
    let window = wait_for(READY_TIMEOUT, || {
        ensure!(
            log_lines().iter().any(|l| l.starts_with("ready:")),
            "no ready line; log: {:?}",
            log_tail(4)
        );
        app_window().ok_or_else(|| "no wingspan window".to_owned())
    })
    .map_err(|e| format!("set-up: the elevated start: {e}"))?;
    let _elevated = Elevated(window_pid(window));
    // SAFETY: posting to wingspan's window; Windows refuses it from a non-elevated program.
    let posted = unsafe {
        PostMessageW(
            window,
            WM_COMMAND,
            WPARAM(usize::from(CMD_CHECK_NOW)),
            LPARAM(0),
        )
    };
    ensure!(
        posted.is_err(),
        "set-up: wingspan takes commands from the driver: it is not elevated"
    );
    let found = outcome(1)?;
    ensure!(
        found == format!("update: v{NEWER} is available"),
        "set-up: the check found {found:?}"
    );
    run_elevated(&format!("\"{}\" --post {CMD_UPDATE}\r\n", e2e.display()))?;
    let got = verdict(1)?;
    let want = format!(
        "update: refused v{NEWER} ({}): {}",
        Refusal::Elevated.code(),
        Refusal::Elevated.sentence()
    );
    ensure!(got == want, "download outcome {got:?}, want {want:?}");
    let newer = Version::parse(NEWER).ok_or("NEWER is no version")?;
    logs(&notified(&refused_text(
        &Refusal::Elevated,
        &newer,
        APP_VERSION,
    )))?;
    let paths = server.paths();
    ensure!(
        !paths
            .iter()
            .any(|p| p.contains("/download/") || p.starts_with("/cdn/")),
        "something was downloaded: {paths:?}"
    );
    ensure!(
        folder.listing() == before,
        "the app's folder changed: {:?}, was {before:?}",
        folder.listing()
    );
    note(got);
    finish(&s)
}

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

/// `SetErrorMode`'s "no box for a critical error": a program that cannot load a DLL just ends.
const SEM_FAILCRITICALERRORS: u32 = 0x0001;

#[link(name = "kernel32")]
unsafe extern "system" {
    /// Sets the driver's error mode, which the processes it starts inherit.
    fn SetErrorMode(mode: u32) -> u32;
}

/// The planted `winhttp.dll` of `planted_dll_is_ignored`.
const PLANTED_DLL: &str = "not a DLL: a planted winhttp.dll that wingspan must never load\n";

/// Fails only if `winhttp.dll` is no KnownDLL and the control (`nodllflag.exe`) cannot start.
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

/// `WM_CLOSE` as the tray's `Quit` does, without waiting.
fn ask_to_quit(app: &App) -> Result<(), String> {
    let window = app.window()?;
    // SAFETY: posting to wingspan's window; no pointers.
    unsafe { PostMessageW(window, WM_CLOSE, WPARAM(0), LPARAM(0)) }
        .map_err(|e| format!("post WM_CLOSE: {e}"))
}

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
    // The new version runs and has not said so yet: the swap is under way for about 5 s.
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

/// Mid-swap the app's exe is the unproven new version: start at login refuses until it is back.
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
    // The new version runs and has not said so yet: the swap is under way for about 5 s.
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
    // The download does not ask for the latest release; only the restarted version's check does.
    server.set(|plan| plan.latest = Latest::Tag("nightly"));
    let w = TestWindow::open("e2e update crashed");
    let full_old = w.rect();
    maximize_by_api(&w);
    full_screen(&w).map_err(|e| format!("set-up: {e}"))?;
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
    settles(|| {
        at_start(&s)?;
        back_from_full("the window", &w, full_old).map(|_| ())
    })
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

/// For a screenshot (`--hold-update-flyout <secs>`): the flyout offering the update for `hold`.
pub fn hold_update_flyout(ctx: &Ctx, hold: Duration) -> Result<(), String> {
    let Offered {
        server: _server,
        app,
        s,
        ..
    } = offered_newer(ctx, |_, _| {})?;
    open_flyout(&app)?;
    println!("e2e: holding the flyout for {} s", hold.as_secs());
    thread::sleep(hold);
    close_flyout(&app)?;
    app.quit();
    finish(&s)
}

/// For a screenshot (`--hold-update-menu <secs>`): the update menu open for `hold`, then undone.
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
