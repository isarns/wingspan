# Known limits

Better to know these before you hit them.

## The big ones

- **It can break with a Windows update.** wingspan uses an undocumented part of Windows. When Microsoft changes it (a few times a year), wingspan stops working until you install a wingspan update that follows the change.
- **The exe is not code-signed for Windows.** SmartScreen may warn on first run, and Smart App Control, when it is on, blocks it. See [Install](install.md#what-windows-says-the-first-time).
- **Programs running as administrator are left alone.** Their windows never go full screen and are never filled, and the taskbar is not hidden for them. A new window of theirs opens on top of a full-screen window. While one is in front, Windows keeps its keys from wingspan: `Win+Ctrl+←/→` does not switch spaces, and `Win+Tab` is Windows' (Task View is still replaced).

- **It replaces Windows' virtual desktops.** It asks at the start, then turns them into spaces and removes them; quitting does not bring them back. See [Install](install.md#if-you-use-windows-virtual-desktops).
- **Animations need Windows' own.** With **Animation effects** off (Settings → Accessibility → Visual effects), every switch is instant.
- **There is no ARM64 build.** The x64 exe runs on ARM64 Windows through emulation. See the [FAQ](faq.md#does-it-work-on-arm64-windows).

## Different from a Mac

- A touchpad swipe that Windows acts on itself (its default) goes between apps or Windows desktops until you set it to **Nothing**. See [Mac-like setup](mac-setup.md#touchpad-swipes).
- There is no Split View.
- While a full-screen window's title bar shows, its content sits lower by the height of the title bar, and the bottom rows go past the screen. A Mac covers the content instead. That screen's taskbar shows meanwhile too.
- On a full-screen space the taskbar pops in at once; a Mac slides the Dock in. With **Automatically hide the taskbar** on, Windows slides it in as it always does.
- A window dragged to the side edge of the screen does not go to the next space, and one pushed past the top does not open Mission Control. Hold it and press `Win+Ctrl+←/→`, or open Mission Control first and drag its card.
- A new window of the full-screen app can show for a moment before the screen goes to its own full-screen space.
- When a new window of another app opens in front on a full-screen space, the screen switches to the normal space at once, without the animation.
- With **Mac-style**, a switch on one screen waits while a window on another screen is still growing to full screen.

## Windows and apps

- A window whose app refuses a bigger size never goes full screen: it goes back to its old place and size.
- Windows hides a window whenever the window it belongs to is hidden. So on the same screen that one stays open behind the full-screen window, and if it is on another screen, the full-screen window disappears while its owner's space there is not shown.
- An app can make itself full screen by maximizing. wingspan knows it by the title bar the app takes off first. Taken off more than about 0.15 seconds later, it counts as a click on the maximize button. And where the taskbar hides itself, an app that takes its title bar off for good counts as full screen by itself once it is maximized.
- A window tool that fills the whole work area by keyboard does not end full screen at first: wingspan covers the screen again, up to three times per full screen (`caption again hwnd=…` in the log). The fourth time it shows the title bar and stops (`reason=fights`), and the next fill ends full screen. Within about a second after full screen starts or ends, a fill can also be overridden once (`undone hwnd=…`). Leave full screen first, then use the tool.
- **Snap Layouts:** a snapped window stays on its space, side by side with the others. Snapping a full-screen window ends its full screen, as any resize does.
- **PowerToys FancyZones** has not been tested with wingspan. To wingspan, a window put in a zone is one that was moved and resized, so a full-screen window leaves full screen, except for a zone as big as the work area (the point above). FancyZones' **Override Windows Snap** also uses `Win` and the arrow keys; if `Win+↑` goes to it, the window does not go full screen.
- **Anti-cheat software** has not been tested. **Excluded apps** leaves a game's windows alone, but wingspan's keyboard and mouse hooks stay until you **Quit**. See the [FAQ](faq.md#is-it-safe-with-anti-cheat-vanguard-eac-battleye).
- If Windows refuses to hide a window, it stays visible (`cloak failed` in the log). If Explorer only gives no answer, wingspan tries again.

## The taskbar and notifications

- After Start or a jump list opened from the taskbar on a full-screen space closes, the taskbar stays up until you click back into the full-screen window, because the taskbar still has the focus.
- Windows counts a full-screen window on the main screen as an app in full-screen mode. If Do Not Disturb turns on by itself **When using an app in full-screen mode** (Settings → System → Notifications → **Turn on do not disturb automatically**), notifications wait in the notification centre while that window is shown. It is your Windows setting, and wingspan leaves it as it is.
- The tray menu turns dark through an undocumented part of Windows. If a Windows update removes it, the menu stays light.

## Mission Control

- Mission Control and App Exposé never take the keyboard focus: wingspan reads their keys before any app does. A screen reader is told what to say: the spaces and the windows as they open, then, in App Exposé, each card the arrow keys pick. It cannot move around in them by itself. (With a program running as administrator, or a wingspan window that takes the keyboard, in front, they take the focus as Windows needs.)
- Its keys don't work while a wingspan window that takes the keyboard is in front: Windows does not let a program see its own keys then.
- It closes when you bring another window to the front.

## When Explorer struggles

- When Explorer restarts, every window is shown and the spaces start over: one per screen. This can take a few seconds.
- When Explorer hangs, wingspan waits about two seconds for it and then goes on without it (`explorer: no answer` in the log). Windows it could not hide or show follow once Explorer answers.
- While wingspan itself is held up, it gives its keys back to Windows, and it takes them again once it answers. A shortcut that waited that long does nothing (`keys: given back` and `keys: taken again` in the log).
- `taskkill /f /im wingspan.exe` ends the keeper as well, so nothing shows the hidden windows then. Start wingspan again to get them all back, or click one in the taskbar.
