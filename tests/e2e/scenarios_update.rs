//! The scenarios for the update checks and the verified download (PRD
//! section 7), against a release server inside the driver.
//!
//! They run the test build in the fixtures folder (`--fixtures <dir>`, made
//! by `tests/update-fixtures.sh`), not `--app`: a build with the cargo
//! feature `update-test-key`, version [`APP_VERSION`], that trusts only the
//! fixtures' throw-away key, checks 2 s after it is ready (a release build
//! waits 30 s), and takes its update source from `WINGSPAN_UPDATE_URL`,
//! which the driver points at its own [`Server`] on `127.0.0.1`. The server
//! answers as GitHub does:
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
//! log: the checks' and downloads' `update:` lines and the notifications'
//! `tray: notify "…"` lines; the menu is read back from its window.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wingspan::settings::Settings;
use wingspan::tray::{CMD_CHECK_NOW, CMD_UPDATE};
use wingspan::update::{MAX_EXE_BYTES, TEST_BUILD_LINE};

use crate::checks::*;
use crate::driver::*;
use crate::scenarios_core::*;
use crate::scenarios_tray::*;
use crate::windows::*;

/// The version of the app under test (`wingspan.exe` in the fixtures).
const APP_VERSION: &str = "0.0.1";

/// The version of `newer.exe` in the fixtures.
const NEWER: &str = "9.9.9";

/// The version of `older.exe` in the fixtures.
const OLDER: &str = "0.0.0";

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

    fn read(&self, name: &str) -> Arc<Vec<u8>> {
        let path = self.dir.join(name);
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

    /// The fixtures folder's files and their sizes, to see that nothing
    /// was written there.
    fn listing(&self) -> Vec<(String, u64)> {
        let mut files: Vec<(String, u64)> = fs::read_dir(&self.dir)
            .unwrap_or_else(|e| panic!("list {}: {e}", self.dir.display()))
            .filter_map(Result::ok)
            .map(|entry| {
                let size = entry.metadata().map_or(0, |m| m.len());
                (entry.file_name().to_string_lossy().into_owned(), size)
            })
            .collect();
        files.sort();
        files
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
}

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

/// Starts the app under test with `settings` (the driver's defaults when
/// `None`), its update source the server at `base`, and waits for it to be
/// ready.
fn start_app(fx: &Fixtures, base: &str, settings: Option<&Settings>) -> App {
    set_update_url(Some(base.to_owned()));
    let text = wingspan::settings::render(&settings.cloned().unwrap_or_else(defaults));
    App::start_with(&fx.app(), Some(&text))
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
/// again).
///
/// A window of the driver's own takes the foreground first, with a click:
/// a notification an earlier scenario left on screen (Windows keeps one up
/// until it sees real input, which the test VM never gives) can hold the
/// foreground, and the driver could then not hand it on to wingspan for
/// its menu (seen in the VM: Esc then went to `ShellExperienceHost`, 2 of
/// 3 runs). A user's click on the icon has Explorer hand it on instead.
fn menu_texts(app: &App) -> Result<Vec<String>, String> {
    let mut w = TestWindow::open("e2e update menu");
    let menu = open_menu(app)?;
    let shown = shown_menu(menu).map(|(_, items)| items);
    close_menu(app)?;
    w.close();
    Ok(shown?.into_iter().map(|item| item.text).collect())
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

/// The app under test started against a server naming [`NEWER`] as the
/// latest release, and its automatic check offering it. `change` sets up
/// how the server serves the download.
fn offered_newer(
    ctx: &Ctx,
    change: impl FnOnce(&Fixtures, &mut Plan),
) -> Result<(Fixtures, Server, App, Start), String> {
    let fx = Fixtures::of(ctx)?;
    let mut plan = fx.plan(Latest::Tag(NEWER));
    change(&fx, &mut plan);
    let server = Server::start(plan);
    let app = start_app(&fx, &server.base(), None);
    let s = Start::now();
    let found = outcome(1)?;
    ensure!(
        found == format!("update: v{NEWER} is available"),
        "set-up: the check found {found:?}"
    );
    notifications_are(&[available(NEWER)]).map_err(|e| format!("set-up: {e}"))?;
    Ok((fx, server, app, s))
}

/// Picks `Update to v9.9.9…` and waits for the `n`-th download outcome;
/// checks it is the refusal `code` with its sentence, said in a
/// notification, that no download path outside `paths` was asked for
/// since `from` requests, and that the same wingspan runs on. Returns the
/// paths asked for.
fn refused(
    app: &mut App,
    server: &Server,
    n: usize,
    code: &str,
    sentence: &str,
) -> Result<Vec<String>, String> {
    let from = server.hits().len();
    let pid = app.pid();
    let told = notified(&format!(
        "wingspan v{NEWER} was refused. {sentence} You still have v{APP_VERSION}."
    ));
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
    Ok(server.paths_from(from))
}

// --------------------------------------------------------------- scenarios

/// A newer release: the automatic check (2 s after `ready:` in a test
/// build) finds it, notifies once, and the menu offers `Update to v9.9.9…`
/// between `Check for updates now` and `Open log`. Nothing is downloaded:
/// the only request is for the latest release. The test build says it is
/// one (first log line, the menu's label).
pub fn check_finds_newer(ctx: &Ctx) -> Result<(), String> {
    let (_fx, server, app, s) = offered_newer(ctx, |_, _| {})?;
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
    let app = start_app(&fx, &server.base(), None);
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
    let app = start_app(&fx, &server.base(), None);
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
    let app = start_app(&fx, &base(port), None);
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
        ..defaults()
    };
    let app = start_app(&fx, &server.base(), Some(&settings));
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
    let app = start_app(&fx, &server.base(), None);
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

/// `Update to v9.9.9…`: the signature, then the exe, each through one
/// redirect, are downloaded and verified: `update: verified v9.9.9`, said
/// in a notification. Nothing is replaced yet: the same wingspan runs on,
/// and the fixtures folder (where it runs from) is unchanged.
pub fn update_click_verifies(ctx: &Ctx) -> Result<(), String> {
    let (fx, server, mut app, s) = offered_newer(ctx, |_, _| {})?;
    let before = fx.listing();
    let pid = app.pid();
    command(&app, CMD_UPDATE)?;
    let got = verdict(1)?;
    ensure!(
        got == format!("update: verified v{NEWER}"),
        "download outcome {got:?}"
    );
    logs(&notified(&format!(
        "wingspan v{NEWER} is downloaded and verified."
    )))?;
    let paths = server.paths_from(1);
    ensure!(
        paths == download_paths(NEWER),
        "requests {paths:?}, want {:?}",
        download_paths(NEWER)
    );
    let exe = server.finished("/cdn/wingspan.exe")?;
    ensure!(
        exe.sent == fx.read("newer.exe").len() as u64,
        "the exe went out as {} bytes",
        exe.sent
    );
    ensure!(
        app.is_running() && app.pid() == pid,
        "wingspan is not running on"
    );
    ensure!(
        fx.listing() == before,
        "the fixtures folder changed: {:?}, was {before:?}",
        fx.listing()
    );
    app.quit();
    finish(&s)
}

/// A download whose bytes do not match the signature (one byte of the exe
/// changed) is refused, and so is one signed with a key wingspan does not
/// trust; each is said in a notification, and wingspan runs on.
pub fn bad_signature_is_refused(ctx: &Ctx) -> Result<(), String> {
    let (fx, server, mut app, s) = offered_newer(ctx, |_, plan| {
        plan.served = Served::OneByteChanged;
    })?;
    let paths = refused(
        &mut app,
        &server,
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
    let (_fx, server, mut app, s) = offered_newer(ctx, |fx, plan| {
        plan.sig = fx.read("newer.wrong-file.minisig");
    })?;
    refused(
        &mut app,
        &server,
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
    let (_fx, server, mut app, s) = offered_newer(ctx, |fx, plan| {
        plan.exe = fx.read("older.exe");
        plan.sig = fx.read("older.exe.minisig");
    })?;
    refused(
        &mut app,
        &server,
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
    let (fx, server, mut app, s) = offered_newer(ctx, |_, plan| {
        plan.served = Served::CutOff;
    })?;
    refused(
        &mut app,
        &server,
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

/// An exe larger than 20 MB: refused at once when its `Content-Length`
/// says so, and, with none, once 20 MB have come (the server never gets
/// to send all it would).
pub fn oversized_download_is_refused(ctx: &Ctx) -> Result<(), String> {
    let (_fx, server, mut app, s) = offered_newer(ctx, |_, plan| {
        plan.served = Served::DeclaredHuge;
    })?;
    let sentence = format!(
        "The download is larger than {} MB.",
        MAX_EXE_BYTES / (1024 * 1024)
    );
    refused(&mut app, &server, 1, "too-large", &sentence)?;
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
    refused(&mut app, &server, 2, "too-large", &sentence)?;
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
/// server under another name): refused before it is followed. Then a
/// chain of three redirects on the same host: refused at the third.
pub fn redirect_to_other_host_is_refused(ctx: &Ctx) -> Result<(), String> {
    let (_fx, server, mut app, s) = offered_newer(ctx, |_, plan| {
        plan.served = Served::ElsewhereRedirect;
    })?;
    let port = server.port;
    let elsewhere = format!("http://localhost:{port}/cdn/wingspan.exe");
    let sentence =
        format!("The download was sent on to an address wingspan does not trust ({elsewhere}).");
    let paths = refused(&mut app, &server, 1, "redirect", &sentence)?;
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
    let third = format!("{}/cdn/wingspan.exe", server.base());
    let sentence = format!(
        "The download was sent on to an address wingspan does not trust ({third}, after 2 redirects)."
    );
    let paths = refused(&mut app, &server, 2, "redirect", &sentence)?;
    let mut want = download_paths(NEWER)[..3].to_vec();
    want.extend(["/cdn/hop/1".to_owned(), "/cdn/hop/2".to_owned()]);
    ensure!(paths == want, "requests {paths:?}, want {want:?}");
    app.quit();
    finish(&s)
}
