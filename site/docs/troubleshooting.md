# Troubleshooting

Start with the tray icon and the log. **Open log** in the tray menu opens it; it is `%TEMP%\wingspan.log`, cleared at each start.

## A window is missing

Click the tray icon, then **Show all windows**. If wingspan is not running, start it: it shows every window an earlier run left hidden.

## It stopped working after a Windows update

Microsoft has probably changed the part of Windows that wingspan uses. Pick **Check now** in the tray, or get the latest release from the [releases page](https://github.com/isarns/wingspan/releases). Until a wingspan update follows the change, wingspan usually goes idle and maximize works as in plain Windows. If a step fails instead, wingspan usually undoes it and the window stays where it is, still maximized.

## The icon has an amber badge

Its tooltip says `wingspan: virtual desktops unavailable, see log`. wingspan could not reach the part of Windows that hides and shows windows, or could not watch windows, when it started. It sits idle, so maximize works as in plain Windows, and it tries again every 10 seconds.

## The icon is not there

Look behind the **^** arrow at the right end of the taskbar first. If Explorer is busy when wingspan starts (right after you sign in, say), the icon can show up late. wingspan tries again every 5 seconds for a minute, and again whenever the taskbar restarts. It keeps working without the icon, and restarting Windows Explorer brings the icon back.

## A window does not go full screen

See [What does not go full screen](full-screen.md#what-does-not-go-full-screen). The log names most cases:

| In the log | What it means |
|---|---|
| `fill` | wingspan filled the window instead. |
| `opened maximized` | It maximized itself while opening. With `unnamed`, wingspan could not tell its program yet. |
| `opened … while held up` | wingspan got to it late and decides about 30 ms later. |
| `maximized at start` | It was maximized when wingspan started. |
| `skip … reason=elevated` or `reason=denied` | Its program runs as administrator or cannot be looked at. |
| `reason=shell-down` | Explorer was restarting. |
| `reason=away` | You were on another Windows desktop. |
| `reason=overlay` | An overlay that covers the screen. |

The other cases leave no line.

## There is no animation

Turn on **Animation effects** under Settings → Accessibility → Visual effects, and check that **Animation** in the tray is not **Off**. If only the grow to full screen is missing, see [Animation](settings.md#animation).

## Win+Ctrl+arrow does nothing

A window running as administrator is probably in front: Windows keeps its keys from wingspan. Click another window first.

## A Fill did not do what you expected

The log says what wingspan did with the window.

<details>
<summary>What the log lines mean</summary>

- `fill hwnd=… app=… to=…` says wingspan filled a window and where it put it. `fill failed hwnd=…` says it could not, and the window stays as it was.
- **A filled window did not get its old size back when dragged:** `fill: dragged away hwnd=… to=left,top,right,bottom` says it did, and where it put the window. No line means wingspan did not see a title-bar drag, or the window was snapped or changed its size on the way (as on a screen with another scaling), or it had no size to give back, or its remembered size is the work area's, within a pixel.

</details>

## A double-click goes full screen instead of filling

The same goes for a drag to the top. wingspan could not tell it from the maximize button. The log says why.

<details>
<summary>What the log lines mean</summary>

- `fill: hook unavailable` or `fill: hook stopped`: wingspan could not watch the mouse, and both go full screen until wingspan starts again.
- `fill: hook lost; set again`: Windows had stopped passing the mouse to wingspan, as it does to a program that answers too slowly. wingspan noticed when the pointer moved and fills again from then on. `fill: hook set again after unlock` and `after resume` are the same repair after the session is unlocked or the PC wakes.
- `fill: hook lost; set again: failed: …`: Windows would not let wingspan set it again. wingspan tries again at each 3-second check after the pointer has moved, says this once, and then logs `fill: hook set again after N tries` when it works.
- `fill: gesture on hwnd=… stale ms=…`: the window maximized more than 3 seconds after the double-click or the drag, as a very busy app may, so wingspan took it for the maximize button.
- `fill: hit-test on hwnd=… pending`, `answered after … ms` or `unanswered after … ms`: wingspan asks a window whether the pointer is on its title bar and does not wait for the answer. `pending` means a maximize came first, so wingspan decides again about 30 ms later. `answered after` means the app took over a second, so the click was ignored; `unanswered after` means it never answered. The line ends `no Fill` (a double-click) or `no drag-away` (a press on a filled window).
- `fill: no timer to wait for a hit-test`: Windows gave no timer for that wait, which is rare.

</details>

A double-click on a window that is already maximized (one wingspan left alone, say) restores it, as in Windows; it does not fill.

## Still stuck?

[Open an issue](https://github.com/isarns/wingspan/issues/new/choose) with your Windows build (`winver`), your wingspan version and the lines of the log around the moment it went wrong. The log holds file paths with your Windows user name in them: read it before you post it.
