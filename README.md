# wingspan

Maximize a window on Windows 11 and it goes full screen on a space of its own, right next to the one you were on, like the green button on a Mac. Press the button again and it comes back; close it and you come back. Either way its space goes away. Each screen has its own spaces and switches on its own.

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/media/demo-still.png">
  <img src="docs/media/demo.webp" width="960" alt="Notepad is maximized and goes to a space of its own. Then it is back at its old size, next to File Explorer.">
</picture>

## What it does

- **Full screen** (the maximize button, `Win+↑`): the window covers its screen on a new space of its own, and you go with it, like the green button on a Mac.
- **Each screen has its own spaces.** `Win+Ctrl+←` and `Win+Ctrl+→` switch the screen under the pointer, and the other screens stay as they are. Pick a hidden window in the taskbar or `Alt+Tab` and its screen goes to it.
- **Fill** (a double-click on the title bar, or a drag to the top of the screen): the window fills the screen and stays on its space, like a double-click on a Mac. Double-click it again for its old size, or drag it by its title bar and it gets its old size back around the pointer. A window that opens maximized opens filled.
- Press the maximize button of a full-screen window again and it goes back to the space it came from, at its old size. Close it, or hide it to the tray, and you go back there if you were looking at it. Its space is removed.
- Minimizing it shows the space it came from; restored, it is back on its own. Taking it fullscreen (a video, `F11`) leaves it where it is; a window that goes fullscreen from the desktop gets a space too.
- Hidden windows are never lost: wingspan shows them all when it quits, crashes or Explorer restarts, and **Show all windows** in the tray menu does it at any time.
- **Mission Control** (`Win+Tab`, `Win+Ctrl+↑`, a swipe up on the touchpad, the taskbar's Task View button): the windows on the space every screen shows, with each screen's spaces in a bar along its top. It takes the place of Windows' Task View, which you get back while wingspan is paused. `Win+Ctrl+↓` shows the front app's windows. See [Mission Control](#mission-control).
- Settings live in the tray and in one small text file. Changes in the tray apply at once; hand edits within a few seconds.
- One exe, no installer, no administrator rights. It can start when you sign in, and it installs an update only when you click, after checking its signature.

## Install

You need Windows 11 24H2 (build 26100.2605) or later. wingspan is tested on 25H2.

1. Download `wingspan.exe` from the [latest release](https://github.com/isarns/wingspan/releases/latest).
2. Double-click it. The exe is not code-signed for Windows, so what happens the first time depends on Smart App Control (Windows Security → App & browser control):
   - **Evaluation** (the setting on a new Windows install): wingspan starts.
   - **Off:** Microsoft Defender SmartScreen may stop it with **Windows protected your PC**. Click **More info**, then **Run anyway**. If SmartScreen cannot reach Microsoft, it says **SmartScreen can't be reached right now** instead; click **Run**.
   - **On:** Windows blocks it with **Smart App Control blocked an app that may be unsafe**, and offers only **Ok**, **Send feedback** and **Get apps from the Store**. wingspan cannot run while Smart App Control is on. You can turn Smart App Control off, but Windows warns that it cannot be turned back on without resetting the PC.
3. wingspan asks once: **Start wingspan when you sign in?** (*You can change this later from the tray icon.*)
   - **Yes:** it copies itself to `%LOCALAPPDATA%\wingspan\wingspan.exe`, adds a value `wingspan` under `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`, and from then on runs from that copy. You can delete the download.
   - **No:** it runs from where it is. Start it yourself next time.

   Either way it writes its settings file, so the question does not come again. **Start at login** in the tray menu changes it later. If Windows refuses the change, a notification gives the reason.
4. Maximize a window to try it.

The wingspan icon starts among the hidden icons: click the **^** arrow at the right end of the taskbar to find it. To keep it on the taskbar, turn **wingspan** on under Settings → Personalization → Taskbar → Other system tray icons.

To remove wingspan: untick **Start at login**, pick **Quit**, then delete the folders `%LOCALAPPDATA%\wingspan` and `%APPDATA%\wingspan`, and the exe you downloaded.

## How it behaves

- **Spaces:** a space is a set of windows on one screen. Each screen starts with one and shows one at a time; wingspan hides the windows of the others. They stay in the taskbar and in `Alt+Tab`. It all happens on one Windows desktop, so Task View shows one.
- **Full screen** (the maximize button, `Win+↑`, or **Maximize** in the menu you get by right-clicking the title bar): the window gets a new space, right of the one its screen shows, and that screen goes there. The window covers the whole screen, its title bar hidden. That screen's taskbar goes behind it. The other screens do not change. Mission Control's bar shows the new space with the app's name.
- **Fill** (a double-click on the title bar, or a drag to the top of the screen): the window fills the screen and stays on its space, like a double-click on a Mac. It covers the screen it is on, apart from the taskbar, with no gaps. It is not maximized, so its maximize button still takes it full screen. A snapped window fills too, at the first double-click. Double-click its title bar again and it goes back to the size it had (after a drag, to where the drag began; after a snap, to its size before the snap). Drag it by its title bar and it gets that size back around the pointer, which keeps its place across the title bar; the window stays on the screen. If Windows has already begun the move (you held the button still for about half a second first, or the title bar is a separate window, as in File Explorer), it moves at full size and gets its size back when you let go, unless you snapped it or pressed `Esc`. A filled window with no size to give back (its own normal size is the screen's work area) moves at full size, and a click that does not move past Windows' drag distance changes nothing.
- **Title bar in full screen:** a full-screen window's title bar is hidden. Rest the pointer at the top edge of the screen for about 0.3 seconds and it slides down; move away and it slides back up after about 0.3 seconds. It stays while a mouse button is held or a menu is open. It shows at once when you open the window's own menu bar or system menu (`Alt`, `Alt+Space`), but not for a right-click menu. Each screen's top edge shows only the full-screen window on that screen. With **Animation** set to **Off** it appears and goes at once. Chrome, Edge, VS Code, File Explorer and other apps that draw their own title bar keep it on screen, and the top edge does nothing to them. If wingspan quits, the title bar comes back, and after a crash too.
- **Opens maximized:** a window that opens maximized (the app remembered it), or maximizes itself within about a second of opening, is filled instead. So is a window that is maximized when wingspan starts. Double-click its title bar for its normal size.
- **Leave full screen** (the maximize button again, a double-click on the title bar, or `Win+↓`): the window goes back to the space it came from, at its old place and size, and its own space is removed. If you were looking at it, you go back with it. An app that changes its own size for a moment stays full screen. `Win+↑` does nothing on a full-screen window.
- **Close, or hide to the tray:** its space is removed. If you were looking at it, you go back to where the window came from.
- **Minimize:** the screen shows the space the window came from. The window keeps its space: restore it, or go there by key, and it is back.
- **Fullscreen** (a video, `F11`, a game or a slide show in a borderless window): a window that covers its whole screen by itself gets a space of its own after half a second, as on a Mac, and goes back to the space it came from when that ends. wingspan never changes its size, and `Win+↓` stays the app's. A window that is full screen already keeps its space.
- **Several windows:** each gets its own space. Leave them in any order.
- **Switch:** `Win+Ctrl+←` and `Win+Ctrl+→` show the next space on the screen under the pointer. At the end of the row nothing happens. Press them while you drag a window by its title bar and the window comes along, a dialog together with the window it belongs to (not onto a full-screen space).
- **Pick a hidden window** in the taskbar, `Alt+Tab` or Task View, or let its app bring it to the front: its screen goes to its space. As on a Mac, that space moves next to the one you were on, so the spaces you use together lie side by side. A space already next to it stays where it is, and so does the first one if a full screen would come first. The keys and Mission Control never change the order.
- **Taskbar in full screen:** while a screen shows a full-screen window, that screen's taskbar goes behind it, and only that screen's. Rest the pointer on the bottom edge of the screen for half a second and the taskbar pops up over the window, which keeps its size (one with a hidden title bar gives up its bottom pixel row meanwhile); move off the taskbar and it goes again after about 0.3 seconds. The bottom edge does nothing while Mission Control is open. It stays up while Start, search, quick settings, the notification centre, the hidden icons or a jump list is open from it. It comes back when the screen shows a normal space again, or when the window leaves full screen or closes. wingspan never leaves it hidden: quitting puts it back at once, and after a crash it comes back by itself, at the latest when wingspan starts again.
- **New windows in full screen:** a new window of another app that opens on a full-screen space moves to its screen's normal space, and you go there with it once it is in front, as on a Mac. One that opens behind waits there until you bring it to the front. A new window of the full-screen app itself (File → New Window, say) goes full screen on a space of its own, right after the one you were on, and leaving full screen takes it to the normal space. A window that belongs to another window goes where that one is. Dialogs, tool windows and popups stay where they open, and so do the full-screen app's fixed-size windows (About, settings, a login), the windows of excluded apps and of programs running as administrator, and every window while wingspan is paused.
- **You move or resize a full-screen window:** its full screen ends. Resized, it stays as you left it. Dragged, or sent to another screen (`Win+Shift+←`), it takes its old size there.
- **You plug a screen in or out:** a new screen gets one space. While a screen is gone, its windows show on the main screen, in the space shown there, and its full screens at their old size. Plugged in again at the same port, it gets its spaces back as they were, with their windows and full screens. A window you moved to another space meanwhile stays there.
- **Windows desktops:** when wingspan starts, it turns any other Windows desktops into spaces, with their windows, and removes them. If you make a new one later (`Win+Ctrl+D`) and go there, wingspan stands aside: the maximize button works as in plain Windows and `Win+Ctrl+←/→` switch Windows desktops, until you come back.

What does not take a window full screen:

- A Fill: a double-click on the title bar, a drag to the top of the screen, or a window that opens maximized. The window is filled instead.
- A window its app maximizes again within a second of a Fill. It stays maximized where it is. A click on its maximize button that soon still takes it full screen.
- A window that opens maximized before wingspan can tell which program it belongs to, as a Store app such as Settings can. It stays maximized.
- A window that maximizes itself after opening, while another window is in front.
- A window that covers its screen for less than half a second, or behind another window (until it comes in front), or did so before wingspan started.
- Overlays, screen savers and the screen dimmed for a screenshot.
- Windows of programs running as administrator. They are not filled either. They hide and show with their space like any other window.
- Apps on the exclusion list, and every window while wingspan is paused. They are not filled either. Windows that are already full screen still go back, and switching spaces keeps working.
- A maximize while Explorer is restarting.

**Quit** in the tray shows every hidden window. Windows that were full screen come back maximized; restore one for its old size. A minimized one stays minimized. An update, signing out and shutting down do the same, so you can see the save prompts of hidden apps.

If wingspan crashes or is killed, a second small wingspan process, the keeper, shows the windows instead (Task Manager lists two `wingspan.exe`). wingspan writes down which windows it hides before it hides them, in `%LOCALAPPDATA%\wingspan\cloaked.txt`, so the next start can show them too. When Explorer restarts, wingspan shows every window and carries on with one space per screen.

## Mission Control

`Win+Tab`, `Win+Ctrl+↑`, a swipe up on the touchpad and the taskbar's Task View button open Mission Control on every screen. The button, and a swipe up that Windows acts on, show Windows' Task View for a moment first; wingspan closes it and opens its own. `Win+Ctrl+↓` opens App Exposé, the front app's windows. To get every swipe as on a Mac, see [Mac-like setup](#mac-like-setup).

- **Cards:** the windows on the space each screen shows, live. Minimized windows are left out (App Exposé shows the front app's). Click a card to go to its window. Move the pointer along the top of a screen to open its bar of spaces. A normal space is called **Desktop** there, and a full-screen one has its app's name. Click a space to go there: the screen slides to it, unless **Animation** is **Off**.
- **Drag a card** to a desktop in the bar, to **+** for a new one, or to the other screen. On the same screen, a window that belongs to another window takes it along. A window larger than that screen is cut to fit it, as on a Mac.
- **×** on a desktop removes it. A full-screen space has an exit button instead, which takes its window out of full screen.
- **Quick Look:** `Space` on a card enlarges it.
- **App Exposé:** minimized windows sit in a row along the bottom. `Tab` goes to the next app.
- `Win+Ctrl+←` and `Win+Ctrl+→` switch the space of the screen under the pointer, with Mission Control open.
- `Esc`, or `Win+Tab` again, closes it.
- `Alt+Tab` closes it and hands over to Windows' app switcher. Picking a window on another space goes to that space.
- Most of Windows' own `Win` shortcuts, such as `Win+R` or `Win+Shift+S`, still work, as does `Ctrl+Shift+Esc`. `Win` with an arrow, `Tab`, `Esc`, `Enter` or `Space` stays Mission Control's. Narrator's `Win+Ctrl+Enter` still works.
- While wingspan is paused, `Win+Tab`, the swipe and the Task View button open Windows' own Task View again.

## The tray

Click the wingspan icon for its settings panel. Right-click it, or pick it with the keyboard, for a menu with the same settings.

<img src="docs/media/tray-flyout.png" width="484" alt="The wingspan settings panel above a dark taskbar: version 0.1.0-rc.5, On, Animation set to Off, Excluded apps with 1 app, Start at login off, Check for updates on, then Check now, Open log and Quit.">

- **On** is the menu's **Enabled**. **Animation** picks **Mac-style**, **Slide** or **Off**. **Excluded apps** shows how many apps are excluded; click it for the list.
- Switches and **Animation** apply at once and the panel stays open. **Check now**, **Open log** and **Quit** do what the menu items do, and close it.
- When a newer version is out, an **Update to X.Y.Z** button shows next to the version.
- `Esc` or a click elsewhere closes it. The first key shows which part has the focus. After that, `Tab` moves between the parts, `Space` or `Enter` acts, and `←` and `→` change the animation when it has the focus.
- With High Contrast on, a click opens the menu instead.

<img src="docs/media/tray-menu.png" width="448" alt="The wingspan tray menu over a dark taskbar, with Open log, Show all windows and Quit wingspan at the bottom, and its Updates submenu open: Check automatically, which is ticked, and Check now.">

| Item | What it does |
|---|---|
| `wingspan vX.Y.Z` | The version. A label only. |
| **Enabled** | Ticked: wingspan works. Unticked: paused (the icon turns grey and its tooltip says `wingspan (paused)`). |
| **Animation** ▸ **Mac-style** / **Slide** / **Off** | How a screen goes from one space to another. See [Animation](#animation). |
| **Excluded apps** ▸ | The apps you used most recently (up to ten) and every excluded app. Tick one to exclude it. **Edit list…** opens the settings file. |
| **Start at login** | Start wingspan when you sign in. |
| **Updates** ▸ **Check automatically** | See [Updates and privacy](#updates-and-privacy). |
| **Updates** ▸ **Check now** | Checks at once and says what it found. |
| **Update to vX.Y.Z…** | Shown only when a newer version is out. Downloads, checks and installs it. |
| **Open log** | Opens the log in your editor. |
| **Show all windows** | Shows every hidden window and leaves one space per screen. Full-screen windows become maximized; a minimized one stays minimized. wingspan keeps running. |
| **Quit wingspan** | Shows every window, as above, and exits. |

The panel and the menu are dark when the taskbar is (Windows mode, under Settings → Personalization → Colors).

The icon shows how wingspan is doing:

| Icon | Means |
|---|---|
| <img src="assets/icon.svg" width="20" height="20" alt="The logo"> | wingspan works. |
| <img src="assets/icon-paused.svg" width="20" height="20" alt="The logo in grey"> | Paused. |
| <img src="assets/icon-update.svg" width="20" height="20" alt="The logo with a green dot"> | A newer version is out. |
| <img src="assets/icon-problem.svg" width="20" height="20" alt="The logo with an amber badge"> | wingspan cannot work (see [Troubleshooting](#troubleshooting)). |

If more than one applies, the amber badge shows first, then grey, then the green dot.

### Animation

- **Mac-style** (the default): the window grows until it covers the screen, while the space it came from slides away. When it leaves, the window shrinks back to its old place while that space slides back in. Switching by key, picking a hidden window, `Win+↓` and closing a full-screen window use the slide. The grow is skipped (full screen is instant) whenever one of Windows' own animations is off: **Animation effects** (Settings → Accessibility → Visual effects) or **Animate windows when minimizing and maximizing** (Performance Options; press `Win+R` and run `SystemPropertiesPerformance`).
- **Slide:** the old space slides out and the new one slides in, only on the screen that switches. It is wingspan's own slide, made of live pictures of the windows.
- **Off:** the switch is instant.

Both need **Animation effects** turned on under Settings → Accessibility → Visual effects. With it off, every switch is instant, and a hidden title bar shows and hides at once. A switch is also instant when the slide's picture is not ready within a second.

## Settings file

`%APPDATA%\wingspan\settings.ini`. The tray writes it, and you can edit it by hand. wingspan reads it again once it has stopped changing, within about 4 seconds of your last save. No restart needed.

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

- One `key = value` per line. Keys, and the words `true`, `false`, `off`, `mac` and `slide`, ignore letter case.
- `#` starts a comment at the start of a line or after a space or tab, so `exclude = c#.exe` lists `c#.exe`.
- A line wingspan cannot read is skipped, and a key with a bad value keeps its default. The log says which line.
- Start at login follows the file only when a line wingspan can read says `start_at_login = true` or `false`. A missing or bad value, or a file with text that is not UTF-8 or UTF-16, leaves start at login as it is. The file may be UTF-8 or UTF-16 (as Notepad saves either).
- With no settings file, wingspan uses the defaults (and asks the first-run question).

## Mac-like setup

None of this is needed, but it makes Windows with wingspan feel closer to a Mac.

- **Hide the taskbar:** not needed for full screen, where wingspan hides it already. To hide it everywhere else too: Settings → Personalization → Taskbar → Taskbar behaviors → **Automatically hide the taskbar**. wingspan then leaves the taskbar to Windows.
- **Keys:** wingspan switches spaces with `Win+Ctrl+←` and `Win+Ctrl+→`. The [Keyboard Manager](https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager) in PowerToys can remap shortcuts, for example `Ctrl+←` and `Ctrl+→` to those, as on a Mac.
- **Animation:** keep **Mac-style** in the tray, and **Animation effects** on under Settings → Accessibility → Visual effects.
- **Touchpad swipes:** on a precision touchpad, set Settings → Bluetooth & devices → Touchpad → **Three-finger gestures** (or **Four-finger gestures**) → **Swipes** to **Nothing**. wingspan then takes them, as on a Mac: left and right go to the next space of the screen under the pointer, up opens Mission Control, down opens App Exposé, and the opposite swipe closes them again. Windows gives programs no documented way to hold back a swipe it acts on itself, so wingspan takes only those set to **Nothing**; with **Custom**, each direction set to **Nothing**. That is your choice: wingspan never changes it. While wingspan is paused, these swipes do nothing.

## Updates and privacy

- **When:** 30 seconds after wingspan starts and then once a day while it runs, if **Check for updates** is on in the panel (**Updates** ▸ **Check automatically** in the menu, `check_for_updates = true`, the default). And whenever you pick **Check now**, whatever that setting says.
- **What it contacts:** `https://github.com/isarns/wingspan/releases/latest` only. GitHub answers with a redirect that names the latest release; wingspan reads it and does not follow it. Pre-releases are never offered.
- **What it sends:** an ordinary HTTPS request with the user agent `wingspan/<version>`. No cookies, and nothing about you or your PC. GitHub sees the request as it sees any web request. Windows' proxy settings apply.
- **When a newer version is out:** one notification, `wingspan vX.Y.Z is available`, a green dot on the tray icon, the panel's **Update to X.Y.Z** button and the menu item **Update to vX.Y.Z…**. Nothing is downloaded yet.
- **When you click it:** wingspan downloads that release's `wingspan.exe.minisig` and `wingspan.exe` into memory, from GitHub (which hands downloads on to `*.githubusercontent.com`; no other host is followed). It checks that the [minisign](https://jedisct1.github.io/minisign/) signature was made with the project's key, which is built into wingspan from [`keys/release.pub`](keys/release.pub), and that the signed comment names exactly that version and file. A download that fails any check is refused: nothing is installed, and a notification says why.
- **Installing:** wingspan swaps the exe in its folder, keeping the old one as `wingspan.old.exe`, starts the new one and, once it runs, shows every window as **Quit** does and exits. If the new version never says it runs, the old one goes back in its place and carries on. If the new version ends before its start is done, or is not ready within a minute, the old one is put back and started again. Either way a notification says so. Once the new version has started, it deletes `wingspan.old.exe`. wingspan must be able to write to the folder it runs from (with **Start at login** on, it runs from `%LOCALAPPDATA%\wingspan`), and it does not update itself while it runs as administrator.
- **Turn it off:** turn off **Check for updates** in the panel, untick **Updates** ▸ **Check automatically** in the menu, or set `check_for_updates = false`.
- If GitHub shows no release (none published yet, or the repository is not public), **Check now** says `No wingspan releases found.`

If the project's signing key were ever lost, new releases would be signed with a new key, and the versions you have would refuse them (`It is not signed with wingspan's key.`). Updates would stop, and you would download the new version by hand. If the key ever leaked, the versions you have would still trust it, so install the new version by hand as soon as it is announced.

If the power goes off in the middle of an update, you may find `wingspan.old.exe` next to `wingspan.exe`. You need not do anything: the next start deletes it. If `wingspan.exe` is missing, start `wingspan.old.exe` once; it renames itself back to `wingspan.exe`.

Each release holds `wingspan.exe`, `wingspan.exe.minisig` and `wingspan.exe.sha256`. To check a download yourself, compare `certutil -hashfile wingspan.exe SHA256` with `wingspan.exe.sha256`: that shows the download is whole. To know it is genuine, verify the signature with [minisign](https://jedisct1.github.io/minisign/) and the project's key:

```sh
minisign -V -H -P RWRXrcjtEkUWP+HO4is2wDMK5ucsXqZVbu7SjSC6T5tzlHUqLocsVViZ -m wingspan.exe -x wingspan.exe.minisig
```

## Known limits

- A touchpad swipe that Windows acts on itself (its default) goes between apps or Windows desktops, not between spaces, until you set it to **Nothing** (see [Mac-like setup](#mac-like-setup)). Windows' own Task View works with Windows desktops too; it does list hidden windows, and picking one goes to it.
- wingspan uses an undocumented part of Windows. When Microsoft changes it (a few times a year, with Windows updates), wingspan stops working until you install a wingspan update that follows the change.
- The exe is not code-signed for Windows, so SmartScreen may warn on first run, and Smart App Control, when it is on, blocks it (see [Install](#install)).
- Windows of programs running as administrator never go full screen and are never filled. So the taskbar is not hidden for them, and a new window of theirs opens on top of a full-screen window.
- A window whose app refuses a bigger size never goes full screen: it goes back to its old place and size.
- Windows hides a window whenever the window it belongs to is hidden. So on the same screen that one stays open behind the full-screen window, and if it is on another screen, the full-screen window disappears while its owner's space there is not shown.
- An app can make itself full screen by maximizing. wingspan knows it by the title bar the app takes off first. Taken off more than about 0.15 seconds later, it counts as a click on the maximize button. And where the taskbar hides itself, an app that takes its title bar off for good counts as full screen by itself once it is maximized.
- A window tool that fills the whole work area by keyboard does not end full screen at first: wingspan covers the screen again, up to three times per full screen (`caption again hwnd=…` in the log). The fourth time it shows the title bar and stops (`reason=fights`), and the next fill ends full screen. Within about a second after full screen starts or ends, a fill can also be overridden once with `undone hwnd=…` in the log. Leave full screen first, then use the tool.
- While a window running as administrator is in front, `Win+Ctrl+←/→` does not switch spaces, because Windows keeps its keys from wingspan. Click another window first.
- If Windows refuses to hide a window, it stays visible (`cloak failed` in the log). If Explorer only gives no answer, wingspan tries again.
- When Explorer restarts, every window is shown and the spaces start over: one per screen. This can take a few seconds.
- `taskkill /f /im wingspan.exe` ends the keeper as well, so nothing shows the hidden windows then. Start wingspan again to get them all back, or click one in the taskbar.
- A window dragged to the side edge of the screen does not go to the next space, and one pushed past the top does not open Mission Control, as they do on a Mac. Hold it and press `Win+Ctrl+←/→`, or open Mission Control first and drag its card.
- With **Mac-style**, a switch on one screen waits while a window on another screen is still growing to full screen.
- On a full-screen space the taskbar pops in at once; a Mac slides the Dock in.
- With **Automatically hide the taskbar** on, wingspan leaves the taskbar to Windows, which slides it in as it always does instead of the pop-in.
- After Start or a jump list opened from the taskbar on a full-screen space closes, the taskbar stays up until you click back into the full-screen window, because the taskbar still has the focus.
- Windows counts a full-screen window on the main screen as an app in full-screen mode. If Do Not Disturb turns on by itself **When using an app in full-screen mode** (Settings → System → Notifications → **Turn on do not disturb automatically**), notifications wait in the notification centre while that window is shown. It is your Windows setting, and wingspan leaves it as it is.
- A new window of the full-screen app can show for a moment before the screen goes to its own full-screen space.
- When a new window of another app opens in front on a full-screen space, the screen switches to the normal space at once, without the animation.
- If Explorer is busy or not running when wingspan starts (right after you sign in, say), the tray icon can show up late. wingspan tries again every 5 seconds for a minute, and again whenever the taskbar restarts. It keeps working without the icon, and restarting Windows Explorer brings the icon back.
- The tray menu turns dark through an undocumented part of Windows. If a Windows update removes it, the menu stays light.
- While a full-screen window's title bar shows, its content sits lower by the height of the title bar, and the bottom rows go past the screen. A Mac covers the content instead.
- While a full-screen window's title bar shows, that screen's taskbar shows too. A Mac keeps the Dock away.
- Mission Control and App Exposé never take the keyboard focus: wingspan reads their keys before any app does. A screen reader is told what to say: the spaces and the windows as they open, then, in App Exposé, each card the arrow keys pick. It cannot move around in them by itself. (With a program running as administrator, or a wingspan window that takes the keyboard, in front, they take the focus as Windows needs.)
- Mission Control's keys don't work while a wingspan window that takes the keyboard is in front: Windows does not let a program see its own keys then.
- A window running as administrator in front blinds wingspan's keys, so `Win+Tab` is Windows' then. Task View is still replaced, and Mission Control takes the keyboard focus.
- When Explorer hangs, wingspan waits about two seconds for it and then goes on without it (`explorer: no answer` in the log). Windows it could not hide or show follow once Explorer answers. While wingspan itself is held up, it gives its keys back to Windows, and it takes them again once it answers; a shortcut that waited that long does nothing (`keys: given back` and `keys: taken again` in the log).
- Mission Control closes when you bring another window to the front.

## Troubleshooting

- **The log** is `%TEMP%\wingspan.log` (**Open log** in the tray menu). It is cleared at each start, and it says what wingspan did. It names programs, screens and window positions, and file paths with your Windows user name in them, but never a window's title or what you type.
- **The icon has an amber badge, and its tooltip says `wingspan: virtual desktops unavailable, see log`:** wingspan could not reach the part of Windows that hides and shows windows, or could not watch windows, when it started. It sits idle, so maximize works as in plain Windows, and it tries again every 10 seconds.
- **It stopped working after a Windows update:** Microsoft has probably changed the part of Windows that wingspan uses. Pick **Check now**, or get the latest release from the [releases page](https://github.com/isarns/wingspan/releases). Until a wingspan update follows the change, wingspan usually goes idle. If a step fails instead, wingspan usually undoes it and the window stays where it is, still maximized.
- **A window is missing:** pick **Show all windows** in the tray menu. If wingspan is not running, start it; it shows every window an earlier run left hidden.
- **A filled window did not get its old size back when dragged:** `fill: dragged away hwnd=… to=left,top,right,bottom` in the log says it did, and where it put the window. No line means wingspan did not see a title-bar drag, or the window was snapped or changed its size on the way (as on a screen with another scaling), or it had no size to give back, or its remembered size is the work area's, within a pixel.
- **A Fill:** `fill hwnd=… app=… to=…` says wingspan filled a window and where it put it. `fill failed hwnd=…` says it could not, and the window stays as it was.
- **A window does not go full screen:** see [what does not take a window full screen](#how-it-behaves). The log names a window wingspan filled (`fill`), one that maximized itself while opening (`opened maximized`, with `unnamed` if wingspan could not tell its program yet; `opened … while held up` means wingspan got to it late and decides about 30 ms later), one that was maximized when wingspan started (`maximized at start`), and one whose program runs as administrator or cannot be looked at (`skip … reason=elevated` or `reason=denied`). It also names a maximize left alone while Explorer restarts (`reason=shell-down`) or while you are on another Windows desktop (`reason=away`), and an overlay that covers the screen (`reason=overlay`). The other cases leave no line.
- **A double-click or a drag to the top goes full screen instead of filling:** wingspan could not tell it from the maximize button.
  - `fill: hook unavailable` or `fill: hook stopped` in the log: wingspan could not watch the mouse, and both go full screen until wingspan starts again.
  - `fill: hook lost; set again`: Windows had stopped passing the mouse to wingspan, as it does to a program that answers too slowly. wingspan noticed when the pointer moved and fills again from then on; a double-click in the few seconds before that went full screen. `fill: hook set again after unlock` and `after resume` are the same repair after the session is unlocked or the PC wakes.
  - `fill: hook lost; set again: failed: …`: Windows would not let wingspan set it again. wingspan tries again at each 3-second check after the pointer has moved, says this once, and then logs `fill: hook set again after N tries` when it works.
  - `fill: gesture on hwnd=… stale ms=…`: the window maximized more than 3 seconds after the double-click or the drag, as a very busy app may, so wingspan took it for the maximize button.
  - `fill: hit-test on hwnd=… pending`, `answered after … ms` or `unanswered after … ms`: wingspan asks a window whether the pointer is on its title bar and does not wait for the answer. `pending` means a maximize came first, so wingspan decides again about 30 ms later. `answered after` means the app took over a second, so the click was ignored; `unanswered after` means it never answered. The line ends `no Fill` (a double-click) or `no drag-away` (a press on a filled window). `fill: no timer to wait for a hit-test` means Windows gave no timer for that wait, which is rare.
  - A double-click on a window that is already maximized (one wingspan left alone, say) restores it, as in Windows; it does not fill.

## Building from source

wingspan is written in Rust. [`rust-toolchain.toml`](rust-toolchain.toml) pins the toolchain and the target `x86_64-pc-windows-msvc`; rustup installs them. The developer tasks are in [`Taskfile.yml`](Taskfile.yml) ([Task](https://taskfile.dev)); `task` lists them.

| Task | What it does |
|---|---|
| `task build` | Builds the release `wingspan.exe` into `target\x86_64-pc-windows-msvc\release\` (on Windows). |
| `task verify` | Every local check before pushing: `fmt:check`, `lint`, `test`, `check`, `build`. |
| `task fmt`, `task fmt:check` | Formats the code, or checks that it is formatted. |
| `task lint` | Clippy on the Windows target; any warning fails. |
| `task test` | The unit tests, on any system. |
| `task check` | Type-checks the code and the tests for the Windows target. |
| `task lint:actions` | actionlint and zizmor on the workflows. |
| `task hooks` | Installs the git hooks. |
| `task release:check -- vX.Y.Z` | Checks a published release the way wingspan checks an update. |

On macOS or Linux you can cross-compile with [cargo-xwin](https://github.com/rust-cross/cargo-xwin) and LLVM: `cargo xwin build --release --locked --target x86_64-pc-windows-msvc`.

The git hooks ([pre-commit](https://pre-commit.com)) check whitespace, YAML and TOML, the workflows (actionlint, zizmor) and the formatting on every commit, and run Clippy and the unit tests on every push.

### End-to-end tests

`tests/e2e/` holds a driver that runs the real `wingspan.exe` on Windows, opens its own test windows, maximizes them, switches spaces and closes them as a user would, and checks which windows are hidden, where they are, and what the log and the journal say. It creates and removes Windows desktops, restarts Explorer and writes your `Run` registry value, so run it on a spare PC or in a virtual machine, never on the PC you work on.

```sh
cargo test --release --locked --target x86_64-pc-windows-msvc --no-run
```

builds it and prints its path (`Executable tests/e2e/main.rs (…\e2e-<hash>.exe)`). Run that exe with `--app <path to wingspan.exe>`:

- `--list` lists the scenarios; `--only <text>` runs those whose name contains it; `--repeat <n>` runs them n times.
- `--animation off|slide|mac` sets the animation for every scenario that does not set its own (default `off`).
- `--fresh-explorer` restarts Explorer before the first scenario and after any scenario that showed the Mac-style overlay; `--patience <n>` waits n times longer for each outcome, on a slow machine.
- The update scenarios need `--fixtures <folder>`, made by [`tests/update-fixtures.sh`](tests/update-fixtures.sh) (on macOS, with minisign and cargo-xwin). `elevated_window_is_left_alone` needs a scheduled task `ws-elevated` that runs `C:\ws\elevated.cmd` as administrator.
- The scenarios with `chrome` in their name need Google Chrome installed for all users.
- The scenarios with two screens, such as `two_screens_switch_alone`, need a second screen to the left of the main one.
- The `gate_` scenarios test Windows itself, not wingspan: whether its cloak hides each kind of window, what the taskbar, `Alt+Tab` and Task View do with a hidden one, and what a hung Explorer does with a call that was given up. They run only when `--only` names them (`--only gate_`).

It first empties its scratch folder, `%TEMP%\wingspan-e2e`, and stops if a file there is still in use. It prints `PASS <name>` or `FAIL <name>: <reason>` for each scenario, and its exit code is the number of failures.

## Credits

- [`winvd` / VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor) by Jari Pennanen: wingspan turns old Windows desktops into spaces through it.
- [MaximizeToVirtualDesktop](https://github.com/shanselman/MaximizeToVirtualDesktop): the same green-button idea, in C#.
- [MScholtes/VirtualDesktop](https://github.com/MScholtes/VirtualDesktop): a command-line tool for Windows' virtual desktops.

## Licence

[MIT](LICENSE).
