//! Virtual-desktop steps on top of `winvd`: give a window its own desktop
//! next to home, and take it away again. Also the log of the changes of
//! the current desktop that wingspan did not make ([`watch_changes`]).
//!
//! Desktops are always named by GUID: indexes shift whenever a desktop is
//! created, moved or removed. Every `winvd` call is a blocking call into
//! Explorer on the calling thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_LCONTROL, VK_LEFT, VK_LMENU,
    VK_LSHIFT, VK_LWIN, VK_RCONTROL, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow};
use windows::core::{GUID, HSTRING, PWSTR};

use crate::decide;
use crate::log;
use crate::settings;
use crate::switches::{self, Key, Press};

/// A tracked window's two desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    /// Where the window was when it was maximized.
    pub home: GUID,
    /// The desktop made for it, right of home.
    pub own: GUID,
}

/// A step that failed: which one, and the desktop API's error.
#[derive(Debug, Clone, PartialEq)]
pub struct StepError {
    pub step: &'static str,
    pub error: winvd::Error,
}

impl StepError {
    /// Whether it failed because Explorer, which serves the desktop API,
    /// is not there (it was stopped or crashed: `ClassNotRegistered`,
    /// `RpcServerNotAvailable`, `ComObjectNotConnected`) or is just
    /// starting again (see [`decide::shell_starting`]). Such a step is worth
    /// trying again a moment later; nothing is to be concluded from it.
    pub fn shell_away(&self) -> bool {
        match &self.error {
            winvd::Error::ClassNotRegistered
            | winvd::Error::RpcServerNotAvailable
            | winvd::Error::ComObjectNotConnected => true,
            winvd::Error::ComError(code) => decide::shell_starting(code.0),
            _ => false,
        }
    }
}

impl std::fmt::Display for StepError {
    /// `"<step>: <error>"`, for the log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {:?}", self.step, self.error)
    }
}

/// Why [`enter`] gave up.
#[derive(Debug, Clone, PartialEq)]
pub struct EnterFailed {
    /// The step that failed.
    pub error: StepError,
    /// Why undoing the steps before it failed too, if it did.
    pub undo: Option<StepError>,
    /// The new desktop, if it could not be removed again and is known
    /// (with the window's home): see [`remove_stray`].
    pub stray: Option<Pair>,
}

/// Labels a failed `winvd` call with the step it belongs to.
fn step<T>(name: &'static str, result: winvd::Result<T>) -> Result<T, StepError> {
    result.map_err(|error| StepError { step: name, error })
}

/// Every desktop, left to right.
fn all_desktops() -> Result<Vec<GUID>, StepError> {
    step(
        "list desktops",
        winvd::get_desktops().and_then(|all| all.iter().map(|d| d.get_id()).collect()),
    )
}

/// Whether the desktop still exists. When Windows cannot say, it is taken
/// to exist, so nothing is given up on by mistake.
pub fn exists(desktop: GUID) -> bool {
    all_desktops().map_or(true, |ids| ids.contains(&desktop))
}

/// Removes `desktop`, with `fallback` taking anything on it. A desktop that
/// is already gone (someone else removed it) counts as removed.
fn remove(desktop: GUID, fallback: GUID) -> Result<(), StepError> {
    match winvd::remove_desktop(desktop, fallback) {
        Ok(()) => Ok(()),
        Err(_) if all_desktops().is_ok_and(|ids| !ids.contains(&desktop)) => Ok(()),
        Err(error) => Err(StepError {
            step: "remove",
            error,
        }),
    }
}

/// The desktop `hwnd` is on now: its home, for an enter (the step "find
/// home"). The first desktop call after a pause can take tens of ms; an
/// enter asks once, before anything else (see [`enter`]).
pub fn home_of(hwnd: HWND) -> Result<GUID, StepError> {
    step(
        "find home",
        winvd::get_desktop_by_window(hwnd).and_then(|d| d.get_id()),
    )
}

/// Gives `hwnd`, which is on `home` (see [`home_of`]), its own desktop:
/// creates it (Windows puts it at the end of the row; [`reorder`] moves it
/// right of home a moment later), names it after `app` with the wingspan
/// marker, and moves the window there. Does not switch to it.
///
/// If any step after the create fails, the new desktop is removed again
/// (anything on it falls back to the window's desktop, home), and the
/// error names the step. If that removal fails too, the new desktop is
/// handed back as a stray when its GUID is known.
pub fn enter(hwnd: HWND, app: &str, home: GUID) -> Result<Pair, EnterFailed> {
    let failed = |error: StepError| EnterFailed {
        error,
        undo: None,
        stray: None,
    };
    let created = step("create", winvd::create_desktop()).map_err(failed)?;
    let own = match step("create", created.get_id()) {
        Ok(own) => own,
        Err(e) => {
            // Without its GUID the new desktop can still be removed by the
            // handle `create_desktop` gave back.
            let undo = step(
                "remove",
                winvd::remove_desktop(created, winvd::get_desktop(home)),
            );
            return Err(EnterFailed {
                undo: undo.err(),
                ..failed(e)
            });
        }
    };

    let placed = (|| {
        let name = decide::own_desktop_name(app);
        step("name", winvd::get_desktop(own).set_name(&name))?;
        step("move window", winvd::move_window_to_desktop(own, &hwnd))
    })();

    match placed {
        Ok(()) => Ok(Pair { home, own }),
        Err(e) => {
            let undo = remove(own, home).err();
            let stray = undo.is_some().then_some(Pair { home, own });
            Err(EnterFailed {
                error: e,
                undo,
                stray,
            })
        }
    }
}

/// Removes a desktop that undoing a failed enter could not remove: what is
/// on it goes to the window's home (or, if that is gone, to a neighbour:
/// see [`landing`]). One that is already gone counts as removed, and so
/// does one that is the last desktop (it cannot be removed; it is no
/// longer in the way of anything). An error that is not
/// [`StepError::shell_away`] means there is no point trying again.
pub fn remove_stray(pair: &Pair) -> Result<(), StepError> {
    let ids = all_desktops()?;
    if !ids.contains(&pair.own) {
        return Ok(());
    }
    match landing(pair, &ids) {
        Ok(fallback) => remove(pair.own, fallback),
        Err(_) => Ok(()),
    }
}

/// Every desktop, left to right, with its name (empty if it cannot be
/// read).
fn named_desktops() -> Result<Vec<(GUID, String)>, StepError> {
    step(
        "list desktops",
        winvd::get_desktops().and_then(|all| {
            all.iter()
                .map(|d| Ok((d.get_id()?, d.get_name().unwrap_or_default())))
                .collect()
        }),
    )
}

/// What [`sweep_leftovers`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Swept {
    /// How many leftovers it removed.
    pub removed: u32,
    /// Why it ended early, if a step found Explorer away or just starting
    /// (see [`StepError::shell_away`]): the sweep is worth running again
    /// once Explorer answers. Left to the caller to log.
    pub put_off: Option<String>,
}

/// Rule 7's first half: removes every desktop whose name carries the
/// wingspan marker, except those in `keep` (own desktops still in use),
/// one at a time, each with the desktop left of it (right of it, for the
/// first desktop) taking what is on it; never the last desktop (see
/// [`decide::next_leftover`]). Logs each removal, and any other failure
/// that ends the sweep early.
pub fn sweep_leftovers(keep: &[GUID]) -> Swept {
    let mut removed = 0;
    let mut passes_left = None;
    let put_off = |removed, why| Swept {
        removed,
        put_off: Some(why),
    };
    loop {
        let desktops = match named_desktops() {
            Ok(desktops) => desktops,
            Err(e) if e.shell_away() => return put_off(removed, e.to_string()),
            Err(e) => {
                log!("leftover sweep failed: {e}");
                break;
            }
        };
        // Each pass removes a desktop: never more passes than there were
        // desktops to begin with, whatever Windows reports.
        let left = passes_left.get_or_insert(desktops.len());
        if *left == 0 {
            break;
        }
        *left -= 1;
        let marks: Vec<(GUID, bool)> = desktops
            .iter()
            .map(|(id, name)| (*id, decide::is_own_desktop_name(name) && !keep.contains(id)))
            .collect();
        let Some((leftover, fallback)) = decide::next_leftover(&marks) else {
            break;
        };
        let name = desktops
            .iter()
            .find(|(id, _)| *id == leftover)
            .map(|(_, name)| name.trim_end_matches(decide::MARKER))
            .unwrap_or_default();
        if let Err(e) = step("remove", winvd::remove_desktop(leftover, fallback)) {
            if e.shell_away() {
                return put_off(removed, format!("desktop={leftover:?} name={name:?}: {e}"));
            }
            // Tried again at the next start (or quit), not now: the next
            // pass would pick the same desktop.
            log!(
                "leftover not removed desktop={leftover:?} name={name:?}: {:?}",
                e.error
            );
            break;
        }
        removed += 1;
        log!("leftover removed desktop={leftover:?} name={name:?} fallback={fallback:?}");
    }
    Swept {
        removed,
        put_off: None,
    }
}

/// The late reorder: moves each given window's own desktop right of its
/// home where it is not there already (see
/// [`decide::reorder_moves`]); `pairs` are the desktops of the windows to
/// place, in the order the windows were entered. Each move is logged. A
/// failure is logged and ends the pass, as the moves after it were planned
/// on the order it would have made; nothing else depends on the order, so
/// the windows stay tracked and nothing is undone (no later pass tries
/// again: it places only windows entered after this pass).
pub fn reorder(pairs: &[Pair]) {
    let order = match all_desktops() {
        Ok(order) => order,
        Err(e) => {
            log!("reorder failed: {e}");
            return;
        }
    };
    let pairs: Vec<(GUID, GUID)> = pairs.iter().map(|p| (p.home, p.own)).collect();
    for (own, to) in decide::reorder_moves(&order, &pairs) {
        let started = Instant::now();
        if let Err(e) = winvd::move_desktop(own, to) {
            log!("reorder failed own={own:?} to={to}: {e:?}");
            return;
        }
        log!(
            "reorder own={own:?} to={to} ms={}",
            started.elapsed().as_millis()
        );
    }
}

/// The desktop on screen.
fn current() -> Result<GUID, StepError> {
    step(
        "find current",
        winvd::get_current_desktop().and_then(|d| d.get_id()),
    )
}

/// How long the slide may take to bring the target on screen before
/// wingspan switches instantly instead (PRD section 5).
const SLIDE_TIMEOUT: Duration = Duration::from_millis(1000);

/// How often a wait for a desktop to come on screen looks again.
const POLL: Duration = Duration::from_millis(10);

/// Waits up to `timeout` for `desktop` to be on screen.
fn arrives(desktop: GUID, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    loop {
        if current() == Ok(desktop) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(POLL);
    }
}

/// The switches wingspan asked Windows for whose change of the current
/// desktop has not been reported yet, each with when it was asked for (see
/// [`watch_changes`]).
static ASKED: Mutex<Vec<(GUID, Instant)>> = Mutex::new(Vec::new());

/// Whether changes of the current desktop that wingspan did not make are
/// logged (see [`watch_changes`]). Held while one is logged, so none is
/// logged once [`stop_watching`] has returned (a quit's last line stays
/// `quit`).
static WATCHING: Mutex<bool> = Mutex::new(false);

/// winvd's desktop-change listener was started (once per process).
static LISTENING: AtomicBool = AtomicBool::new(false);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Logs every change of the current desktop that wingspan did not ask
/// for (Windows' own, or the user's), from now until [`stop_watching`]:
/// `desktop changed to=<desktop> at=<place> name=<name> from=<desktop>
/// us=<µs>: not by wingspan`, the place counted from 1 (a desktop with no
/// name shows as "Desktop <place>"), `us` when the change was reported.
/// wingspan's own switches ([`switch_to`]) are claimed by the change they
/// cause (see [`switches::claim`]) and say nothing.
///
/// winvd's desktop-change events: Explorer calls the listener of winvd's
/// thread (which registers it again after Explorer restarts), and a thread
/// of wingspan's takes the events off the channel and logs them. Both
/// threads live until wingspan exits; neither is ever waited for. Started
/// once; a later call only takes up the logging again.
pub fn watch_changes() {
    *lock(&WATCHING) = true;
    if LISTENING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (sender, events) = mpsc::channel::<winvd::DesktopEvent>();
    let listener = match winvd::listen_desktop_events(sender) {
        Ok(listener) => listener,
        Err(e) => {
            log!("desktop changes not watched: {e:?}");
            return;
        }
    };
    let spawned = thread::Builder::new()
        .name("desktop changes".to_owned())
        .spawn(move || {
            // Kept as long as this thread runs, which is until wingspan
            // exits: dropping it would wait for winvd's thread.
            let _listener = listener;
            for event in events {
                if let winvd::DesktopEvent::DesktopChanged { new, old } = event {
                    changed(&new, &old);
                }
            }
        });
    if let Err(e) = spawned {
        log!("desktop changes not watched: no thread: {e}");
    }
}

/// Stops logging changes of the current desktop: none is logged once this
/// has returned.
pub fn stop_watching() {
    *lock(&WATCHING) = false;
}

/// Windows reported that the current desktop changed from `old` to `new`:
/// logged unless wingspan asked for it (see [`watch_changes`]).
fn changed(new: &winvd::Desktop, old: &winvd::Desktop) {
    let us = log::micros();
    let Ok(to) = new.get_id() else {
        return;
    };
    if switches::claim(&mut lock(&ASKED), &to, Instant::now()) {
        return;
    }
    let from = old
        .get_id()
        .map_or_else(|_| "?".to_owned(), |id| format!("{id:?}"));
    let at = new
        .get_index()
        .map_or_else(|_| "?".to_owned(), |i| (i + 1).to_string());
    let name = new.get_name().unwrap_or_default();
    let name = name.trim_end_matches(decide::MARKER);
    // Held while the line is written (see `WATCHING`).
    let watching = lock(&WATCHING);
    if *watching {
        log!(
            "desktop changed to={to:?} at={at} name={name:?} from={from} us={us}: not by wingspan"
        );
    }
}

/// wingspan is about to switch to `desktop`: the change of the current
/// desktop it causes is wingspan's (see [`watch_changes`]).
fn ask(desktop: GUID) {
    let mut asked = lock(&ASKED);
    asked.retain(|(_, at)| at.elapsed() < switches::ASKED_FOR);
    asked.push((desktop, Instant::now()));
}

/// wingspan's switch to `desktop` failed: no change comes of it.
fn unask(desktop: GUID) {
    let mut asked = lock(&ASKED);
    if let Some(at) = asked.iter().rposition(|(d, _)| *d == desktop) {
        asked.remove(at);
    }
}

/// Makes `desktop` the one on screen: with Windows' own slide if `slide`
/// and it is right next to the current one (see [`slide_to`]), otherwise,
/// or if the slide does not arrive in time, instantly. Logs which way it
/// went and how long it took. The change it causes is wingspan's: it is
/// not logged as one wingspan did not make (see [`watch_changes`]).
pub fn switch_to(desktop: GUID, slide: bool) -> Result<(), StepError> {
    let started = Instant::now();
    let mut why_not = String::new();
    ask(desktop);
    if slide {
        match slide_to(desktop) {
            Ok(()) => {
                log!(
                    "switch to={desktop:?} path=slide ms={}",
                    started.elapsed().as_millis()
                );
                return Ok(());
            }
            Err(why) => why_not = format!(" slide={why}"),
        }
    }
    let switched = step("switch", winvd::switch_desktop(desktop));
    if switched.is_err() {
        unask(desktop);
    }
    // Nothing that follows a switch (the focus, removing the own desktop)
    // starts before Windows reports it, or a bounded while has passed: it
    // closes the race of removing a desktop Windows is still switching
    // away from. It is not the cure for the Explorer crash seen in M1:
    // with this wait the crash still came once in 100 runs of the
    // two-window scenario. The leading suspect is the reorder
    // (`move_desktop`) right after the create, which is why the own
    // desktop is moved a moment later (see `switches::REORDER_DELAY`).
    let late = switched.is_ok() && !arrives(desktop, ARRIVAL_TIMEOUT);
    log!(
        "switch to={desktop:?} path=instant ms={}{why_not}{}",
        started.elapsed().as_millis(),
        if late { " arrived=false" } else { "" }
    );
    switched
}

/// Windows' own slide to `desktop` (PRD section 5, "Windows slide, how"):
/// if it is right next to the current desktop, presses `Win+Ctrl+arrow` for
/// the user, minding the modifier keys they hold (see
/// [`switches::slide_keys`]), and waits up to [`SLIDE_TIMEOUT`] for it to
/// come on screen. The error says why it did not happen, for the log.
///
/// Windows reports the target as current when its slide starts; the slide
/// itself then still plays. If the keys are handled only after the timeout
/// (after the instant switch), they move the user one desktop further:
/// nothing here can take them back, which is one reason the slide is not
/// the default animation.
fn slide_to(desktop: GUID) -> Result<(), &'static str> {
    let order = all_desktops().map_err(|_| "list_failed")?;
    let here = current().map_err(|_| "list_failed")?;
    let direction = switches::neighbour(&order, &here, &desktop).ok_or("not_adjacent")?;
    let held = held_modifiers();
    let keys = switches::slide_keys(direction, &held);
    let sent = press(&keys);
    if sent < keys.len() {
        if sent > 0 {
            // Windows took only part of the batch: some key the plan
            // pressed would stay down, or one the user holds would stay up.
            let undo = switches::undo_keys(&keys, sent, &held);
            let undone = press(&undo);
            log!(
                "slide keys: Windows took {sent} of {}; put back {undone} of {}",
                keys.len(),
                undo.len()
            );
        }
        return Err("input_refused");
    }
    if arrives(desktop, SLIDE_TIMEOUT) {
        Ok(())
    } else {
        Err("timeout")
    }
}

/// The virtual-key code for a slide key, and whether Windows wants it
/// marked as an extended key.
fn virtual_key(key: Key) -> (VIRTUAL_KEY, bool) {
    match key {
        Key::LeftWin => (VK_LWIN, true),
        Key::RightWin => (VK_RWIN, true),
        Key::LeftCtrl => (VK_LCONTROL, false),
        Key::RightCtrl => (VK_RCONTROL, true),
        Key::LeftShift => (VK_LSHIFT, false),
        Key::RightShift => (VK_RSHIFT, false),
        Key::LeftAlt => (VK_LMENU, false),
        Key::RightAlt => (VK_RMENU, true),
        Key::LeftArrow => (VK_LEFT, true),
        Key::RightArrow => (VK_RIGHT, true),
        // 0xE8 is listed as unassigned among the virtual-key codes.
        Key::Unassigned => (VIRTUAL_KEY(0xE8), false),
    }
}

/// The modifier keys that are down right now.
fn held_modifiers() -> Vec<Key> {
    Key::MODIFIERS
        .into_iter()
        .filter(|&key| {
            let (vk, _) = virtual_key(key);
            // SAFETY: plain query.
            let state = unsafe { GetAsyncKeyState(i32::from(vk.0)) };
            // The high bit means "down now".
            state < 0
        })
        .collect()
}

/// Sends `keys` as one batch of input, so nothing else comes in between;
/// returns how many of them Windows took (all of them, unless something
/// such as a locked desktop blocks input).
fn press(keys: &[(Key, Press)]) -> usize {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(key, press)| {
            let (vk, extended) = virtual_key(key);
            let mut flags = KEYBD_EVENT_FLAGS(0);
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if press == Press::Up {
                flags |= KEYEVENTF_KEYUP;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            }
        })
        .collect();
    if inputs.is_empty() {
        return 0;
    }
    // SAFETY: plain input call on a slice that outlives it.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    sent as usize
}

/// What [`leave`] found and did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    /// The own desktop was on screen, so [`leave`] went home.
    pub was_on_screen: bool,
    /// Every step that failed, as `"<step>: <error>"`.
    pub failed: Vec<String>,
    /// A step failed because Explorer is away (see
    /// [`StepError::shell_away`]): the leave is not done and should be
    /// tried again; every step can be (each is a no-op once done).
    pub shell_away: bool,
    /// The own desktop is gone: removed here, or gone already. False if
    /// its removal failed or was never reached.
    pub removed: bool,
}

/// Takes a window's own desktop away, step by step: puts the window
/// (`Some`, when it still exists) back on home, goes to home (with the
/// slide if `slide`) only if the own desktop is on screen (a user looking
/// at any other desktop stays there), and removes the own desktop, with
/// home taking anything left on it. If home is gone, a neighbour of the
/// own desktop stands in for it (see [`landing`]). An own desktop that is
/// already gone counts as removed.
///
/// `switched` runs right after the switch to home, before the removal, and
/// only if that switch was made and succeeded: what has to happen in the
/// moment after the switch (the focus) happens there.
///
/// Every step is tried even if an earlier one fails (removing the own
/// desktop moves the window home anyway). If the desktop list cannot be
/// read, it goes on as if home and the own desktop both still exist;
/// unless Explorer is away, which makes every other step fail as well:
/// then it stops there.
pub fn leave(hwnd: Option<HWND>, pair: &Pair, slide: bool, switched: impl FnOnce()) -> Left {
    let mut left = Left {
        was_on_screen: false,
        failed: Vec::new(),
        shell_away: false,
        removed: false,
    };
    let mut fail = |e: StepError| {
        left.shell_away |= e.shell_away();
        left.failed.push(e.to_string());
    };
    let (home, own_exists) = match all_desktops() {
        Ok(ids) => match landing(pair, &ids) {
            Ok(home) => (home, ids.contains(&pair.own)),
            Err(e) => {
                // Home and the own desktop are both gone: nothing to undo.
                left.failed.push(e);
                left.removed = true;
                return left;
            }
        },
        Err(e) if e.shell_away() => {
            fail(e);
            return left;
        }
        Err(e) => {
            fail(e);
            (pair.home, true)
        }
    };
    let own = pair.own;

    if let Some(hwnd) = hwnd
        && let Err(e) = step("move window", winvd::move_window_to_desktop(home, &hwnd))
        // SAFETY: plain query. A window that closed meanwhile needs no moving.
        && unsafe { IsWindow(hwnd) }.as_bool()
    {
        fail(e);
    }
    let was_on_screen = match current() {
        Ok(current) => current == own,
        Err(e) => {
            fail(e);
            false
        }
    };
    if was_on_screen {
        match switch_to(home, slide) {
            Ok(()) => switched(),
            Err(e) => fail(e),
        }
    }
    let removed = !own_exists || remove(own, home).map_err(&mut fail).is_ok();
    left.was_on_screen = was_on_screen;
    left.removed = removed;
    left
}

/// How long wingspan waits for Windows to report a desktop on screen after
/// an instant switch.
const ARRIVAL_TIMEOUT: Duration = Duration::from_millis(500);

/// Where a leaving window goes (rule 6): home if it still exists, else
/// the desktop left of its own desktop (or right of it, if the own desktop
/// is first).
///
/// Ruling: "left of own" stands even though, for the first second after an
/// enter (before the late reorder) or after a failed late reorder, the own
/// desktop still sits at the end of the row, so its left neighbour is not
/// the one home had: the window then lands on the row's last other
/// desktop.
fn landing(pair: &Pair, ids: &[GUID]) -> Result<GUID, String> {
    if ids.contains(&pair.home) {
        return Ok(pair.home);
    }
    let own = ids
        .iter()
        .position(|id| *id == pair.own)
        .ok_or("find home: home and the own desktop are both gone")?;
    let neighbour = if own > 0 { own - 1 } else { own + 1 };
    ids.get(neighbour)
        .copied()
        .ok_or_else(|| "find home: home is gone and no other desktop is left".to_owned())
}

/// Whether the virtual-desktop API answers; `Ok` carries the desktop count.
pub fn api_ok() -> Result<u32, String> {
    winvd::get_desktop_count().map_err(|e| format!("{e:?}"))
}

/// The name of the window's app, for its own desktop: see
/// [`decide::app_label`].
pub fn app_name(hwnd: HWND) -> String {
    let path = exe_path(hwnd);
    let description = path.as_deref().and_then(file_description);
    decide::app_label(description.as_deref(), path.as_deref())
}

/// The file name of the exe that owns the window (such as `game.exe`),
/// for the exclusion list; `None` if Windows does not say (a process it
/// does not let wingspan look into; an elevated one does say).
pub fn exe_file_name(hwnd: HWND) -> Option<String> {
    exe_path(hwnd).map(|path| settings::file_name(&path).to_owned())
}

/// Whether the window's program runs above wingspan (see
/// [`decide::above`]): its integrity level against wingspan's own, which
/// is read once.
pub fn runs_above(hwnd: HWND) -> Option<decide::Above> {
    static OWN: OnceLock<Option<u32>> = OnceLock::new();
    // SAFETY: the pseudo handle of this process; it needs no closing.
    let own = *OWN.get_or_init(|| integrity_level(unsafe { GetCurrentProcess() }));
    decide::above(own, owner_level(hwnd))
}

/// The integrity level of the program that owns the window; `None` if
/// Windows does not let wingspan look (opening the process or its token is
/// denied). Measured in the test VM: a program that is not elevated may
/// open an elevated one's token and read its level.
fn owner_level(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let level = integrity_level(process);
    // SAFETY: `process` is a handle we own.
    let _ = unsafe { CloseHandle(process) };
    level
}

/// A process's integrity level: the last part of its token's mandatory
/// label (such as [`decide::MEDIUM`]).
fn integrity_level(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    // SAFETY: `token` is closed below on every path.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    // u64 units keep the label, which starts with a pointer, aligned; the
    // label and its SID take 28 bytes.
    let mut buffer = [0u64; 8];
    let mut len = 0;
    // SAFETY: the length passed is the buffer's real size in bytes.
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut len,
        )
    };
    // SAFETY: `token` is a handle we own.
    let _ = unsafe { CloseHandle(token) };
    read.ok()?;
    // SAFETY: Windows filled the buffer with a TOKEN_MANDATORY_LABEL whose
    // SID lies inside the buffer, which is still alive.
    unsafe {
        let sid = (*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid;
        let last = u32::from(*GetSidSubAuthorityCount(sid)).checked_sub(1)?;
        Some(*GetSidSubAuthority(sid, last))
    }
}

/// Full path of the exe that owns the window.
fn exe_path(hwnd: HWND) -> Option<String> {
    let mut pid = 0;
    // SAFETY: plain query; `pid` outlives the call.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    // SAFETY: the handle is closed below on every path.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = vec![0u16; 32_768];
    let mut len = buffer.len() as u32;
    // SAFETY: `len` is the buffer's real size in characters.
    let named = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: `process` is a handle we own.
    let _ = unsafe { CloseHandle(process) };
    named.ok()?;
    Some(String::from_utf16_lossy(buffer.get(..len as usize)?))
}

/// The FileDescription string from an exe's version resource.
fn file_description(path: &str) -> Option<String> {
    version_string(path, "FileDescription")
}

/// A string (such as `FileDescription` or `ProductVersion`) from an exe's
/// version resource.
pub fn version_string(path: &str, name: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: plain query on a NUL-terminated path.
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    // u32 units keep every value inside it aligned for reading as u16.
    let mut data = vec![0u32; size.div_ceil(4) as usize];
    // SAFETY: `data` holds at least `size` bytes.
    unsafe { GetFileVersionInfoW(&path, 0, size, data.as_mut_ptr().cast()) }.ok()?;

    // Each (language, code page) the resource lists, then US English/Unicode,
    // which is what most exes use.
    let mut tables = Vec::new();
    if let Some(words) = query(&data, r"\VarFileInfo\Translation", true) {
        tables.extend(
            words
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[lang, cp]| (lang, cp)),
        );
    }
    tables.push((0x0409, 0x04b0));

    tables.into_iter().find_map(|(language, code_page)| {
        let key = format!(r"\StringFileInfo\{language:04x}{code_page:04x}\{name}");
        let text = String::from_utf16_lossy(query(&data, &key, false)?);
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

/// A value from a version resource as UTF-16 units. Windows reports the
/// length in bytes for binary values (`len_in_bytes`, e.g. the translation
/// table) and in characters for strings.
fn query<'a>(data: &'a [u32], key: &str, len_in_bytes: bool) -> Option<&'a [u16]> {
    let key = HSTRING::from(key);
    let mut value = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `data` is a version resource from GetFileVersionInfoW; the
    // result points into it, so it lives as long as `data`.
    let found = unsafe { VerQueryValueW(data.as_ptr().cast(), &key, &mut value, &mut len) };
    if !found.as_bool() || value.is_null() || len == 0 {
        return None;
    }
    let units = if len_in_bytes { len / 2 } else { len } as usize;
    // SAFETY: Windows says `value` points at `units` UTF-16 units inside `data`.
    Some(unsafe { std::slice::from_raw_parts(value.cast::<u16>(), units) })
}
