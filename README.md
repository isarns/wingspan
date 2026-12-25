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
- **Nothing in the way.** The taskbar and the title bar hide in full screen, and come back when you rest the pointer at the edge.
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

## Install

1. Download `wingspan.exe` from the [latest release](https://github.com/isarns/wingspan/releases/latest). You need Windows 11 24H2 or later.
2. Double-click it.
3. Maximize a window.

> [!NOTE]
> The exe has no Windows code-signing certificate, so SmartScreen may say **Windows protected your PC**. Click **More info**, then **Run anyway**. With Smart App Control on, Windows blocks it. [What you may see, and how to check the file](site/docs/install.md#what-windows-says-the-first-time).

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

<img src="site/media/tray-flyout.png" width="300" height="388" alt="The wingspan settings panel, with On, Animation, Excluded apps, Start at login and Check for updates.">

Everything is also in one small text file. See [Settings](site/docs/settings.md).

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
