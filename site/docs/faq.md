# FAQ

## What does wingspan do?

It makes the maximize button on Windows 11 work like the green button on a Mac: the window goes full screen on a space of its own, right next to the one you were on. Press the button again and it comes back. It also gives each screen its own spaces, and replaces Task View with Mission Control.

## Is it free?

Yes. It is open source under the [MIT license](https://github.com/isarns/wingspan/blob/main/LICENSE).

## Which versions of Windows does it work on?

Windows 11 24H2 (build 26100.2605) or later. It does not work on Windows 10 or on older versions of Windows 11.

## Windows says "Windows protected your PC". Is it safe?

That message means the exe is not code-signed with a certificate Windows knows, not that something was found in it. Click **More info**, then **Run anyway**. Every release is signed with the project's own key, and you can [check your download](updates.md#check-a-download-yourself) or [build it yourself](https://github.com/isarns/wingspan/blob/main/CONTRIBUTING.md).

## Why won't it run with Smart App Control on?

Smart App Control blocks programs without a code-signing certificate and offers no way to allow one. See [Install](install.md#what-windows-says-the-first-time).

## Does it need administrator rights?

No. It also leaves the windows of programs that run as administrator alone.

## Does it send any data?

No telemetry. Once a day it asks GitHub whether a newer version is out, and you can turn that off. See [what it contacts](updates.md#what-it-contacts).

## Can I lose a window?

No window is closed when it is hidden, and there are several ways back. **Quit** shows every window. If wingspan crashes, a second small process shows them. **Show all windows** in the tray menu does it at any time. See [Your windows are never lost](spaces.md#your-windows-are-never-lost).

## Why are there two wingspan.exe in Task Manager?

The second one is the keeper. It waits, and if wingspan crashes it shows your hidden windows.

## How do I maximize a window without a new space?

Double-click its title bar, or drag it to the top of the screen. That is a [Fill](full-screen.md#fill-big-but-on-the-same-space): the window covers the screen, apart from the taskbar, and stays where it is.

## How do I keep it away from one app?

Click the tray icon, then **Excluded apps**, and tick the app. Its windows maximize as in plain Windows.

## Can I pause it?

Yes. Turn off **On** in the tray panel. Maximize and `Win+Tab` then work as in plain Windows.

## Does it work with games and videos?

A video, `F11`, a slide show or a game in a borderless window gets a space of its own while it is full screen, and goes back when it ends. wingspan never changes its size. If a game does not like it, exclude it.

## Can I use Ctrl and an arrow, as on my Mac?

Yes, with a remap in PowerToys. See [Mac-like setup](mac-setup.md#ctrl-and-an-arrow-as-on-a-mac).

## Do touchpad swipes work?

Yes, after you set Windows' own swipe to **Nothing**. See [Touchpad swipes](mac-setup.md#touchpad-swipes).

## Can I still use Windows' virtual desktops?

wingspan turns them into spaces when it starts. If you make a new one with `Win+Ctrl+D` and go there, wingspan stands aside until you come back.

## Does it do Split View or tiling?

No. Windows' own Snap still works for windows side by side.

## How is it different from MaximizeToVirtualDesktop?

[MaximizeToVirtualDesktop](https://github.com/shanselman/MaximizeToVirtualDesktop) has the same green-button idea and works on every version of Windows 11. You trigger it with a hotkey or `Shift` and a click on the maximize button, and it uses Windows' virtual desktops, which switch all screens together. wingspan works from the plain maximize button, switches each screen on its own, and adds Fill and Mission Control.

## Will a Windows update break it?

Sometimes, yes. wingspan uses a part of Windows that Microsoft does not document and changes a few times a year. wingspan then goes idle, your windows stay as they are, and a wingspan update brings it back. See [Known limits](limits.md).

## How do I remove it?

Untick **Start at login**, pick **Quit**, and delete two folders. See [Remove wingspan](install.md#remove-wingspan).

## Is it made by Apple or Microsoft?

Neither. wingspan is an independent project. Mac, macOS and Mission Control are trademarks of Apple Inc. Windows is a trademark of the Microsoft group of companies.
