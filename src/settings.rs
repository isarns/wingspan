//! The settings file (PRD section 6): one small text file,
//! `%APPDATA%\wingspan\settings.ini`, that the user may edit by hand
//! (the tray writes it later), and that wingspan reads again while it runs.
//!
//! The format: UTF-8 text, one `key = value` per line. `#` starts a comment
//! at the start of a line or after a space or tab (so a file name such as
//! `c#.exe` can still be listed). Blank lines are fine. Keys, and the words
//! `true`, `false`, `mac`, `slide` and `off`, ignore letter case. An unknown
//! key, a line that is not `key = value`, or a bad value is skipped with a
//! warning; a key with a bad value keeps its default.
//!
//! Parsing and rendering are pure. Reading, writing and re-reading the file
//! use only the standard library; the reload's timer is Windows glue.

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
    /// The custom-drawn Mac-style animation (`mac`). Until it exists, the
    /// switch is instant.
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
}

/// Hand edits picked up without a restart: looks at the file now and then
/// ([`Reload::poll`]) and reads it again once its size or last write time
/// changed and then stayed the same for one look (see [`Settle`]).
pub struct Reload {
    path: PathBuf,
    /// When to read the file again.
    settle: Settle<Stamp>,
    /// The content the settings in force came from.
    text: String,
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
        let reload = Reload { path, settle, text };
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
        if warnings.is_empty() {
            log!("settings reloaded: no warnings");
        } else {
            log!("settings reloaded: {}", warnings.join("; "));
        }
        log!("settings: {}", settings.describe());
        Some(settings)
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

/// Reads the settings file, logs the settings in force and the file's
/// warnings, and starts looking at the file every [`RELOAD_EVERY`].
/// `window` is a window of this thread whose procedure passes `WM_TIMER`
/// for [`RELOAD_TIMER`] on to [`on_timer`]. Returns the settings.
#[cfg(windows)]
pub fn start_reload(window: windows::Win32::Foundation::HWND) -> Settings {
    use windows::Win32::UI::WindowsAndMessaging::SetTimer;

    let (reload, settings, warnings) = Reload::start(path());
    log!("settings: {}", settings.describe());
    for warning in warnings {
        log!("settings: {warning}");
    }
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
    settings
}

/// `WM_TIMER` for [`RELOAD_TIMER`]: looks at the file and, when it changed
/// and was taken, hands the new settings to `watch`. Applying them moves
/// no window: they only change what the next decision sees.
#[cfg(windows)]
pub fn on_timer() {
    let changed = RELOAD.with_borrow_mut(|reload| reload.as_mut().and_then(Reload::poll));
    if let Some(settings) = changed {
        crate::watch::set_settings(&settings);
    }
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
