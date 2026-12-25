# FAQ

## What does wingspan do?

It makes the maximize button on Windows 11 work like the green button on a Mac: the window goes full screen on a space of its own, right next to the one you were on. Press the button again and it comes back. It also gives each screen its own spaces, and replaces Task View with Mission Control.

## Is it free?

Yes. It is open source under the [MIT license](https://github.com/isarns/wingspan/blob/main/LICENSE).

## Which versions of Windows does it work on?

Windows 11 24H2 (build 26100.2605) or later. It does not work on Windows 10 or on older versions of Windows 11.

## Does it work on ARM64 Windows?

There is no ARM64 build: releases hold one x64 exe, which Windows 11 on ARM runs through its x64 emulation. The end-to-end tests run that way, in an ARM64 Windows 11 virtual machine (UTM) on an Apple Silicon Mac. Parallels and Snapdragon PCs have not been tested. If you try one, [say how it went](https://github.com/isarns/wingspan/issues/new/choose).

## Windows says "Windows protected your PC". Is it safe?

That message means the exe is not code-signed with a certificate Windows knows, not that something was found in it. Click **More info**, then **Run anyway**. Every release is signed with the project's own key, and you can [check your download](updates.md#check-a-download-yourself) or [build it yourself](https://github.com/isarns/wingspan/blob/main/CONTRIBUTING.md).

## Why won't it run with Smart App Control on?

Smart App Control blocks programs without a code-signing certificate and offers no way to allow one. See [Install](install.md#what-windows-says-the-first-time).

## Does it need administrator rights?

No. It also leaves the windows of programs that run as administrator alone.

## Does it read my keyboard and mouse?

It has to see them, to answer `Win+Ctrl+←/→` and a double-click on a title bar. It uses two Windows hooks for that, `WH_KEYBOARD_LL` and `WH_MOUSE_LL`. Windows passes every key and every mouse event through such hooks, so here is what wingspan does with them:

- **Keyboard:** it compares each key with its [short list of shortcuts](shortcuts.md) and keeps in memory which keys are down. It takes only its own shortcuts, and, while Mission Control or App Exposé is open, the keys meant for that. Every other key goes on to your app.
- **Mouse:** it notes where the pointer is and the last click, asks a window whether a double-click was on its title bar, and watches the top edge for a hidden title bar. It never holds back a click or a move.
- **Neither is stored or sent.** The keys you type are never written to the log or a file. The log does say when one of wingspan's shortcuts ran, and where it put a window. The only network requests are for [updates](updates.md#what-it-contacts).

The code is in [`src/keys.rs`](https://github.com/isarns/wingspan/blob/main/src/keys.rs) and [`src/fill.rs`](https://github.com/isarns/wingspan/blob/main/src/fill.rs).

## What if Microsoft Defender flags it?

An unsigned exe that watches the keyboard can look suspicious to an antivirus, even when nothing is wrong. Don't turn Defender off. Instead:

1. [Check your download](updates.md#check-a-download-yourself). If the check fails, delete the file.
2. If it passes, send the file to Microsoft as [incorrectly detected](https://www.microsoft.com/en-us/wdsi/filesubmission), and [open an issue](https://github.com/isarns/wingspan/issues/new/choose) with the name Defender gave it.

## Does it send any data?

No telemetry. Once a day it asks GitHub whether a newer version is out, and you can turn that off. See [what it contacts](updates.md#what-it-contacts).

## Can I lose a window?

No window is closed when it is hidden, and there are several ways back. **Quit** shows every window. If wingspan crashes, a second small process shows them. **Show all windows** in the tray panel or menu does it at any time. See [Your windows are never lost](spaces.md#your-windows-are-never-lost).

## Why are there two wingspan.exe in Task Manager?

The second one is the keeper. It waits, and if wingspan crashes it shows your hidden windows.

## How do I maximize a window without a new space?

Double-click its title bar, or drag it to the top of the screen. That is a [Fill](full-screen.md#fill-big-but-on-the-same-space): the window covers the screen, apart from the taskbar, and stays where it is.

## How do I keep it away from one app?

Click the tray icon, then **Excluded apps**, and tick the app. Its windows maximize as in plain Windows.

## Can I pause it?

Yes. Turn off **Enabled** in the tray panel or the tray menu. Maximize and `Win+Tab` then work as in plain Windows.

## Does it work with games and videos?

A video, `F11`, a slide show or a game in a borderless window gets a space of its own while it is full screen, and goes back when it ends. wingspan never changes its size. If a game does not like it, exclude it.

## Is it safe with anti-cheat (Vanguard, EAC, BattlEye)?

It has not been tested with any of them, so there is no promise. wingspan does not load code into other programs or read their memory, but its keyboard and mouse hooks run for the whole PC.

**Excluded apps** keeps wingspan from giving a game a space or filling it. It does not remove the hooks, and neither does pausing. To be on the safe side, pick **Quit** before you start a game with anti-cheat.

## Can I use Ctrl and an arrow, as on my Mac?

Yes, with a remap in PowerToys. See [Mac-like setup](mac-setup.md#ctrl-and-an-arrow-as-on-a-mac).

## Do touchpad swipes work?

Yes, after you set Windows' own swipe to **Nothing**. See [Touchpad swipes](mac-setup.md#touchpad-swipes).

## Can I still use Windows' virtual desktops?

Not next to wingspan. When it starts and finds more than one, it asks. **Continue** turns them into spaces and removes them: your windows are kept, but the desktops do not come back when you quit. **Quit** leaves them as they are: see [Install](install.md#if-you-use-windows-virtual-desktops). If you make a new one with `Win+Ctrl+D` and go there, wingspan stands aside until you come back.

## Does it do Split View or tiling?

No. Windows' own Snap still works for windows side by side.

## Do Snap Layouts still work?

Yes. wingspan leaves them to Windows. Rest the pointer on the maximize button or press `Win+Z`, pick a layout, and the window snaps there on the space it is on. Only a click on the button itself takes it full screen. When you drag a window to the top, dropping it on a layout snaps it, and letting go at the very edge [fills](full-screen.md#fill-big-but-on-the-same-space) the screen.

## Does it work with PowerToys FancyZones?

The two have not been tested together, and wingspan does nothing special for FancyZones. See [Known limits](limits.md#windows-and-apps) for where they can meet.

## How is it different from MaximizeToVirtualDesktop?

[MaximizeToVirtualDesktop](https://github.com/shanselman/MaximizeToVirtualDesktop) has the same green-button idea and works on every version of Windows 11. You trigger it with a hotkey or `Shift` and a click on the maximize button, and it uses Windows' virtual desktops, which switch all screens together. wingspan works from the plain maximize button, switches each screen on its own, and adds Fill and Mission Control.

## Will a Windows update break it?

Sometimes, yes. wingspan uses a part of Windows that Microsoft does not document and changes a few times a year. wingspan then goes idle, your windows stay as they are, and a wingspan update brings it back. See [Known limits](limits.md).

## How do I remove it?

Untick **Start at login**, pick **Quit**, and delete two folders. See [Remove wingspan](install.md#remove-wingspan).

## Is it made by Apple or Microsoft?

Neither. wingspan is an independent project. Mac, macOS and Mission Control are trademarks of Apple Inc. Windows is a trademark of the Microsoft group of companies.
