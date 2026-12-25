# Spaces and screens

A space is a set of windows on one screen. Each screen starts with one space and shows one at a time. wingspan hides the windows of the others.

## Switch spaces

`Win+Ctrl+←` and `Win+Ctrl+→` show the next space on the screen under the pointer. The other screens stay as they are. At the end of the row nothing happens.

On a touchpad you can swipe instead, once Windows lets go of the gesture: see [Mac-like setup](mac-setup.md#touchpad-swipes).

## Pick a window on another space

Hidden windows stay in the taskbar and in `Alt+Tab`. Pick one, or let its app bring it to the front, and its screen goes to its space.

As on a Mac, that space moves next to the one you were on, so the spaces you use together lie side by side. A space already next to it stays where it is, and so does the first one if a full screen would come first. The keys and Mission Control never change the order.

## Take a window along

Hold a window by its title bar and press `Win+Ctrl+←` or `Win+Ctrl+→`: it comes along to the next space, a dialog together with the window it belongs to. It does not go onto a full-screen space.

You can also drag its card in [Mission Control](mission-control.md#move-windows-between-spaces) to another desktop, to **+** for a new one, or to another screen.

## More than one screen

- Every screen has its own spaces and switches on its own.
- **Plug in a new screen:** it gets one space.
- **Unplug a screen:** its windows show on the main screen, in the space shown there, and its full screens at their old size.
- **Plug it in again** at the same port and it gets its spaces back as they were, with their windows and full screens. A window you moved to another space meanwhile stays there.

## Your windows are never lost

- **Quit** shows every hidden window. Windows that were full screen come back maximized; restore one for its old size. A minimized one stays minimized. An update, signing out and shutting down do the same, so you can see the save prompts of hidden apps.
- **A crash** is covered by a second small wingspan process, the keeper, which shows the windows instead. That is why Task Manager lists two `wingspan.exe`.
- **Before it hides a window**, wingspan writes that down in `%LOCALAPPDATA%\wingspan\cloaked.txt`, so the next start can show it too.
- **When Explorer restarts**, wingspan shows every window and carries on with one space per screen.
- **Show all windows** in the tray panel or menu does it at any time.

## Windows' own virtual desktops

wingspan does everything on one Windows desktop, so Windows' Task View shows one. If there are others when wingspan starts, it asks first. **Continue** turns them into spaces, with their windows, and removes them. **Quit** closes wingspan and leaves them alone. See [Install](install.md#if-you-use-windows-virtual-desktops).

If you make a new one later (`Win+Ctrl+D`) and go there, wingspan stands aside until you come back: the maximize button works as in plain Windows, and `Win+Ctrl+←/→` switch Windows desktops. The next start asks about it.
