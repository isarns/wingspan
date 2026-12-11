//! The settings file (PRD section 6): one small text file,
//! `%APPDATA%\wingspan\settings.ini`, that the user may edit by hand, that
//! the tray menu writes, and that wingspan reads again while it runs.
//!
//! The format: UTF-8 text, one `key = value` per line. `#` starts a comment
//! at the start of a line or after a space or tab (so a file name such as
//! `c#.exe` can still be listed). Blank lines are fine. Keys, and the words
//! `true`, `false`, `mac`, `slide` and `off`, ignore letter case. An unknown
//! key, a line that is not `key = value`, or a bad value is skipped with a
//! warning; a key with a bad value keeps its default.
//!
//! Parsing and rendering are pure, as are the tray menu's helpers (the
//! `Excluded apps` list). Reading, writing and re-reading the file use only
//! the standard library; the reload's timer and the menu's changes are
//! Windows glue.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::log;

/// What the user chose.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Rule 1 fires (`enabled = false`: paused).
    pub enabled: bool,
    /// How wingspan goes to and from a window's own desktop.
    pub animation: Animation,
    /// Run wingspan when the user signs in.
    pub start_at_login: bool,
    /// Look for a newer version now and then.
    pub check_for_updates: bool,
    /// File names of programs whose windows never get their own desktop.
    pub exclude: Vec<String>,
}

/// The animation setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Animation {
    /// The custom-drawn Mac-style animation (`mac`): an enter grows the
    /// window into its own desktop, a restore's leave hands it over to home
    /// under a freeze-frame (see `anim`); the switches under it are
    /// instant.
    Mac,
    /// Windows' own desktop slide (`slide`).
    Slide,
    /// None: the switch is instant (`off`).
    Off,
}

impl Animation {
    const ALL: [Animation; 3] = [Animation::Mac, Animation::Slide, Animation::Off];

    /// The word for it in the file.
    fn word(self) -> &'static str {
        match self {
            Animation::Mac => "mac",
            Animation::Slide => "slide",
            Animation::Off => "off",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            animation: Animation::Off,
            start_at_login: false,
            check_for_updates: true,
            exclude: Vec::new(),
        }
    }
}

impl Settings {
    /// Whether a program with this exe file name (such as `game.exe`) is
    /// on the exclusion list. Letter case (ASCII) and spaces around the
    /// names do not matter.
    pub fn is_excluded(&self, exe_file_name: &str) -> bool {
        let name = exe_file_name.trim();
        !name.is_empty()
            && self
                .exclude
                .iter()
                .any(|entry| entry.trim().eq_ignore_ascii_case(name))
    }

    /// For the log: `enabled=true animation=off exclude=2`.
    pub fn describe(&self) -> String {
        format!(
            "enabled={} animation={} exclude={}",
            self.enabled,
            self.animation.word(),
            self.exclude.len()
        )
    }
}

// ------------------------------------------------------- tray helpers

/// wingspan's own exe: never offered for exclusion.
pub const OWN_EXE: &str = "wingspan.exe";

/// How many recently seen apps the tray's `Excluded apps` menu lists.
pub const RECENT_MAX: usize = 10;

/// The tray's `Excluded apps` menu: the apps in `recent` (most recent
/// first) up to [`RECENT_MAX`], then the apps on the exclusion list
/// `excluded` that are not among them, so each excluded app can be
/// unticked. Each comes with its tick (excluded or not). Names compare
/// ignoring case (and spaces around them); each app is listed once, and
/// wingspan's own exe never.
pub fn excluded_menu(recent: &[String], excluded: &[String]) -> Vec<(String, bool)> {
    let mut menu: Vec<(String, bool)> = Vec::new();
    let add = |name: &str, menu: &mut Vec<(String, bool)>| {
        let name = name.trim();
        if name.is_empty()
            || name.eq_ignore_ascii_case(OWN_EXE)
            || menu
                .iter()
                .any(|(listed, _)| listed.eq_ignore_ascii_case(name))
        {
            return;
        }
        let ticked = excluded
            .iter()
            .any(|entry| entry.trim().eq_ignore_ascii_case(name));
        menu.push((name.to_owned(), ticked));
    };
    for name in recent {
        if menu.len() == RECENT_MAX {
            break;
        }
        add(name, &mut menu);
    }
    for name in excluded {
        add(name, &mut menu);
    }
    menu
}

/// Ticks or unticks `exe` on the exclusion list: removes every entry that
/// names it (ignoring case), or adds it at the end if none did.
pub fn toggle_excluded(settings: &mut Settings, exe: &str) {
    let exe = exe.trim();
    let before = settings.exclude.len();
    settings
        .exclude
        .retain(|entry| !entry.trim().eq_ignore_ascii_case(exe));
    if settings.exclude.len() == before && !exe.is_empty() {
        settings.exclude.push(exe.to_owned());
    }
}

/// Puts `exe` first in `recent` (most recent first, each name once,
/// ignoring case), keeping at most [`RECENT_MAX`].
pub fn push_recent(recent: &mut Vec<String>, exe: &str) {
    if exe.is_empty() {
        return;
    }
    recent.retain(|seen| !seen.eq_ignore_ascii_case(exe));
    recent.insert(0, exe.to_owned());
    recent.truncate(RECENT_MAX);
}

/// The last part of a path: `C:\Games\game.exe` → `game.exe`.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The settings in `text` (the file's content), and one human-readable
/// warning per line that was skipped.
pub fn parse(text: &str) -> (Settings, Vec<String>) {
    let mut settings = Settings::default();
    let mut warnings = Vec::new();
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!(
                "line {number}: {line:?} is not `key = value`; ignored"
            ));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let bad = |want: &str| {
            format!("line {number}: bad value {value:?} for {key} (want {want}); ignored")
        };
        match key.to_ascii_lowercase().as_str() {
            "enabled" => match boolean(value) {
                Some(on) => settings.enabled = on,
                None => warnings.push(bad("true or false")),
            },
            "animation" => match Animation::ALL
                .into_iter()
                .find(|a| a.word().eq_ignore_ascii_case(value))
            {
                Some(animation) => settings.animation = animation,
                None => warnings.push(bad("mac, slide or off")),
            },
            "start_at_login" => match boolean(value) {
                Some(on) => settings.start_at_login = on,
                None => warnings.push(bad("true or false")),
            },
            "check_for_updates" => match boolean(value) {
                Some(on) => settings.check_for_updates = on,
                None => warnings.push(bad("true or false")),
            },
            "exclude" => {
                settings.exclude = value
                    .split(',')
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "" => warnings.push(format!("line {number}: {line:?} has no key; ignored")),
            _ => warnings.push(format!("line {number}: unknown key {key:?}; ignored")),
        }
    }
    (settings, warnings)
}

/// The line up to its comment: a `#` at its start or after a space or tab.
fn strip_comment(line: &str) -> &str {
    let mut previous = None;
    for (at, c) in line.char_indices() {
        if c == '#' && matches!(previous, None | Some(' ' | '\t')) {
            return &line[..at];
        }
        previous = Some(c);
    }
    line
}

fn boolean(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// The file's content for `settings`: a two-line header, then every key in
/// a fixed order. `parse(&render(s)) == (s, [])` for every `s` whose
/// exclusion entries are as [`parse`] makes them: trimmed, not empty, and
/// with no comma and no `#` after a space or tab.
pub fn render(settings: &Settings) -> String {
    let mut exclude = String::from("exclude =");
    if !settings.exclude.is_empty() {
        exclude.push(' ');
        exclude.push_str(&settings.exclude.join(", "));
    }
    format!(
        "# wingspan settings. You may edit this file by hand.\n\
         # Changes apply within a few seconds.\n\
         enabled = {}\n\
         animation = {}\n\
         start_at_login = {}\n\
         check_for_updates = {}\n\
         {exclude}\n",
        settings.enabled,
        settings.animation.word(),
        settings.start_at_login,
        settings.check_for_updates,
    )
}

/// Whether a reload may take `new_text`, the file as just read, after
/// `previous_text`, the last content taken: not when the new text is empty
/// (or only white space) and the previous was not. An editor that saves by
/// truncating the file and then writing it can be caught in between; the
/// settings in force then stay, and the next change of the file is read.
pub fn accept_reload(previous_text: &str, new_text: &str) -> bool {
    let blank = |text: &str| text.trim_start_matches('\u{FEFF}').trim().is_empty();
    !blank(new_text) || blank(previous_text)
}

// ------------------------------------------------------------------ file

/// `%APPDATA%\wingspan\settings.ini`. Windows always sets `APPDATA` for a
/// signed-in user; without it, the temp folder stands in.
pub fn path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    path_under(&appdata)
}

/// Where the settings file lives under an `APPDATA` folder.
pub fn path_under(appdata: &Path) -> PathBuf {
    appdata.join("wingspan").join("settings.ini")
}

/// The settings in the file; the defaults when there is no file (which is
/// not created). Each warning, and a file that cannot be read, is logged.
pub fn load() -> Settings {
    let (_, settings, warnings) = Reload::start(path());
    for warning in warnings {
        log!("settings: {warning}");
    }
    settings
}

/// What the settings file says about start at login, read quietly (the
/// reload logs its warnings when it reads it): `None` when there is no
/// file, or it cannot be read.
pub fn file_start_at_login() -> Option<bool> {
    let bytes = fs::read(path()).ok()?;
    Some(parse(&String::from_utf8_lossy(&bytes)).0.start_at_login)
}

/// Writes the file: creates its folder, writes a temporary file next to it
/// and renames that over it, so no reader ever sees half of it.
pub fn save(settings: &Settings) -> Result<(), String> {
    save_to(&path(), settings)
}

fn save_to(path: &Path, settings: &Settings) -> Result<(), String> {
    let folder = path
        .parent()
        .ok_or_else(|| format!("save settings: {} has no folder", path.display()))?;
    fs::create_dir_all(folder)
        .map_err(|e| format!("save settings: create {}: {e}", folder.display()))?;
    let mut temp_name = path.file_name().unwrap_or_default().to_os_string();
    temp_name.push(".tmp");
    let temp = path.with_file_name(temp_name);
    fs::write(&temp, render(settings))
        .map_err(|e| format!("save settings: write {}: {e}", temp.display()))?;
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("save settings: replace {}: {e}", path.display())
    })
}

/// The file's content; empty when there is no file. Bytes that are not
/// UTF-8 are replaced, so they spoil only their own line.
fn read_text(path: &Path) -> io::Result<String> {
    match fs::read(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// What tells the reload the file changed: its size and last write time;
/// `None` while there is no file.
type Stamp = Option<(u64, SystemTime)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

/// How often the reload looks at the file.
pub const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// When the reload reads the file: once it has changed and then stopped
/// changing. A look that finds a new stamp only remembers it; the file is
/// read at the next look that finds that same stamp again. So a file that
/// is still being written (an editor that truncates it first, then writes)
/// is not read half way, and a change is taken two to four seconds after
/// its last write. Pure, over any stamp `S`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Settle<S> {
    /// The stamp of the file as last read.
    read: S,
    /// A stamp, other than `read`, that the last look found.
    seen: Option<S>,
    /// The stamp at which a read last failed (see [`Settle::failed`]).
    failed: Option<S>,
}

impl<S: Copy + PartialEq> Settle<S> {
    /// For a file last read at `read`.
    fn new(read: S) -> Self {
        Settle {
            read,
            seen: None,
            failed: None,
        }
    }

    /// A look found the file at `now`: whether to read it now.
    fn look(&mut self, now: S) -> bool {
        if now == self.read {
            self.seen = None;
            return false;
        }
        let stopped = self.seen == Some(now);
        self.seen = Some(now);
        stopped
    }

    /// The file was read at `stamp` (and taken, or skipped as empty or
    /// gone): later looks wait for it to change from there. Not called when
    /// the read failed, so the next look that finds the same stamp reads
    /// it again.
    fn done(&mut self, stamp: S) {
        *self = Settle::new(stamp);
    }

    /// A read of the file at `stamp` failed: whether that is news for the
    /// log. Only the first failure at a stamp is; the same file failing
    /// again at the next looks (each reads it again) is not, until it
    /// changes or is read.
    fn failed(&mut self, stamp: S) -> bool {
        let news = self.failed != Some(stamp);
        self.failed = Some(stamp);
        news
    }

    /// The file is wanted now, found at `now`: the next look that finds it
    /// so reads it, without waiting for another one.
    fn hurry(&mut self, now: S) {
        if now != self.read {
            self.seen = Some(now);
        }
    }
}

/// Hand edits picked up without a restart: looks at the file now and then
/// ([`Reload::poll`]) and reads it again once its size or last write time
/// changed and then stayed the same for one look (see [`Settle`]).
pub struct Reload {
    path: PathBuf,
    /// When to read the file again.
    settle: Settle<Stamp>,
    /// The content the settings in force came from (or that a change made
    /// in wingspan wrote: see [`Reload::save`]).
    text: String,
    /// The settings in force.
    settings: Settings,
}

impl Reload {
    /// Reads the file at `path` as it is now: returns the reload, the
    /// settings in the file (the defaults when there is none, or when it
    /// cannot be read, which is logged and tried again at the next looks)
    /// and the warnings for its lines.
    pub fn start(path: PathBuf) -> (Reload, Settings, Vec<String>) {
        // The stamp comes first, so a change made during the read is seen
        // at the next look.
        let stamp = stamp(&path);
        let (settle, text) = match read_text(&path) {
            Ok(text) => (Settle::new(stamp), text),
            Err(e) => {
                log!(
                    "settings: cannot read {}: {e}; using the defaults until it can be read",
                    path.display()
                );
                // As if there were no file: the file there now is read
                // once two looks find it unchanged. This failure is logged.
                let mut settle = Settle::new(None);
                settle.failed(stamp);
                (settle, String::new())
            }
        };
        let (settings, warnings) = parse(&text);
        let reload = Reload {
            path,
            settle,
            text,
            settings: settings.clone(),
        };
        (reload, settings, warnings)
    }

    /// Looks at the file: the new settings when it changed, stopped
    /// changing (see [`Settle`]) and was taken. Logs `settings reloaded: …`
    /// with the warnings and the settings now in force; or, when it keeps
    /// the settings in force, why. A file that is empty (see
    /// [`accept_reload`]) or gone (an editor may delete it before putting
    /// the new one in place) keeps them until its next change; one that
    /// cannot be read keeps them, and the next look reads it again (that
    /// is logged once for as long as the file stays as it is).
    pub fn poll(&mut self) -> Option<Settings> {
        let now = stamp(&self.path);
        if !self.settle.look(now) {
            return None;
        }
        if now.is_none() {
            self.settle.done(now);
            log!("settings reload skipped: the file is gone; keeping the settings in force");
            return None;
        }
        let text = match read_text(&self.path) {
            Ok(text) => text,
            Err(e) => {
                if self.settle.failed(now) {
                    log!(
                        "settings reload skipped: cannot read the file: {e}; keeping the settings in force, trying again"
                    );
                }
                return None;
            }
        };
        self.settle.done(now);
        if !accept_reload(&self.text, &text) {
            log!("settings reload skipped: the file is empty; keeping the settings in force");
            return None;
        }
        let (settings, warnings) = parse(&text);
        self.text = text;
        self.settings = settings.clone();
        if warnings.is_empty() {
            log!("settings reloaded: no warnings");
        } else {
            log!("settings reloaded: {}", warnings.join("; "));
        }
        log!("settings: {}", settings.describe());
        Some(settings)
    }

    /// The settings in force: as the file was last taken, or as a change
    /// made in wingspan last left them.
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Whether [`Reload::start`] read a file (an empty one too): not when
    /// there was none, or it could not be read (then its settings are the
    /// defaults, which no file said).
    pub fn read_a_file(&self) -> bool {
        self.settle.read.is_some()
    }

    /// A change of the file that the looks have not taken yet (a hand edit
    /// saved less than two looks ago): read now, as [`Reload::poll`] would
    /// at its next look, before wingspan changes the settings itself, so
    /// the change is made on top of it rather than overwriting it.
    pub fn take_pending(&mut self) -> Option<Settings> {
        self.settle.hurry(stamp(&self.path));
        self.poll()
    }

    /// A change made in wingspan (the tray menu): `settings` are in force
    /// from now on, and written to the file (see [`save`]), which is
    /// created again if it is gone. The looks that follow find the file as
    /// written and read nothing. If it cannot be written, the settings are
    /// in force all the same, until the file changes or the next change is
    /// saved.
    pub fn save(&mut self, settings: &Settings) -> Result<(), String> {
        self.settings = settings.clone();
        save_to(&self.path, settings)?;
        self.text = render(settings);
        self.settle.done(stamp(&self.path));
        Ok(())
    }
}

// ------------------------------------------------------ reload timer

/// The id of the reload's timer on wingspan's window (the late reorder's
/// is `watch`'s 1).
pub const RELOAD_TIMER: usize = 2;

#[cfg(windows)]
thread_local! {
    static RELOAD: std::cell::RefCell<Option<Reload>> = const { std::cell::RefCell::new(None) };
}

/// Settings read from the file put in force: handed to `watch`, and the
/// `Run` value made to follow `start_at_login` (see
/// `autostart::follow_file`, which changes nothing when it matches
/// already). Every way settings are taken from the file comes through
/// here: the reload's looks ([`on_timer`]), the read when wingspan turns
/// ready ([`start_reload`]) or when the tray needs the settings before
/// that, and a hand edit that a change made in wingspan takes first
/// ([`change`]). So a hand edit of `start_at_login` always moves the `Run`
/// value. Applying them moves no window: they only change what the next
/// decision sees.
#[cfg(windows)]
fn apply_from_file(settings: &Settings) {
    crate::watch::set_settings(settings);
    crate::autostart::follow_file(settings.start_at_login);
}

/// Reads the settings file, logs the settings in force and the file's
/// warnings, puts the settings in force (through [`apply_from_file`] when
/// a file said them; the defaults with no file only go to `watch`) and
/// starts looking at the file every [`RELOAD_EVERY`]. `window` is a window
/// of this thread whose procedure passes `WM_TIMER` for [`RELOAD_TIMER`]
/// on to [`on_timer`].
#[cfg(windows)]
pub fn start_reload(window: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::SetTimer;

    let (reload, settings, warnings) = Reload::start(path());
    log!("settings: {}", settings.describe());
    for warning in warnings {
        log!("settings: {warning}");
    }
    let from_file = reload.read_a_file();
    RELOAD.set(Some(reload));
    let ms = RELOAD_EVERY.as_millis() as u32;
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives
    // through its message loop.
    if unsafe { SetTimer(window, RELOAD_TIMER, ms, None) } == 0 {
        log!(
            "settings: no reload timer: {}; hand edits apply at the next start",
            windows::core::Error::from_win32()
        );
    }
    if from_file {
        apply_from_file(&settings);
    } else {
        crate::watch::set_settings(&settings);
    }
}

/// `WM_TIMER` for [`RELOAD_TIMER`]: looks at the file and, when it changed
/// and was taken, puts the new settings in force (see
/// [`apply_from_file`]).
#[cfg(windows)]
pub fn on_timer() {
    let changed = RELOAD.with_borrow_mut(|reload| reload.as_mut().and_then(Reload::poll));
    if let Some(settings) = changed {
        apply_from_file(&settings);
    }
}

// ------------------------------------------------------ the tray's side

/// Runs `with` on the reload. Before [`start_reload`] ran (wingspan is
/// idle, see `watch::start`), one is made first from the file as it is,
/// without a timer, so the tray menu shows and changes the settings in the
/// file even then ([`start_reload`] replaces it later, reading the file
/// again). Returns what `with` returned, and the settings of a reload just
/// made from a file, which the caller puts in force (see
/// [`apply_from_file`]) once the reload is no longer borrowed.
#[cfg(windows)]
fn with_reload<T>(with: impl FnOnce(&mut Reload) -> T) -> (T, Option<Settings>) {
    RELOAD.with_borrow_mut(|slot| {
        let mut made = None;
        let reload = slot.get_or_insert_with(|| {
            let (reload, settings, _) = Reload::start(path());
            if reload.read_a_file() {
                made = Some(settings);
            }
            reload
        });
        (with(reload), made)
    })
}

/// The settings in force, for the tray menu.
#[cfg(windows)]
pub fn in_force() -> Settings {
    let (settings, made) = with_reload(|reload| reload.settings().clone());
    if let Some(made) = made {
        apply_from_file(&made);
    }
    settings
}

/// A change made in wingspan (the tray menu, the first-run answer),
/// applied at once: `change` is made to the settings in force, they are
/// put in force and then saved (see [`Reload::save`]): `settings saved:
/// …`, or why the file could not be written (the change is in force all
/// the same).
///
/// A hand edit of the file that the looks have not taken yet is taken
/// first (see [`Reload::take_pending`]), so the change is made on top of
/// it; the settings then came from the file in part and are put in force
/// as any settings read from it are (see [`apply_from_file`]): a hand edit
/// of `start_at_login` moves the `Run` value here too. A `change` that
/// sets `start_at_login` itself makes the `Run` value follow it on its
/// own (see `autostart`); following the file then changes nothing, or is
/// refused while that change is being made.
#[cfg(windows)]
pub fn change(change: impl FnOnce(&mut Settings)) {
    let ((settings, edited), made) = with_reload(|reload| {
        let edited = reload.take_pending().is_some();
        let mut settings = reload.settings().clone();
        change(&mut settings);
        (settings, edited)
    });
    if edited || made.is_some() {
        apply_from_file(&settings);
    } else {
        crate::watch::set_settings(&settings);
    }
    match with_reload(|reload| reload.save(&settings)).0 {
        Ok(()) => log!("settings saved: {}", settings.describe()),
        Err(e) => log!("settings not saved: {e}; the change applies until wingspan quits"),
    }
}

/// The settings file, for `Edit list…`: written first, with the settings
/// in force, if there is none.
#[cfg(windows)]
pub fn ensure_file() -> PathBuf {
    let path = path();
    if !path.exists() {
        change(|_| {});
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings with every value away from its default.
    fn changed() -> Settings {
        Settings {
            enabled: false,
            animation: Animation::Slide,
            start_at_login: true,
            check_for_updates: false,
            exclude: vec!["game.exe".to_owned()],
        }
    }

    #[test]
    fn defaults_when_empty() {
        let defaults = Settings::default();
        assert!(defaults.enabled);
        assert_eq!(defaults.animation, Animation::Off);
        assert!(!defaults.start_at_login);
        assert!(defaults.check_for_updates);
        assert!(defaults.exclude.is_empty());
        for text in ["", "\n\n", "   \r\n\t\n", "# only a comment\n", "\u{FEFF}"] {
            let (settings, warnings) = parse(text);
            assert_eq!(settings, defaults, "{text:?}");
            assert!(warnings.is_empty(), "{text:?}: {warnings:?}");
        }
    }

    #[test]
    fn round_trip() {
        let mut cases = vec![Settings::default(), changed()];
        for animation in [Animation::Mac, Animation::Slide, Animation::Off] {
            cases.push(Settings {
                animation,
                ..Settings::default()
            });
        }
        cases.push(Settings {
            exclude: vec![
                "a.exe".to_owned(),
                "My Game.EXE".to_owned(),
                "c#.exe".to_owned(),
                "tool".to_owned(),
            ],
            ..changed()
        });
        cases.push(Settings {
            exclude: Vec::new(),
            ..changed()
        });
        for settings in cases {
            let text = render(&settings);
            let (back, warnings) = parse(&text);
            assert_eq!(back, settings, "{text}");
            assert!(warnings.is_empty(), "{text}: {warnings:?}");
        }
    }

    #[test]
    fn render_writes_a_header_and_every_key_in_order() {
        let text = render(&changed());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 7, "{text}");
        assert!(
            lines[0].starts_with('#') && lines[1].starts_with('#'),
            "{text}"
        );
        assert!(lines[0].contains("by hand"), "{text}");
        assert!(lines[1].contains("few seconds"), "{text}");
        assert_eq!(
            lines[2..],
            [
                "enabled = false",
                "animation = slide",
                "start_at_login = true",
                "check_for_updates = false",
                "exclude = game.exe",
            ]
        );
        assert!(text.ends_with('\n'));
        let empty = render(&Settings::default());
        assert!(empty.ends_with("\nexclude =\n"), "{empty}");
    }

    #[test]
    fn comments_and_blank_lines() {
        let text = "# wingspan\r\n\r\n   # indented comment\r\n\
                    enabled = false # paused for now\r\n\
                    \r\n\
                    \tanimation=slide\t# a tab before\r\n\
                    exclude = c#.exe, b.exe # the rest is not listed, x.exe\r\n";
        let (settings, warnings) = parse(text);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            settings,
            Settings {
                enabled: false,
                animation: Animation::Slide,
                exclude: vec!["c#.exe".to_owned(), "b.exe".to_owned()],
                ..Settings::default()
            }
        );
        // A byte-order mark in front of the first line changes nothing.
        let (with_mark, _) = parse(&format!("\u{FEFF}{text}"));
        assert_eq!(with_mark, settings);
    }

    #[test]
    fn keys_ignore_case() {
        let (settings, warnings) = parse(
            "ENABLED = false\nAnimation = Mac\nStart_At_Login = TRUE\n\
             Check_For_Updates = False\nExclude = x.exe\n",
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            settings,
            Settings {
                enabled: false,
                animation: Animation::Mac,
                start_at_login: true,
                check_for_updates: false,
                exclude: vec!["x.exe".to_owned()],
            }
        );
    }

    #[test]
    fn bad_value_keeps_default_and_warns() {
        let text = "enabled = maybe\nanimation = fade\nstart_at_login = yes\n\
                    check_for_updates =\nexclude = a.exe\n";
        let (settings, warnings) = parse(text);
        assert_eq!(
            settings,
            Settings {
                exclude: vec!["a.exe".to_owned()],
                ..Settings::default()
            }
        );
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        for (line, (key, value)) in warnings.iter().zip([
            ("enabled", "maybe"),
            ("animation", "fade"),
            ("start_at_login", "yes"),
            ("check_for_updates", ""),
        ]) {
            assert!(
                line.contains(key) && line.contains(&format!("{value:?}")),
                "{line:?} should name {key} and {value:?}"
            );
        }
        assert!(warnings[0].starts_with("line 1:"), "{warnings:?}");
        assert!(warnings[3].starts_with("line 4:"), "{warnings:?}");
    }

    #[test]
    fn unknown_key_warns() {
        let (settings, warnings) =
            parse("colour = blue\nenabled = false\njust some words\n= true\n");
        assert_eq!(
            settings,
            Settings {
                enabled: false,
                ..Settings::default()
            }
        );
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(
            warnings[0].starts_with("line 1:") && warnings[0].contains("\"colour\""),
            "{warnings:?}"
        );
        assert!(warnings[1].starts_with("line 3:"), "{warnings:?}");
        assert!(warnings[2].starts_with("line 4:"), "{warnings:?}");
    }

    #[test]
    fn exclusion_ignores_case_and_spaces() {
        let (settings, warnings) = parse("exclude =  Game.EXE ,other.exe,,  third app.exe  ,\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(settings.exclude, ["Game.EXE", "other.exe", "third app.exe"]);
        for name in [
            "game.exe",
            "GAME.EXE",
            "Game.exe",
            "OTHER.exe",
            "third app.exe",
            "Third App.EXE",
        ] {
            assert!(settings.is_excluded(name), "{name:?}");
        }
        for name in ["game", "game.exe.bak", "my game.exe", "thirdapp.exe", ""] {
            assert!(!settings.is_excluded(name), "{name:?}");
        }
        assert!(!Settings::default().is_excluded("game.exe"));
    }

    #[test]
    fn partial_file_keeps_previous() {
        let previous = render(&changed());
        // The editor truncated the file and has not written it yet.
        for torn in ["", "   ", "\r\n", " \t\n\n", "\u{FEFF}", "\u{FEFF} \r\n"] {
            assert!(!accept_reload(&previous, torn), "{torn:?}");
        }
        // The next look finds the whole file again.
        assert!(accept_reload(&previous, &previous));
        assert!(accept_reload(&previous, "enabled = true\n"));
        // Nothing to keep: an empty file read after an empty (or missing) one.
        assert!(accept_reload("", ""));
        assert!(accept_reload(" \n", "\u{FEFF}"));
        assert!(accept_reload("", "enabled = false\n"));
    }

    #[test]
    fn describe_names_what_matters_to_the_log() {
        assert_eq!(
            Settings::default().describe(),
            "enabled=true animation=off exclude=0"
        );
        let two = Settings {
            exclude: vec!["a.exe".to_owned(), "b.exe".to_owned()],
            ..changed()
        };
        assert_eq!(two.describe(), "enabled=false animation=slide exclude=2");
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|&name| name.to_owned()).collect()
    }

    #[test]
    fn excluded_menu_lists_union() {
        let recent = names(&["Code.exe", "game.exe", "chrome.exe"]);
        // One excluded app was seen recently (in another letter case), two
        // were not, one of them listed twice.
        let excluded = names(&["GAME.EXE", "old tool.exe", " Old Tool.EXE ", "steam.exe"]);
        assert_eq!(
            excluded_menu(&recent, &excluded),
            [
                ("Code.exe".to_owned(), false),
                ("game.exe".to_owned(), true),
                ("chrome.exe".to_owned(), false),
                ("old tool.exe".to_owned(), true),
                ("steam.exe".to_owned(), true),
            ]
        );
        assert!(excluded_menu(&[], &[]).is_empty());
        assert_eq!(
            excluded_menu(&[], &names(&["a.exe", "", "  "])),
            [("a.exe".to_owned(), true)]
        );
    }

    #[test]
    fn excluded_menu_caps_recent_at_ten() {
        let recent: Vec<String> = (1..=12).map(|n| format!("app{n}.exe")).collect();
        // app12.exe is excluded but beyond the ten: listed after them.
        let menu = excluded_menu(&recent, &names(&["app12.exe", "app2.exe"]));
        let listed: Vec<&str> = menu.iter().map(|(name, _)| name.as_str()).collect();
        let mut want: Vec<String> = (1..=10).map(|n| format!("app{n}.exe")).collect();
        want.push("app12.exe".to_owned());
        assert_eq!(listed, want);
        let ticked: Vec<&str> = menu
            .iter()
            .filter(|(_, tick)| *tick)
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(ticked, ["app2.exe", "app12.exe"]);
        // A name seen twice counts once.
        let menu = excluded_menu(&names(&["a.exe", "A.EXE", "b.exe"]), &[]);
        assert_eq!(menu.len(), 2, "{menu:?}");
    }

    #[test]
    fn excluded_menu_skips_self() {
        let menu = excluded_menu(
            &names(&["wingspan.exe", "game.exe", "WingSpan.EXE"]),
            &names(&["WINGSPAN.exe", "tool.exe"]),
        );
        assert_eq!(
            menu,
            [
                ("game.exe".to_owned(), false),
                ("tool.exe".to_owned(), true)
            ]
        );
    }

    #[test]
    fn toggle_excluded_adds_and_removes_ignoring_case() {
        let mut settings = Settings {
            exclude: names(&["a.exe", "Game.EXE", "b.exe", " game.exe"]),
            ..changed()
        };
        toggle_excluded(&mut settings, "game.exe");
        assert_eq!(
            settings.exclude,
            ["a.exe", "b.exe"],
            "every entry for it goes"
        );
        toggle_excluded(&mut settings, "Other App.exe");
        assert_eq!(settings.exclude, ["a.exe", "b.exe", "Other App.exe"]);
        toggle_excluded(&mut settings, "OTHER APP.EXE");
        assert_eq!(settings.exclude, ["a.exe", "b.exe"]);
        // Nothing else changes.
        assert_eq!(
            settings,
            Settings {
                exclude: names(&["a.exe", "b.exe"]),
                ..changed()
            }
        );
        let mut empty = Settings::default();
        toggle_excluded(&mut empty, "x.exe");
        assert_eq!(empty.exclude, ["x.exe"]);
    }

    #[test]
    fn push_recent_puts_it_first_once() {
        let mut recent = Vec::new();
        for exe in ["a.exe", "b.exe", "c.exe", "B.EXE"] {
            push_recent(&mut recent, exe);
        }
        assert_eq!(recent, ["B.EXE", "c.exe", "a.exe"]);
        for n in 0..20 {
            push_recent(&mut recent, &format!("app{n}.exe"));
        }
        assert_eq!(recent.len(), RECENT_MAX);
        assert_eq!(recent[0], "app19.exe");
        assert_eq!(recent[RECENT_MAX - 1], "app10.exe");
        push_recent(&mut recent, "");
        assert_eq!(recent[0], "app19.exe", "an empty name is not an app");
    }

    #[test]
    fn file_name_is_the_last_part_of_a_path() {
        assert_eq!(file_name(r"C:\Program Files\My App\app.exe"), "app.exe");
        assert_eq!(file_name("/usr/bin/tool"), "tool");
        assert_eq!(file_name("game.exe"), "game.exe");
        assert_eq!(file_name(r"C:\dir\"), "");
    }

    #[test]
    fn save_writes_a_file_load_reads_back() {
        let folder = std::env::temp_dir().join(format!("wingspan-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let path = path_under(&folder);
        assert_eq!(path, folder.join("wingspan").join("settings.ini"));

        // No file: the defaults, and nothing is created.
        let (_, settings, warnings) = Reload::start(path.clone());
        assert_eq!(settings, Settings::default());
        assert!(warnings.is_empty());
        assert!(!path.exists());

        save_to(&path, &changed()).unwrap();
        let (mut reload, settings, warnings) = Reload::start(path.clone());
        assert_eq!(settings, changed());
        assert!(warnings.is_empty());
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["settings.ini"], "no temporary file is left");
        // Unchanged: nothing to reload.
        assert_eq!(reload.poll(), None);
        // Changed: taken at the second look that finds it so, once.
        let resumed = Settings {
            enabled: true,
            ..changed()
        };
        save_to(&path, &resumed).unwrap();
        assert_eq!(reload.poll(), None);
        assert_eq!(reload.poll(), Some(resumed));
        assert_eq!(reload.poll(), None);
        fs::remove_dir_all(&folder).unwrap();
    }

    /// A fresh folder for a settings file, named after the test.
    fn scratch(test: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("wingspan-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn a_menu_save_is_not_read_back() {
        let folder = scratch("menu-save");
        let path = path_under(&folder);
        save_to(&path, &Settings::default()).unwrap();
        let (mut reload, _, _) = Reload::start(path.clone());
        reload.save(&changed()).unwrap();
        assert_eq!(reload.settings(), &changed());
        let (on_disk, _) = parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(on_disk, changed());
        // The looks that follow find the file as saved: nothing to read.
        for _ in 0..3 {
            assert_eq!(reload.poll(), None);
        }
        // A hand edit after it is read as usual.
        let edited = Settings {
            enabled: true,
            ..changed()
        };
        save_to(&path, &edited).unwrap();
        assert_eq!(reload.poll(), None);
        assert_eq!(reload.poll(), Some(edited.clone()));
        assert_eq!(reload.settings(), &edited);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_hand_edit_not_read_yet_is_taken_first() {
        let folder = scratch("pending");
        let path = path_under(&folder);
        save_to(&path, &Settings::default()).unwrap();
        let (mut reload, _, _) = Reload::start(path.clone());
        assert_eq!(reload.take_pending(), None, "nothing changed");
        save_to(&path, &changed()).unwrap();
        // Taken at once, without waiting for a second look.
        assert_eq!(reload.take_pending(), Some(changed()));
        assert_eq!(reload.settings(), &changed());
        assert_eq!(reload.take_pending(), None);
        assert_eq!(reload.poll(), None);
        assert_eq!(reload.poll(), None);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_reload_knows_whether_a_file_said_its_settings() {
        let folder = scratch("read-a-file");
        let path = path_under(&folder);
        let (reload, _, _) = Reload::start(path.clone());
        assert!(!reload.read_a_file(), "no file");
        fs::create_dir_all(&path).unwrap();
        let (reload, _, _) = Reload::start(path.clone());
        assert!(!reload.read_a_file(), "a file that cannot be read");
        fs::remove_dir(&path).unwrap();
        fs::write(&path, "").unwrap();
        let (reload, _, _) = Reload::start(path.clone());
        assert!(reload.read_a_file(), "an empty file says the defaults");
        save_to(&path, &changed()).unwrap();
        let (reload, settings, _) = Reload::start(path.clone());
        assert!(reload.read_a_file());
        assert_eq!(settings, changed());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_menu_save_recreates_a_deleted_file() {
        let folder = scratch("recreate");
        let path = path_under(&folder);
        save_to(&path, &changed()).unwrap();
        let (mut reload, _, _) = Reload::start(path.clone());
        fs::remove_dir_all(&folder).unwrap();
        // Gone: the settings in force stay.
        assert_eq!(reload.take_pending(), None);
        assert_eq!(reload.settings(), &changed());
        let mut settings = reload.settings().clone();
        settings.check_for_updates = true;
        reload.save(&settings).unwrap();
        let (on_disk, warnings) = parse(&fs::read_to_string(&path).unwrap());
        assert_eq!(on_disk, settings);
        assert!(warnings.is_empty());
        assert_eq!(reload.poll(), None);
        assert_eq!(reload.poll(), None);
        // A file that cannot be written: the change is in force all the
        // same, and the error says which file.
        fs::remove_dir_all(&folder).unwrap();
        fs::create_dir_all(&path).unwrap();
        let error = reload.save(&changed()).unwrap_err();
        assert!(error.contains("settings.ini"), "{error}");
        assert_eq!(reload.settings(), &changed());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_file_still_changing_is_not_read() {
        // The file's size stands for its stamp.
        let mut settle = Settle::new(10);
        assert!(!settle.look(10), "unchanged");
        // Different at every look: truncated, half written, written.
        for now in [0, 5, 20] {
            assert!(!settle.look(now), "{now}");
        }
        // Back to what was read before it stopped changing: nothing to read.
        assert!(!settle.look(10));
        assert!(!settle.look(10));
        // A change that is undone before the next look is never read.
        assert!(!settle.look(30));
        assert!(!settle.look(10));
        assert!(!settle.look(30));
        assert!(!settle.look(10));
    }

    #[test]
    fn a_file_that_stopped_changing_is_read_once() {
        let mut settle = Settle::new(10);
        assert!(!settle.look(20), "just changed: only remembered");
        assert!(settle.look(20), "the same at the next look: read");
        settle.done(20);
        assert!(!settle.look(20), "read already");
        assert!(!settle.look(20));
        // The next change likewise, even after a pause in between.
        assert!(!settle.look(30));
        assert!(settle.look(30));
        settle.done(30);
        assert!(!settle.look(30));
    }

    #[test]
    fn a_failed_read_is_tried_again() {
        let mut settle = Settle::new(10);
        assert!(!settle.look(20));
        assert!(settle.look(20));
        // The read failed (`done` not called): the next looks read again.
        assert!(settle.look(20));
        assert!(settle.look(20));
        settle.done(20);
        assert!(!settle.look(20));
        // At start, a file that could not be read counts as none: it is
        // read once two looks find it unchanged.
        let mut settle: Settle<Option<u64>> = Settle::new(None);
        assert!(!settle.look(None), "still no file");
        assert!(!settle.look(Some(20)));
        assert!(settle.look(Some(20)));
    }

    #[test]
    fn an_unreadable_file_is_logged_once_per_stamp() {
        let mut settle = Settle::new(10);
        assert!(!settle.look(20));
        assert!(settle.look(20));
        assert!(settle.failed(20), "the first failure is news");
        for _ in 0..3 {
            assert!(settle.look(20), "read again at every look");
            assert!(!settle.failed(20), "the same failure again is not news");
        }
        // It changes and still cannot be read: news once more.
        assert!(!settle.look(30));
        assert!(settle.look(30));
        assert!(settle.failed(30));
        assert!(settle.look(30));
        assert!(!settle.failed(30));
        // Read at last; a later failure at another stamp is news again.
        settle.done(30);
        assert!(!settle.look(40));
        assert!(settle.look(40));
        assert!(settle.failed(40));
    }

    #[test]
    fn a_file_unreadable_from_the_start_is_logged_once() {
        // A folder where the file should be: it has a stamp, but reading
        // it fails on every system.
        let folder =
            std::env::temp_dir().join(format!("wingspan-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let path = path_under(&folder);
        fs::create_dir_all(&path).unwrap();
        let (mut reload, settings, _) = Reload::start(path.clone());
        assert_eq!(settings, Settings::default());
        let at = stamp(&path);
        assert!(at.is_some());
        // The start logged the failure at this stamp: the looks that read
        // it again (and fail) do not log it again.
        for _ in 0..4 {
            assert_eq!(reload.poll(), None);
            assert!(!reload.settle.failed(at));
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
