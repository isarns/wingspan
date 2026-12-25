# Full screen and Fill

The maximize button takes a window full screen on a space of its own. A double-click on the title bar fills the screen and stays where it is. Both work as they do on a Mac.

## Go full screen

Press the maximize button, press `Win+↑`, or pick **Maximize** in the menu you get by right-clicking the title bar.

- The window gets a new space, right of the one its screen shows, and that screen goes there. The other screens do not change.
- It covers the whole screen. That screen's taskbar goes behind it, and a standard Windows title bar is hidden ([some apps keep theirs](#the-title-bar)).
- [Mission Control](mission-control.md) shows the new space with the app's name.
- Several windows can be full screen at once, each on its own space. Leave them in any order.

## Leave full screen

Press the maximize button again, double-click the title bar, or press `Win+↓`. The window goes back to the space it came from, at its old place and size, and its own space is removed. If you were looking at it, you go back with it.

- **Close it, or hide it to the tray:** its space is removed. If you were looking at it, you go back to where the window came from.
- **Minimize it:** the screen shows the space the window came from. The window keeps its own space: restore it, or go there by key, and it is back.
- **Move or resize it:** its full screen ends. Resized, it stays as you left it. Dragged, or sent to another screen (`Win+Shift+←`), it takes its old size there.

An app that changes its own size for a moment stays full screen. `Win+↑` does nothing on a full-screen window.

## The title bar

Rest the pointer at the top edge of the screen for about 0.3 seconds and the title bar slides down. Move away and it slides back up after about 0.3 seconds.

- It stays while a mouse button is held or a menu is open.
- It shows at once when you open the window's own menu bar or system menu (`Alt`, `Alt+Space`), but not for a right-click menu.
- Each screen's top edge shows only the full-screen window on that screen.
- With **Animation** set to **Off** it appears and goes at once.

Chrome, Edge, VS Code, File Explorer, Notepad and other apps that draw their own title bar keep it on screen, and the top edge does nothing to them. If wingspan quits or crashes, the title bar comes back.

## The taskbar

Rest the pointer on the bottom edge for half a second and the taskbar pops up over the window. Move off it and it goes again after about 0.3 seconds. The window keeps its size (one with a hidden title bar gives up its bottom pixel row meanwhile).

- Only the screen with the full-screen window hides its taskbar.
- The taskbar stays up while Start, search, quick settings, the notification centre, the hidden icons or a jump list is open from it.
- The bottom edge does nothing while Mission Control is open.
- It comes back when the screen shows a normal space again, or when the window leaves full screen or closes.
- wingspan never leaves it hidden: quitting puts it back at once, and after a crash it comes back by itself, at the latest when wingspan starts again.

## Fill: big, but on the same space

Double-click the title bar, or drag the window to the top of the screen. The window covers the screen it is on, apart from the taskbar, with no gaps, and stays on its space.

- **Double-click again** and it goes back to the size it had. After a drag, that is where the drag began; after a snap, its size before the snap.
- **Drag it by its title bar** and it gets its old size back around the pointer.
- **Its maximize button** still takes it full screen, because a filled window is not maximized.
- **A snapped window** fills too, at the first double-click.

If Windows has already begun the move (you held the button still for about half a second first, or the title bar is a separate window, as in File Explorer), the window moves at full size and gets its size back when you let go, unless you snapped it or pressed `Esc`. A window with no size to give back moves at full size.

**Windows that open maximized** are filled instead, because the app remembered it. So is a window that maximizes itself within about a second of opening, or that is maximized when wingspan starts. Double-click its title bar for its normal size.

## Videos, F11, games and slide shows

A window that covers its whole screen by itself gets a space of its own after half a second, and goes back to the space it came from when that ends. wingspan never changes its size, and `Win+↓` stays the app's. A window that is full screen already keeps its space.

## New windows while you are in full screen

- **Another app's window** opens on the screen's normal space, and you go there with it once it is in front. One that opens behind waits there until you bring it to the front.
- **A new window of the same app** (File → New Window, say) goes full screen on a space of its own, right after the one you were on. Leaving full screen takes it to the normal space.
- **A window that belongs to another window** goes where that one is.
- **Dialogs, tool windows and popups** stay where they open. So do the app's fixed-size windows (About, settings, a login), the windows of excluded apps and of programs running as administrator, and every window while wingspan is paused.

## What does not go full screen

- A Fill, or a window that opens maximized. It is filled instead.
- Windows of programs running as administrator. They are not filled either. They hide and show with their space like any other window.
- Apps on the [exclusion list](settings.md#the-settings-file), and every window while wingspan is paused. They are not filled either. Windows that are already full screen still go back, and switching spaces keeps working.
- Overlays, screen savers and the screen dimmed for a screenshot.
- A window that covers its screen for less than half a second, or behind another window (until it comes in front), or did so before wingspan started.
- A window its app maximizes again within a second of a Fill. It stays maximized where it is. A click on its maximize button that soon still takes it full screen.
- A window that opens maximized before wingspan can tell which program it belongs to, as a Store app such as Settings can. It stays maximized.
- A window that maximizes itself after opening, while another window is in front.
- A maximize while Explorer is restarting.
