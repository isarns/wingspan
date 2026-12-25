# Mac-like setup

None of this is needed. It makes Windows with wingspan feel closer to a Mac.

## Touchpad swipes

On a precision touchpad, set Settings → Bluetooth & devices → Touchpad → **Three-finger gestures** (or **Four-finger gestures**) → **Swipes** to **Nothing**. wingspan then takes them:

| Swipe | What happens |
|---|---|
| Left or right | The next space of the screen under the pointer |
| Up | [Mission Control](mission-control.md) |
| Down | App Exposé |
| The opposite way | Closes them again |

Windows gives programs no documented way to hold back a swipe it acts on itself, so wingspan takes only those set to **Nothing**. With **Custom**, set each direction to **Nothing**. wingspan never changes this setting for you. While wingspan is paused, these swipes do nothing.

## Ctrl and an arrow, as on a Mac

wingspan switches spaces with `Win+Ctrl+←` and `Win+Ctrl+→`. The [Keyboard Manager](https://learn.microsoft.com/en-us/windows/powertoys/keyboard-manager) in Microsoft PowerToys can remap `Ctrl+←` and `Ctrl+→` to those.

Many Windows apps use `Ctrl+←` and `Ctrl+→` to jump a word at a time, which a remap takes away.

## Hide the taskbar everywhere

You don't need this for full screen, where wingspan hides the taskbar already. To hide it on normal spaces too: Settings → Personalization → Taskbar → Taskbar behaviors → **Automatically hide the taskbar**. wingspan then leaves the taskbar to Windows.

## Keep the motion on

Keep **Mac-style** in the [tray](settings.md#animation), and **Animation effects** on under Settings → Accessibility → Visual effects.
