# Settings

You need none of these: wingspan works the moment it runs. When you do want to change something, it is all in the tray icon and in one small text file.

## The tray panel

Click the wingspan icon.

<img src="../media/tray-flyout.png" width="300" height="420" alt="The wingspan settings panel, with Enabled, Animation, Excluded apps, Start at login, Check for updates, then Show all windows, Settings, Docs, Check now, Open log and Quit.">

- **Enabled** pauses and resumes wingspan.
- **Animation** picks **Mac-style**, **Slide** or **Off**. See [Animation](#animation).
- **Excluded apps** shows how many apps are excluded; click it for the list.
- **Start at login** and **Check for updates** are switches.
- **Update to X.Y.Z** shows next to the version when a newer one is out.
- **Show all windows** shows every hidden window, as in [the menu](#the-tray-menu).
- **Settings** opens the [settings file](#the-settings-file), and **Docs** opens these pages in your browser.
- **Check now** looks for an update, **Open log** opens the log, and **Quit** shows every window and exits.

Changes apply at once and the panel stays open. The buttons close it. `Esc` or a click elsewhere closes it too.

By keyboard: the first key shows which part has the focus. After that, `Tab` moves between the parts, `Space` or `Enter` acts, and `←` and `→` change the animation when it has the focus. With High Contrast on, a click opens the menu instead.

## The tray menu

Right-click the icon, or pick it with the keyboard.

<img src="../media/tray-menu.png" width="448" height="250" alt="The wingspan tray menu over a dark taskbar, with Open log, Show all windows and Quit wingspan at the bottom, and its Updates submenu open: Check automatically, which is ticked, and Check now.">

| Item | What it does |
|---|---|
| `wingspan vX.Y.Z` | The version. A label only. |
| **Enabled** | Ticked: wingspan works. Unticked: paused (the icon turns grey and its tooltip says `wingspan (paused)`). |
| **Animation** ▸ **Mac-style** / **Slide** / **Off** | How a screen goes from one space to another. |
| **Excluded apps** ▸ | The apps you used most recently (up to ten) and every excluded app. Tick one to exclude it. **Edit list…** opens the settings file. |
| **Start at login** | Start wingspan when you sign in. |
| **Updates** ▸ **Check automatically** | See [Updates, privacy and security](updates.md). |
| **Updates** ▸ **Check now** | Checks at once and says what it found. |
| **Update to vX.Y.Z…** | Shown only when a newer version is out. Downloads, checks and installs it. |
| **Open log** | Opens the log in your editor. |
| **Show all windows** | Shows every hidden window and leaves one space per screen. Full-screen windows become maximized; a minimized one stays minimized. wingspan keeps running. |
| **Quit wingspan** | Shows every window, as above, and exits. |

The panel and the menu are dark when the taskbar is (Windows mode, under Settings → Personalization → Colors).

## What the icon tells you

| Icon | Means |
|---|---|
| <img src="../media/icon.svg" width="20" height="20" alt="The logo"> | wingspan works. |
| <img src="../media/icon-paused.svg" width="20" height="20" alt="The logo in grey"> | Paused. |
| <img src="../media/icon-update.svg" width="20" height="20" alt="The logo with a green dot"> | A newer version is out. |
| <img src="../media/icon-problem.svg" width="20" height="20" alt="The logo with an amber badge"> | wingspan cannot work. See [Troubleshooting](troubleshooting.md). |

If more than one applies, the amber badge shows first, then grey, then the green dot.

## Animation

- **Mac-style** (the default): the window grows until it covers the screen, while the space it came from slides away. When it leaves, the window shrinks back to its old place while that space slides back in. Switching by key, picking a hidden window, `Win+↓` and closing a full-screen window use the slide.
- **Slide:** the old space slides out and the new one slides in, only on the screen that switches.
- **Off:** the switch is instant.

Both need **Animation effects** turned on under Settings → Accessibility → Visual effects. With it off, every switch is instant, and a hidden title bar shows and hides at once. A switch is also instant when the slide's picture is not ready within a second.

The grow of **Mac-style** needs one more Windows setting: **Animate windows when minimizing and maximizing** in Performance Options (press `Win+R` and run `SystemPropertiesPerformance`). With that off, going full screen is instant.

## The settings file

`%APPDATA%\wingspan\settings.ini`. The tray writes it, and you can edit it by hand. wingspan reads it again within about 4 seconds of your last save. No restart needed.

```ini
# wingspan settings. You may edit this file by hand.
# Changes apply within a few seconds.
enabled = true
animation = mac
start_at_login = false
check_for_updates = true
exclude =
```

| Key | Values | Default | Meaning |
|---|---|---|---|
| `enabled` | `true`, `false` | `true` | `false` pauses wingspan. |
| `animation` | `mac`, `slide`, `off` | `mac` | See [Animation](#animation). |
| `start_at_login` | `true`, `false` | `false` | Start when you sign in. Changing it here turns it on or off, as the menu does. |
| `check_for_updates` | `true`, `false` | `true` | Look for a newer version 30 seconds after start and then once a day. |
| `exclude` | program file names, separated by commas | empty | Windows of these programs never go full screen and are never filled, for example `exclude = game.exe, obs64.exe`. Letter case does not matter. |

The small print:

- One `key = value` per line. Keys, and the words `true`, `false`, `off`, `mac` and `slide`, ignore letter case.
- `#` starts a comment at the start of a line or after a space or tab, so `exclude = c#.exe` lists `c#.exe`.
- A line wingspan cannot read is skipped, and a key with a bad value keeps its default. The log says which line.
- Start at login follows the file only when a line wingspan can read says `start_at_login = true` or `false`. A missing or bad value, or a file with text that is not UTF-8 or UTF-16, leaves start at login as it is. The file may be UTF-8 or UTF-16 (as Notepad saves either).
- With no settings file, wingspan uses the defaults and asks the first-run question.
