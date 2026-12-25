<div align="center">

<img src="assets/icon.svg" width="96" height="96" alt="">

# wingspan

**The Mac's green button, for Windows 11.**

Maximize a window and it goes full screen on a space of its own. Press again and it comes back.

[![Release](https://img.shields.io/github/v/release/isarns/wingspan?include_prereleases&label=release&color=0F6CBD)](https://github.com/isarns/wingspan/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/isarns/wingspan/ci.yml?branch=main&label=CI)](https://github.com/isarns/wingspan/actions/workflows/ci.yml)
[![Windows 11 24H2 or later](https://img.shields.io/badge/Windows%2011-24H2%20or%20later-0F6CBD)](site/docs/install.md#what-you-need)
[![MIT license](https://img.shields.io/badge/license-MIT-0F6CBD)](LICENSE)

[Website](https://isarns.github.io/wingspan/) •
[Install](#install) •
[Shortcuts](#shortcuts) •
[Docs](site/docs/README.md) •
[FAQ](#faq)

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="site/media/demo-still.png">
  <img src="docs/media/demo.webp" width="800" alt="Notepad is maximized and goes to a space of its own. Then it is back at its old size, next to File Explorer.">
</picture>

</div>

On a Mac, the green button gives a window its own space. On Windows, maximize just covers everything else. wingspan brings the Mac's way to the button you already press: no new hotkey, no setup.

## Features

- **Full screen on its own space.** The window grows into a new space, right next to the one you were on. Leave or close it and you are back where you were.
- **Spaces for each screen.** Switch one screen, and the others stay as they are.
- **Mission Control.** The open windows on every screen at once, with the spaces along the top. Drag a window to another space, or to a new one.
- **The taskbar gets out of the way.** It hides in full screen and comes back when you rest the pointer on the bottom edge. Standard Windows title bars hide too; apps that draw their own (Chrome, Edge, VS Code, File Explorer, Notepad) keep theirs, as Chrome and VS Code do on a Mac.
- **Fill.** Double-click the title bar and the window fills the screen without leaving its space.
- **Videos and F11 too.** Whatever goes full screen by itself gets a space, and gives it back when it ends.
- **No window gets lost.** Quit, crash or an Explorer restart: every hidden window is shown again.
- **Small and quiet.** One 1.9 MB exe. No installer, no administrator rights, no telemetry.

### Mission Control

`Win+Tab` or a swipe up. Click a window to go to it, or drag it to another space.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="site/media/mission-control.webp">
  <img src="docs/media/mission-control.webp" width="800" alt="Mission Control opens and shows File Explorer and Notepad side by side. A click on File Explorer goes to it.">
</picture>

### Each screen on its own

Full screen on the right, and the left one did not move.

<img src="site/media/two-screens.webp" width="800" alt="Two screens. The left one shows the desktop with File Explorer and the taskbar, the right one shows Notepad in full screen.">

### The taskbar when you want it

Rest the pointer on the bottom edge and it is there.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="site/media/taskbar.webp">
  <img src="docs/media/taskbar.webp" width="720" alt="Notepad in full screen. The pointer rests on the bottom edge and the taskbar comes up.">
</picture>

## How it compares

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="site/media/macos-vs-wingspan-poster.png">
  <img src="docs/media/macos-vs-wingspan.webp" width="800" alt="An illustrated side-by-side schematic. On the left, macOS: the green button sends Code to a full-screen Space of its own, Ctrl and arrow switches back, and Mission Control shows the spaces. On the right, Windows 11 with wingspan does the same with the maximize button, Win+Ctrl and arrow, and Win+Tab.">
</picture>

macOS on the left, Windows 11 with wingspan on the right: the green button and the maximize button, switching spaces, and Mission Control. An illustrated schematic of the workflow, not a screen recording.

| | Full screen on its own space | Switches each screen alone | Overview | Runs on |
|---|---|---|---|---|
| **Windows 11 by itself** | No: maximize stays on the same desktop | No, all screens together | Task View | |
| [**MaximizeToVirtualDesktop**](https://github.com/shanselman/MaximizeToVirtualDesktop) (OSS, MIT) | A hotkey, or `Shift` and a click on maximize | No, it uses Windows' desktops | Task View | Any Windows 11 |
| [**IndepenDesk**](https://github.com/harungecit/IndepenDesk) (OSS, MIT) / [**ScreenSpaces**](https://futurecode.com.tr/en/urunler/screenspaces-multi-monitor/) (closed source) | No (workspace switching only) | Yes | Their own | Windows 10 and 11 |
| **wingspan** (OSS, MIT) | The plain maximize button | Yes | Mission Control | Windows 11 24H2 or later |

From each project's own page, December 2026. Something wrong or out of date? [Open an issue](https://github.com/isarns/wingspan/issues/new/choose).

## Install

> [!WARNING]
> **Do you use Windows' virtual desktops?** wingspan replaces them with its own spaces. If you have more than one when it starts, it asks before it touches them. **Continue** keeps every window open but removes the extra desktops and their names, and they do not come back when you quit. **Quit** changes nothing. [More](site/docs/install.md#if-you-use-windows-virtual-desktops)

1. Download `wingspan.exe` from the [latest release](https://github.com/isarns/wingspan/releases/latest). You need Windows 11 24H2 or later.
2. Double-click it.
3. Maximize a window.

> [!NOTE]
> The exe has no Windows code-signing certificate, so SmartScreen may say **Windows protected your PC**. Click **More info**, then **Run anyway**. With Smart App Control on, Windows blocks it. [What you may see](site/docs/install.md#what-windows-says-the-first-time).

### Check where the file came from

The [release workflow](.github/workflows/release.yml) builds every release on GitHub from a commit on `main` and signs it with the project's key. Releases made since the repository went public also carry a build attestation. With the [GitHub CLI](https://cli.github.com), logged in:

```sh
gh attestation verify wingspan.exe --repo isarns/wingspan --signer-workflow isarns/wingspan/.github/workflows/release.yml
```

It passes only for a file that workflow built. It does not silence SmartScreen, which goes by Windows certificates. The pre-releases up to `v0.1.0-rc.9` have no attestation; check those by [signature](site/docs/updates.md#check-a-download-yourself).

## Shortcuts

| On a Mac | On Windows with wingspan |
|---|---|
| The green button | The maximize button, or <kbd>Win</kbd>+<kbd>↑</kbd> |
| The green button again | The maximize button again, or <kbd>Win</kbd>+<kbd>↓</kbd> |
| Double-click the title bar | The same |
| <kbd>Ctrl</kbd>+<kbd>←</kbd> <kbd>→</kbd> | <kbd>Win</kbd>+<kbd>Ctrl</kbd>+<kbd>←</kbd> <kbd>→</kbd> |
| Mission Control, <kbd>Ctrl</kbd>+<kbd>↑</kbd> | <kbd>Win</kbd>+<kbd>Ctrl</kbd>+<kbd>↑</kbd>, or <kbd>Win</kbd>+<kbd>Tab</kbd> |
| App Exposé, <kbd>Ctrl</kbd>+<kbd>↓</kbd> | <kbd>Win</kbd>+<kbd>Ctrl</kbd>+<kbd>↓</kbd> |
| Swipe with three or four fingers | The same, after [one Windows setting](site/docs/mac-setup.md#touchpad-swipes) |

[All shortcuts](site/docs/shortcuts.md)

## Settings

You need none, but they are there: click the tray icon to pause wingspan, pick the animation, exclude an app, or start it when you sign in.

<img src="site/media/tray-flyout.png" width="300" height="420" alt="The wingspan settings panel, with Enabled, Animation, Excluded apps, Start at login and Check for updates.">

Everything is also in one small text file. See [Settings](site/docs/settings.md).

## Known limits

- **A Windows update can break it,** a few times a year, until a wingspan update follows. Your windows stay as they are.
- **Animations need Windows' own.** **Slide** and **Mac-style** work only with **Animation effects** on (Settings → Accessibility → Visual effects).
- **Programs running as administrator are left alone.** They never go full screen, and while one is in front `Win+Ctrl+←/→` does not reach wingspan.
- **When Explorer restarts, the spaces start over:** every window is shown, with one space per screen.
- **`taskkill /f /im wingspan.exe` also ends the keeper,** the process that shows hidden windows after a crash. Start wingspan again to get them back.

[All known limits](site/docs/limits.md)

## FAQ

<details>
<summary><b>Is it safe to run?</b></summary>

SmartScreen warns because the file has no code-signing certificate, not because it found something in it. Every release is signed with the project's own key, and you can [check your download](site/docs/updates.md#check-a-download-yourself) or [build it yourself](CONTRIBUTING.md).
</details>

<details>
<summary><b>How do I maximize without a new space?</b></summary>

Double-click the title bar, or drag the window to the top of the screen. It fills the screen and stays where it is.
</details>

<details>
<summary><b>Can I keep it away from one app?</b></summary>

Yes. Click the tray icon, then **Excluded apps**, and tick the app.
</details>

<details>
<summary><b>Does it send any data?</b></summary>

No telemetry. Once a day it asks GitHub whether a newer version is out, and you can turn that off. [What it contacts](site/docs/updates.md#what-it-contacts).
</details>

<details>
<summary><b>Will a Windows update break it?</b></summary>

Sometimes. wingspan uses a part of Windows that Microsoft does not document and changes a few times a year. It then goes idle, your windows stay as they are, and a wingspan update brings it back. [Known limits](site/docs/limits.md).
</details>

<details>
<summary><b>How is it different from MaximizeToVirtualDesktop?</b></summary>

[MaximizeToVirtualDesktop](https://github.com/shanselman/MaximizeToVirtualDesktop) has the same idea and works on every version of Windows 11. It is triggered by a hotkey or `Shift` and a click, and uses Windows' virtual desktops, which switch all screens together. wingspan works from the plain maximize button, switches each screen on its own, and adds Fill and Mission Control.
</details>

[All questions](site/docs/faq.md) • [Troubleshooting](site/docs/troubleshooting.md)

## Contributing

Bug reports and pull requests are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says how to build wingspan and run its tests. If it saves you a click a day, a star helps others find it.

## Credits

- [`winvd` / VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor) by Jari Pennanen: wingspan turns old Windows desktops into spaces through it.
- [MaximizeToVirtualDesktop](https://github.com/shanselman/MaximizeToVirtualDesktop): the same green-button idea, in C#.
- [MScholtes/VirtualDesktop](https://github.com/MScholtes/VirtualDesktop): a command-line tool for Windows' virtual desktops.

## License

[MIT](LICENSE). wingspan is an independent project, not made or endorsed by Apple or Microsoft.
