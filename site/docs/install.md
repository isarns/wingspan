# Install wingspan

Download one file, double-click it, and maximize a window. No installer, no administrator rights.

## What you need

Windows 11 24H2 (build 26100.2605) or later. wingspan is tested on 25H2. To see your build, press `Win+R` and run `winver`.

The exe is built for x64. For Windows on ARM, see the [FAQ](faq.md#does-it-work-on-arm64-windows).

## If you use Windows' virtual desktops

wingspan replaces them with its own spaces, separate on each screen. If you have more than one Windows desktop when it starts, it asks before it touches them:

- **Continue** turns the other desktops into spaces and removes them.
  - **Your windows are kept.** None is closed. Those from another desktop are on another space: press `Win+Ctrl+←/→`, or open Mission Control with `Win+Tab`.
  - **The desktops are not put back.** When you quit wingspan, every window is on the one desktop that is left. The names you gave the others are gone.
- **Quit** closes wingspan. Your desktops, their names and their windows stay as they are.

Until you answer, wingspan does nothing and maximize works as in plain Windows. It asks at every start that finds more than one desktop, also at sign-in and after an update. With one desktop there is no question.

## Install

1. Download `wingspan.exe` from the [latest release](https://github.com/isarns/wingspan/releases/latest).
2. Double-click it. Windows may warn you first: see [below](#what-windows-says-the-first-time).
3. If you have more than one Windows desktop, wingspan [asks about them](#if-you-use-windows-virtual-desktops) first.
4. wingspan asks once: **Start wingspan when you sign in?**
   - **Yes:** it copies itself to `%LOCALAPPDATA%\wingspan\wingspan.exe`, adds a value `wingspan` under `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, and runs from that copy from then on. You can delete the download.
   - **No:** it runs from where it is. Start it yourself next time.
5. Maximize a window to try it.

Either answer to the sign-in question writes the settings file, so the question does not come again. **Start at login** in the [tray](settings.md) changes it later. If Windows refuses the change, a notification gives the reason.

## What Windows says the first time

The exe is not code-signed for Windows, so what happens depends on Smart App Control (Windows Security → App & browser control):

| Smart App Control | What you see | What to do |
|---|---|---|
| **Evaluation** (a new Windows install) | wingspan starts. | Nothing. |
| **Off** | Microsoft Defender SmartScreen may say **Windows protected your PC**. | Click **More info**, then **Run anyway**. |
| **Off**, and SmartScreen cannot reach Microsoft | **SmartScreen can't be reached right now** | Click **Run**. |
| **On** | **Smart App Control blocked an app that may be unsafe** | wingspan cannot run while it is on. |

You can turn Smart App Control off, but Windows warns that it cannot be turned back on without resetting the PC.

Want proof that the file is genuine before you run it? See [Check a download yourself](updates.md#check-a-download-yourself).

## Find the icon

The wingspan icon starts among the hidden icons: click the **^** arrow at the right end of the taskbar. To keep it on the taskbar, turn **wingspan** on under Settings → Personalization → Taskbar → Other system tray icons.

## Remove wingspan

1. Untick **Start at login** in the tray.
2. Pick **Quit**. Every window wingspan was hiding is shown.
3. Delete the folders `%LOCALAPPDATA%\wingspan` and `%APPDATA%\wingspan`, and the exe you downloaded.
