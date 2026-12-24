//! The settings file (PRD section 6); `#` comments only at line start or after blanks (`c#.exe`).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::log;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Rule 1 fires; `false` is paused.
    pub enabled: bool,
    pub animation: Animation,
    pub start_at_login: bool,
    pub check_for_updates: bool,
    /// Exe file names whose windows never go full screen and are never filled.
    pub exclude: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Animation {
    /// Custom-drawn: enters grow over the sliding desktop, leaves slide it back; other switches slide.
    Mac,
    /// wingspan's per-screen slide (`slide`).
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
    /// Ignores letter case and spaces around the names (see [`same_name`]).
    pub fn is_excluded(&self, exe_file_name: &str) -> bool {
        !exe_file_name.trim().is_empty()
            && self
                .exclude
                .iter()
                .any(|entry| same_name(entry, exe_file_name))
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

/// Ignoring spaces around them and the case of any letter, as `autostart::same_path` does.
pub fn same_name(a: &str, b: &str) -> bool {
    let lower = |name: &str| {
        name.trim()
            .chars()
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    lower(a) == lower(b)
}

/// wingspan's own exe: never offered for exclusion.
pub const OWN_EXE: &str = "wingspan.exe";

/// How many recently seen apps the tray's `Excluded apps` menu lists.
pub const RECENT_MAX: usize = 10;

/// Recent apps up to [`RECENT_MAX`], then excluded ones not among them (so each can be unticked).
pub fn excluded_menu(recent: &[String], excluded: &[String]) -> Vec<(String, bool)> {
    let mut menu: Vec<(String, bool)> = Vec::new();
    let add = |name: &str, menu: &mut Vec<(String, bool)>| {
        let name = name.trim();
        if name.is_empty()
            || same_name(name, OWN_EXE)
            || menu.iter().any(|(listed, _)| same_name(listed, name))
        {
            return;
        }
        let ticked = excluded.iter().any(|entry| same_name(entry, name));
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

/// Removes every entry naming `exe` (ignoring case), or adds it at the end if none did.
pub fn toggle_excluded(settings: &mut Settings, exe: &str) {
    let exe = exe.trim();
    let before = settings.exclude.len();
    settings.exclude.retain(|entry| !same_name(entry, exe));
    if settings.exclude.len() == before && !exe.is_empty() {
        settings.exclude.push(exe.to_owned());
    }
}

/// Most recent first, each name once ignoring case, at most [`RECENT_MAX`].
pub fn push_recent(recent: &mut Vec<String>, exe: &str) {
    if exe.is_empty() {
        return;
    }
    recent.retain(|seen| !same_name(seen, exe));
    recent.insert(0, exe.to_owned());
    recent.truncate(RECENT_MAX);
}

/// The last part of a path: `C:\Games\game.exe` → `game.exe`.
pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The settings, and one human-readable warning per skipped line.
pub fn parse(text: &str) -> (Settings, Vec<String>) {
    let (settings, warnings, _) = parse_said(text);
    (settings, warnings)
}

/// As [`parse`], and whether a line wingspan could read set `start_at_login` (not its default).
pub fn parse_said(text: &str) -> (Settings, Vec<String>, bool) {
    let mut settings = Settings::default();
    let mut warnings = Vec::new();
    let mut said = false;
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
                Some(on) => {
                    settings.start_at_login = on;
                    said = true;
                }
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
    (settings, warnings, said)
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

/// Round-trips via [`parse`] for exclusion entries as it makes them (trimmed, no comma, no ` #`).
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

/// Refuses empty after non-empty text: an editor that truncates then writes can be caught midway.
pub fn accept_reload(previous_text: &str, new_text: &str) -> bool {
    let blank = |text: &str| text.trim_start_matches('\u{FEFF}').trim().is_empty();
    !blank(new_text) || blank(previous_text)
}

/// Windows always sets `APPDATA` for a signed-in user; without it, the temp folder stands in.
pub fn path() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    path_under(&appdata)
}

pub fn path_under(appdata: &Path) -> PathBuf {
    appdata.join("wingspan").join("settings.ini")
}

/// Read quietly (the reload logs the warnings); `None` unless it counts (see [`login_ignored`]).
pub fn file_start_at_login() -> Option<bool> {
    let (text, clean) = decode(&fs::read(path()).ok()?);
    let (settings, _, said) = parse_said(&text);
    login_ignored(clean, said)
        .is_none()
        .then_some(settings.start_at_login)
}

/// Why the file's `start_at_login` is not followed, if it is not: unclean text, or no good line.
pub fn login_ignored(clean: bool, said: bool) -> Option<&'static str> {
    if !clean {
        Some("the settings file is not clean UTF-8 or UTF-16 text")
    } else if !said {
        Some("the settings file does not say on or off in a line wingspan can read")
    } else {
        None
    }
}

/// Writes a temporary file and renames it over, so no reader ever sees half of it.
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
    // On disk before the rename: power lost after it must not leave an empty file behind.
    fs::File::create(&temp)
        .and_then(|mut file| {
            file.write_all(render(settings).as_bytes())?;
            file.sync_all()
        })
        .map_err(|e| {
            let _ = fs::remove_file(&temp);
            format!("save settings: write {}: {e}", temp.display())
        })?;
    fs::rename(&temp, path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("save settings: replace {}: {e}", path.display())
    })
}

/// UTF-8, or UTF-16 after its byte order mark; unclean (false) if a byte was replaced, or a NUL.
pub fn decode(bytes: &[u8]) -> (String, bool) {
    let (text, whole) = match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_owned(), true),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
        },
    };
    let clean = whole && !text.contains('\0');
    (text, clean)
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> (String, bool) {
    let (pairs, odd) = bytes.as_chunks::<2>();
    let mut whole = odd.is_empty();
    let text = char::decode_utf16(pairs.iter().map(|&pair| unit(pair)))
        .map(|c| {
            c.unwrap_or_else(|_| {
                whole = false;
                char::REPLACEMENT_CHARACTER
            })
        })
        .collect();
    (text, whole)
}

/// Empty (and clean) when there is no file; replaced bytes spoil only their own line.
fn read_text(path: &Path) -> io::Result<(String, bool)> {
    match fs::read(path) {
        Ok(bytes) => Ok(decode(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((String::new(), true)),
        Err(e) => Err(e),
    }
}

/// Size and last write time; `None` while there is no file.
type Stamp = Option<(u64, SystemTime)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

pub const RELOAD_EVERY: Duration = Duration::from_secs(2);

/// Reads once a changed stamp holds for one more look, so a half-written file is never read.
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
    fn new(read: S) -> Self {
        Settle {
            read,
            seen: None,
            failed: None,
        }
    }

    /// Whether to read the file found at `now`.
    fn look(&mut self, now: S) -> bool {
        if now == self.read {
            self.seen = None;
            return false;
        }
        let stopped = self.seen == Some(now);
        self.seen = Some(now);
        stopped
    }

    /// Not called when the read failed, so the next look at the same stamp reads it again.
    fn done(&mut self, stamp: S) {
        *self = Settle::new(stamp);
    }

    /// Whether the failure is news for the log: only the first at a stamp.
    fn failed(&mut self, stamp: S) -> bool {
        let news = self.failed != Some(stamp);
        self.failed = Some(stamp);
        news
    }

    /// The next look that finds `now` reads it, without waiting for another.
    fn hurry(&mut self, now: S) {
        if now != self.read {
            self.seen = Some(now);
        }
    }
}

/// Hand edits picked up without a restart (see [`Settle`]).
pub struct Reload {
    path: PathBuf,
    settle: Settle<Stamp>,
    /// The content the settings in force came from, or that wingspan last wrote.
    text: String,
    /// See [`Reload::ignored`].
    ignored: Option<&'static str>,
    settings: Settings,
}

impl Reload {
    /// An unreadable file gives the defaults, logged and retried at the next looks.
    pub fn start(path: PathBuf) -> (Reload, Settings, Vec<String>) {
        // The stamp comes first, so a change made during the read is seen at the next look.
        let stamp = stamp(&path);
        let (settle, (text, clean)) = match read_text(&path) {
            Ok(read) => (Settle::new(stamp), read),
            Err(e) => {
                log!(
                    "settings: cannot read {}: {e}; using the defaults until it can be read",
                    path.display()
                );
                // As if there were no file: it is read once two looks find it unchanged.
                let mut settle = Settle::new(None);
                settle.failed(stamp);
                (settle, (String::new(), true))
            }
        };
        let (settings, warnings, said) = parse_said(&text);
        let reload = Reload {
            path,
            settle,
            text,
            ignored: login_ignored(clean, said),
            settings: settings.clone(),
        };
        (reload, settings, warnings)
    }

    /// An empty or gone file (an editor saving) keeps the settings until its next change.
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
        let (text, clean) = match read_text(&self.path) {
            Ok(read) => read,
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
        let (settings, warnings, said) = parse_said(&text);
        self.text = text;
        self.ignored = login_ignored(clean, said);
        self.settings = settings.clone();
        if warnings.is_empty() {
            log!("settings reloaded: no warnings");
        } else {
            log!("settings reloaded: {}", warnings.join("; "));
        }
        log!("settings: {}", settings.describe());
        Some(settings)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Not when there was none or it could not be read (its defaults then came from no file).
    pub fn read_a_file(&self) -> bool {
        self.settle.read.is_some()
    }

    /// Why the file in force does not drive start at login (see [`login_ignored`]).
    pub fn ignored(&self) -> Option<&'static str> {
        self.ignored
    }

    /// A hand edit not yet taken, read now so a change made in wingspan goes on top of it.
    pub fn take_pending(&mut self) -> Option<Settings> {
        self.settle.hurry(stamp(&self.path));
        self.poll()
    }

    /// In force even if writing fails, until the file changes or another save; remakes a gone file.
    pub fn save(&mut self, settings: &Settings) -> Result<(), String> {
        self.settings = settings.clone();
        save_to(&self.path, settings)?;
        self.text = render(settings);
        self.ignored = None;
        self.settle.done(stamp(&self.path));
        Ok(())
    }
}

/// Timer ids share wingspan's window: `watch` has 1, 3 and 5, the tray 4, the updater 6.
pub const RELOAD_TIMER: usize = 2;

#[cfg(windows)]
thread_local! {
    static RELOAD: std::cell::RefCell<Option<Reload>> = const { std::cell::RefCell::new(None) };
}

/// Every settings read from the file comes here, so a hand edit of `start_at_login` moves `Run`.
#[cfg(windows)]
fn apply_from_file(settings: &Settings, ignored: Option<&str>) {
    crate::watch::set_settings(settings);
    match ignored {
        None => crate::autostart::follow_file(settings.start_at_login),
        Some(why) => log!("start at login: {why}; left as it is"),
    }
}

/// `window`'s procedure must pass `WM_TIMER` for [`RELOAD_TIMER`] on to [`on_timer`].
#[cfg(windows)]
pub fn start_reload(window: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::SetTimer;

    let (reload, settings, warnings) = Reload::start(path());
    log!("settings: {}", settings.describe());
    for warning in warnings {
        log!("settings: {warning}");
    }
    let (from_file, ignored) = (reload.read_a_file(), reload.ignored());
    RELOAD.set(Some(reload));
    let ms = RELOAD_EVERY.as_millis() as u32;
    // SAFETY: a window of this thread; no callback, so `WM_TIMER` arrives through its message loop.
    if unsafe { SetTimer(window, RELOAD_TIMER, ms, None) } == 0 {
        log!(
            "settings: no reload timer: {}; hand edits apply at the next start",
            windows::core::Error::from_win32()
        );
    }
    if from_file {
        apply_from_file(&settings, ignored);
    } else {
        crate::watch::set_settings(&settings);
    }
}

#[cfg(windows)]
pub fn on_timer() {
    let changed = RELOAD.with_borrow_mut(|reload| {
        let reload = reload.as_mut()?;
        reload.poll().map(|settings| (settings, reload.ignored()))
    });
    if let Some((settings, ignored)) = changed {
        apply_from_file(&settings, ignored);
    }
}

/// A timerless reload before [`start_reload`]; the caller applies `made` once the borrow ends.
#[cfg(windows)]
fn with_reload<T>(
    with: impl FnOnce(&mut Reload) -> T,
) -> (T, Option<(Settings, Option<&'static str>)>) {
    RELOAD.with_borrow_mut(|slot| {
        let mut made = None;
        let reload = slot.get_or_insert_with(|| {
            let (reload, settings, _) = Reload::start(path());
            if reload.read_a_file() {
                made = Some((settings, reload.ignored()));
            }
            reload
        });
        (with(reload), made)
    })
}

#[cfg(windows)]
pub fn in_force() -> Settings {
    let (settings, made) = with_reload(|reload| reload.settings().clone());
    if let Some((made, ignored)) = made {
        apply_from_file(&made, ignored);
    }
    settings
}

/// Takes a pending hand edit first (see [`Reload::take_pending`]), then applies and saves `change`.
#[cfg(windows)]
pub fn change(change: impl FnOnce(&mut Settings)) {
    let ((settings, edited, ignored), made) = with_reload(|reload| {
        let edited = reload.take_pending().is_some();
        let mut settings = reload.settings().clone();
        let ignored = reload.ignored();
        if ignored.is_some() {
            // The file did not say: it is written again with start at login as it is.
            settings.start_at_login = crate::autostart::is_enabled();
        }
        change(&mut settings);
        (settings, edited, ignored)
    });
    if edited || made.is_some() {
        apply_from_file(&settings, ignored);
    } else {
        crate::watch::set_settings(&settings);
    }
    match with_reload(|reload| reload.save(&settings)).0 {
        Ok(()) => log!("settings saved: {}", settings.describe()),
        Err(e) => {
            log!("settings not saved: {e}; the change applies until wingspan quits");
            crate::tray::notify(
                "Could not save the settings file, so this change lasts only until wingspan quits.",
            );
        }
    }
}

/// For `Edit list…`: written first, with the settings in force, if there is none.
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
        // Any letter, as Windows matches file names.
        let (settings, _) = parse("exclude = ärger.exe, ΣΟΦΙΑ.EXE\n");
        for name in ["Ärger.exe", "ÄRGER.EXE", "σοφια.exe"] {
            assert!(settings.is_excluded(name), "{name:?}");
        }
        assert!(!settings.is_excluded("arger.exe"));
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
        // One excluded app seen recently (other case), two not, one of them listed twice.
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
        toggle_excluded(&mut empty, "Ärger.exe");
        toggle_excluded(&mut empty, "ÄRGER.EXE");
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
        push_recent(&mut recent, "Ärger.exe");
        push_recent(&mut recent, "ärger.EXE");
        assert_eq!(recent[..2], ["ärger.EXE", "app19.exe"]);
    }

    #[test]
    fn same_name_ignores_any_letter_case() {
        assert!(same_name("Ärger.exe", " ärger.EXE "));
        assert!(same_name("WINGSPAN.exe", OWN_EXE));
        assert!(!same_name("ärger.exe", "arger.exe"));
        let menu = excluded_menu(&names(&["Ärger.exe", "ärger.exe"]), &names(&["ÄRGER.EXE"]));
        assert_eq!(menu, [("Ärger.exe".to_owned(), true)]);
    }

    fn utf16(text: &str, mark: [u8; 2], unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        mark.into_iter()
            .chain(text.encode_utf16().flat_map(unit))
            .collect()
    }

    #[test]
    fn utf16_after_its_byte_order_mark_is_read() {
        let text = render(&changed());
        for bytes in [
            utf16(&text, [0xFF, 0xFE], u16::to_le_bytes),
            utf16(&text, [0xFE, 0xFF], u16::to_be_bytes),
            text.as_bytes().to_vec(),
            [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(),
        ] {
            let (decoded, clean) = decode(&bytes);
            assert!(clean, "{bytes:?}");
            assert_eq!(parse(&decoded), (changed(), Vec::new()), "{bytes:?}");
        }
        assert_eq!(decode(&[]), (String::new(), true));
        assert_eq!(decode(&[0xFF, 0xFE]), (String::new(), true));
    }

    #[test]
    fn text_that_does_not_decode_is_unclean() {
        let line = "start_at_login = true\n";
        // UTF-16 without its mark: NULs.
        let no_mark: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        // A byte in another code page: its line is spoilt, the others still read.
        let (text, clean) = decode(b"exclude = \xC4rger.exe\nstart_at_login = true\n");
        assert!(!clean);
        assert!(parse(&text).0.start_at_login);
        for bytes in [
            no_mark,
            b"enabled = true\0\n".to_vec(),
            // An odd UTF-16 length, then a lone surrogate.
            vec![0xFF, 0xFE, b'a', 0, b'b'],
            vec![0xFF, 0xFE, 0x00, 0xD8],
        ] {
            assert!(!decode(&bytes).1, "{bytes:?}");
        }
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
    fn only_a_readable_line_says_start_at_login() {
        let said = |text: &str| parse_said(text).2;
        assert!(said("start_at_login = false\n"));
        assert!(
            said("start_at_login = TRUE\nanimation = fade\n"),
            "another bad line"
        );
        assert!(
            said("start_at_login = yes\nstart_at_login = true\n"),
            "a later good line"
        );
        for text in [
            "",
            "\u{FEFF}",
            "enabled = true\nexclude = a.exe\n",
            "start_at_login = yes\n",
            "start_at_login = tr\u{FFFD}ue\n",
            "start_at_login\n",
            "# start_at_login = true\n",
            "\0s\0t\0a\0r\0t\0_\0a\0t\0_\0l\0o\0g\0i\0n\0 \0=\0 \0t\0r\0u\0e\0",
        ] {
            assert!(!said(text), "{text:?}");
            assert!(!parse(text).0.start_at_login, "{text:?}");
        }
    }

    #[test]
    fn the_log_names_why_start_at_login_is_left() {
        assert_eq!(login_ignored(true, true), None);
        for said in [true, false] {
            assert_eq!(
                login_ignored(false, said),
                Some("the settings file is not clean UTF-8 or UTF-16 text"),
                "a good line in unclean text is still left"
            );
        }
        assert_eq!(
            login_ignored(true, false),
            Some("the settings file does not say on or off in a line wingspan can read")
        );
    }

    #[test]
    fn a_reload_knows_whether_its_text_says_start_at_login() {
        let folder = scratch("says");
        let path = path_under(&folder);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let line = "start_at_login = true\n";
        let (reload, _, _) = Reload::start(path.clone());
        assert!(reload.ignored().is_some(), "no file");
        fs::write(&path, "").unwrap();
        let (reload, _, _) = Reload::start(path.clone());
        assert_eq!(
            reload.ignored(),
            login_ignored(true, false),
            "an empty file"
        );
        assert!(reload.read_a_file());
        fs::write(
            &path,
            line.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>(),
        )
        .unwrap();
        let (mut reload, settings, _) = Reload::start(path.clone());
        assert!(reload.read_a_file());
        assert_eq!(
            reload.ignored(),
            login_ignored(false, false),
            "UTF-16 without its mark"
        );
        assert!(!settings.start_at_login);
        reload.save(&changed()).unwrap();
        assert_eq!(reload.ignored(), None, "wingspan's own text");
        fs::write(&path, utf16(line, [0xFF, 0xFE], u16::to_le_bytes)).unwrap();
        reload.take_pending().unwrap();
        assert_eq!(reload.ignored(), None);
        assert!(reload.settings().start_at_login);
        fs::write(&path, b"start_at_login = false\nenabled = true\xFF\n").unwrap();
        reload.take_pending().unwrap();
        assert_eq!(
            reload.ignored(),
            login_ignored(false, true),
            "a replaced byte anywhere"
        );
        fs::write(&path, "enabled = false\nstart_at_login = yes\n").unwrap();
        reload.take_pending().unwrap();
        assert_eq!(reload.ignored(), login_ignored(true, false), "a bad value");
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
        // Unwritable: the change is in force all the same, and the error names the file.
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
        // At start, an unreadable file counts as none: read once two looks find it unchanged.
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
        // A folder where the file should be: it has a stamp, but reading it fails everywhere.
        let folder =
            std::env::temp_dir().join(format!("wingspan-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let path = path_under(&folder);
        fs::create_dir_all(&path).unwrap();
        let (mut reload, settings, _) = Reload::start(path.clone());
        assert_eq!(settings, Settings::default());
        let at = stamp(&path);
        assert!(at.is_some());
        // The start logged the failure at this stamp: the looks that fail again stay quiet.
        for _ in 0..4 {
            assert_eq!(reload.poll(), None);
            assert!(!reload.settle.failed(at));
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
