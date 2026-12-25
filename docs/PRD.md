# wingspan — PRD

2026-12-06 · ready for build · owner: `isarns`

## 1. What and why

**wingspan brings the Mac green-button habit to Windows 11.** Maximize a window with its maximize button (or `Win+↑`) and it goes full screen on its own space, growing into it the way a Mac window grows into its own Space; a double-click on its title bar or a drag to the top of the screen fills the screen instead, as on a Mac. Leave full screen or close it and everything goes back: the window returns to where it came from and its space disappears. Each screen has its own spaces and switches on its own.

The owner uses a Mac daily and wants the same habit on their Windows PC. They tried Scott Hanselman's MaximizeToVirtualDesktop and rejected it: it needs a special key combination to trigger and did not feel intuitive. wingspan is the version with **nothing to learn**: it works the moment it runs, with no hotkey and no setup. Settings exist, but nobody should need them.

## 2. North star: copy the Mac

**macOS is the reference.** Where this PRD is silent, do what the Mac does with the green button, Fill and Spaces, unless a row below says otherwise. The reference is the owner's Mac: macOS 26 with every window setting at its default except **Tiled windows have margins**, which is off. The owner has a Mac and can check or record any behaviour on request.

| On the Mac | wingspan on Windows | Status |
|---|---|---|
| Green button, `Fn+F` or `Ctrl+Cmd+F`: the window goes full screen in its own Space | The maximize button, `Win+↑`, the window menu's Maximize or the app's own maximize: the window goes full screen on its own space, covering its whole screen | Match (M8) |
| Double-click the title bar: Fill. The window fills the screen, edge to edge, and stays on its space | Double-click the title bar: Fill. The window stays a normal window sized to its screen's work area, so its maximize button still goes full screen | Match (M7) |
| Double-click a filled window: back to its previous size | Same | Match (M7) |
| Drag a filled window by its title bar: old size back around the pointer | Same | Match (M7.1) |
| Drag a window to the menu bar: Fill | Drag it to the top edge of the screen: Fill | Match (M7) |
| Windows open at their last size; nothing opens "maximized" | A window that opens maximized (the app remembered it) opens filled, and so does one that is maximized when wingspan starts | Match (M7). Replaces "by hand only" (owner, 2026-12-18) |
| The new Space is right next to where you were | The new space is right of the one its screen shows | Match (M8) |
| The Space is labelled with the app | Mission Control's bar names a full-screen space after its app | Match (M10) |
| Leave full screen or close: back where you were, Space gone | The maximize button again, a title bar double-click, `Win+↓` or close: back on the space it came from, its own space gone | Match (M8) |
| One motion: the window grows into its Space, and shrinks back out | Custom-drawn animation that does the same | Target: match. The owner judges (M4) |
| `Ctrl+←/→`, Mission Control, trackpad swipe | `Win+Ctrl+←/→` switches the screen under the pointer; the owner remaps keys with PowerToys | Keys: match (M8). Mission Control: wingspan's own overview on every screen (M10): `Win+Tab`, `Win+Ctrl+↑`, the swipe up and the Task View button open it (the last two show Task View for a moment first); `Win+Ctrl+↓` opens App Exposé (README). A click on another space in the bar slides the screen there, as on the Mac. Three- and four-finger swipes: match for those Windows has set to "Nothing" (raw input: left and right switch the space, up Mission Control, down App Exposé); Windows documents no way to hold back the others, so they stay its own |
| Dock and `Cmd+Tab` span all Spaces | The taskbar and `Alt+Tab` list every window. Picking a hidden one switches its screen to its space. No Windows setting is needed | Match (M8) |
| Full screen hides the menu bar and Dock | On a full-screen space, the title bar scrolls away above the screen edge while the window grows, and that screen's taskbar goes behind the window; the pointer at the top edge slides the title bar down, and resting on the bottom edge it brings the taskbar back (it pops in, no slide) | Match (M9, M11). Apps that draw their own title bar (Chrome, Edge, VS Code, File Explorer) keep it on screen, as Chrome and VS Code do on the owner's Mac. Known limits, while the title bar shows: the content moves down, where the Mac covers it, and the taskbar shows too, where the Mac keeps the Dock away |
| Each display has its own Spaces | Each screen has its own spaces and switches on its own | Done (M8) |
| A full-screen Space holds only that app; opening another app takes you back to a desktop | A new window of another app moves to its screen's normal space and you go with it once it is in front; a new main window of the full-screen app gets its own full-screen space; dialogs and its fixed-size windows stay, and an owned window goes with its owner | Match (M9) |
| Split View: two apps share one full-screen Space | Nothing like it | Dropped by the owner (2026-12-19) |

## 3. Scope

**In, all required before the first public version**

- Every normal way to maximize is handled: the maximize button and `Win+↑` go full screen on the window's own space; a double-click on the title bar and a drag to the top edge fill the screen (rule 9).
- Leaving full screen or closing undoes it completely.
- Each screen has its own spaces and switches on its own. Nothing is ever lost: a journal, a keeper process and **Show all windows** bring every hidden window back.
- A custom-drawn, Mac-style animation in and out.
- Tray icon.
- Settings.
- Exclusion list: apps that never get their own space.
- Start at login.
- Update from inside the app, installed only when the user says OK.
- README and a GitHub Pages site.

**Out**

- New hotkeys. wingspan only answers Windows' own `Win+Ctrl+←/→`, and `Win+↓` and `Win+↑` on a full-screen window.
- Windows 10, and Windows 11 older than 24H2 build 26100.2605.
- Changing the size or style of a window that made itself full screen (F11, games, video). It gets a space (rule 5), no more.
- Changing the user's Windows settings.
- Telemetry of any kind.

**Must never happen**

- A trigger the user has to learn.
- A lost or stranded window. On any failure the window stays where it is, simply maximized.
- A window hidden by wingspan after it quits, crashes, or Explorer restarts.
- Leftover empty spaces or desktops piling up day after day.
- An update installed without the user's click, or without its signature being verified.
- The animation, tray, settings or updater breaking the core behaviour. Each of them fails quietly and the core carries on.

## 4. Core behaviour

Terms: a **space** is a set of windows on one screen. Each screen has an ordered list of spaces, a normal one first, and shows one of them; wingspan hides the windows of the others. All of it happens on one Windows desktop. **Home** is the space a window was on when it went full screen. A **full-screen space** is the temporary one made for it. **Full screen** is rule 1: a normal window, not maximized, whose visible frame covers its whole monitor, on its own full-screen space right of the one shown. A window is **tracked** while it is full screen, until rule 2, 3 or 6 ends it. **Filled** is rule 9: a normal window that wingspan filled, known by a flag wingspan sets then and clears when the window is moved or resized off that frame, or dragged away. A **Fill gesture** is a double-click on a window's title bar, or a drag of it let go at the top edge of a monitor. It applies to that window's next maximize within `GESTURE_WINDOW` (3 s), however slow the app, and the first change of the window's maximized state after it spends it. A window is **opening** for `OPEN_GRACE` (1 s) after wingspan first sees it.

1. **Maximize: full screen.** wingspan is enabled, and a window that is the foreground window, top-level, not tracked and not excluded changes from not-maximized to maximized, and rule 9 does not take it (the maximize button, `Win+↑`, the window menu's Maximize, the app's own maximize, any maximize wingspan cannot tie to a Fill gesture):
   - make it a normal window that covers its whole monitor (`rcMonitor`), remembering its old place
   - make its full-screen space, immediately to the right of the one its screen shows, and move the window there
   - show that space on that screen, with the chosen animation. No other screen changes
   - start tracking: window → (home, full-screen space, old place)
2. **Leave.** A tracked window is maximized again (its maximize button, a title bar double-click, the app itself) or gets `Win+↓` while in front: put it back at exactly its old place on home, show home with the chosen animation if its own space was shown, remove its space, stop tracking. Other windows on its space go home with it. A maximize less than `FILL_SETTLE` (1 s) after the enter that follows no press on the window is the app fighting it: do nothing. `Win+↑` on a full-screen window does nothing.
3. **Close.** A tracked window is destroyed or hidden (hide-to-tray apps hide instead of closing): show home if its own space was shown, remove that space, stop tracking.
4. **Minimize.** A tracked window is minimized: keep tracking it and keep its space, but if that space is shown, show home, so no empty space is left on the screen (the Mac has no minimize in full screen). It does not matter when wingspan notices: at the end of an animation or on the way back from another Windows desktop too. A home that is itself a minimized full screen is passed, for where that one came from, in the end the normal space; a leave goes the same way. Restored, it is followed back to its space; its space shown again by key, from Mission Control or by picking another window on it restores it, and is left again if it does not come back within a second. It comes back active only if it is in front already: another window picked there stays over it, and Mission Control stays open.
5. **Fullscreen.** A tracked window that covers its whole monitor counts as still maximized: do nothing. This stops a browser being thrown home when a video goes fullscreen.
   - **By itself.** An untracked window that covers exactly its whole monitor, with no caption, for `OWN_SETTLE` (500 ms) and is in front (a browser's video, F11, a game or slide show in a borderless window) gets a full-screen space of its own as in rule 1, at once and with no animation, since it covers the screen already. On the owner's Mac a video takes Chrome's whole window to a Space of its own. wingspan never changes its size, style or place, so it has no old place, hides no title bar and takes no `Win+↓`.
   - **Told from a maximize or a Fill.** Where no taskbar takes room, all three are the same rectangle. There a window that has given up its title bar is full screen by itself; one that never had one and is maximized is just maximized (rule 1), and filled, just filled. Dropped from a Fill in the window's first second (`OPEN_GRACE`), the title bar does not count: its app is taking over its frame. Windows says maximized a moment before the window has grown, so one without a title bar is decided once it has, or after `GROW_WAIT` (150 ms).
   - It ends when the window no longer covers its monitor, give or take a pixel (Chromium gives up its bottom row while another window on that monitor has the focus; looked at twice, `RESTORE_SETTLE` apart), closes, or is on another screen: its space goes and the window stays as its app has it, on the space it came from. On another screen it gets a new one there. Rule 4 holds for it. **Show all windows** and Mission Control's exit button take the space away and leave the window full screen; it gets none again until its next time.
   - **Not for** excluded apps, tool windows, the desktop, a window clicks go through, or one covering its screen when wingspan starts. A window never seen smaller must also have a taskbar button, not look like an overlay (layered, or always on top and drawn by the compositor), and not be Explorer's, a screen saver's or the screenshot tool's.
6. **Reality disagrees.** The window no longer covers its monitor, or is on another one: full screen ends and nothing is put back. Resized, it stays as it is. Moved at full size, or to another screen, it takes its old size where it now is, and on another screen it joins the space shown there. Home is gone: the normal space to the left stands in.
7. **Startup.** In this order, at every start, after an update or a crash too:
   - **Journal.** Show every window an earlier wingspan left hidden.
   - **Fold in old Windows desktops, once the user agrees.** With more than one desktop, a message box says what goes and what stays, with **Continue** and **Quit** (the default). It comes at every start, sign-in, update and hand-over included; until it is answered wingspan does nothing. Quit exits with no desktop or window touched. After Continue, in Task View order, each other Windows desktop becomes a normal space on every screen. One that carries the wingspan marker (made before M8) and holds one maximized window becomes that window's full-screen space. The windows move to the current desktop and the other desktops are removed.
   - **Windows open now** join the space shown on their screen, and every one that is maximized is filled as if it had just opened (rule 9). Full screens folded in stay full screen, and a window the journal maximized back stays maximized. A window stays maximized while wingspan is paused or if it is excluded.
8. **Leaving.**
   - **Every window shown.** Quit, an update, sign-out, shutdown, an Explorer restart and **Show all windows** all do the same: show every hidden window, make each full-screen window maximized with its old place as its restore size (a minimized one stays minimized and restores to it), and leave one space per screen. At sign-out wingspan asks to go first, so the save prompts of hidden apps can be seen.
   - **Crash or kill:** the keeper, a second wingspan process that waits for the first to end, does the same from the journal. It looks again for five seconds before it lets go of the journal, because Explorer can still carry out a hide that wingspan had stopped waiting for. If the keeper is gone too, rule 7 does it at the next start.
   - **Explorer restart:** the new Explorer needs a few seconds before it shows windows again. wingspan tries each second for 30 s, then every 30 s. Until it is done, or the 30 s are over, a maximize stays a maximize.
9. **Fill.** wingspan is enabled, and a window that is top-level, not tracked and not excluded opens maximized, maximizes while opening (in front or not), or maximizes after a Fill gesture as the foreground window:
   - make it a normal window, not maximized, whose visible frame is its monitor's work area: edge to edge, no margins, as on the owner's Mac. It stays on its space, nothing switches, and it is not tracked. Its maximize button then goes full screen (rule 1).
   - remember where it was: the frame it had before; for a window that opened maximized or was dragged to the top, its normal place exactly as Windows holds it (after a drag, where the drag began). A Fill gesture on a filled window (or one whose frame is still the work area) puts that back.
   - a snapped window: Windows only ends the snap at the first double-click on its title bar, so wingspan asks for the maximize itself once the snap has ended, and fills. Newer builds (seen on 26300) maximize it at once. Its next double-click puts back the size from before the snap, as Windows gave it.
   - never wait on the app: the new placement is posted to the window, so a busy or hung app holds up nothing else
   - **Drag away (M7.1-R1).** The first title-bar drag of a filled window gives back the size it remembered, around the pointer: the pointer keeps its fraction along the title bar and its distance from the top edge, and the window is placed inside its monitor, cut to the work area if larger. A remembered size within a pixel of the work area is not resized. A filled window with no remembered size moves at full size: that is a window whose own normal size is the work area, so there is nothing to give back. A press that does not move past the drag distance changes nothing. The window is then dragged as normal and is no longer filled; dragging it to the top edge fills it again. A press held still about half a second before the drag, and a title bar that is a separate window (File Explorer), move the window at full size, because Windows' own move runs already and would undo a resize: it gets its size back when it is let go, its title still under the pointer, unless Windows snapped or maximized it or the drag was cancelled.
   - **Left alone,** so Windows' maximize stands: a maximize less than `FILL_SETTLE` (1 s) after a Fill that is not a new Fill gesture and follows no press on the window (the app fighting the Fill; a click on its maximize button that soon is the user's, so rule 1 takes it); an opening window whose program wingspan cannot name yet (a Store app such as Settings can be one), since it may be an excluded app.
   - **No mouse hook:** if the hook that sees Fill gestures cannot be set, every maximize by hand is full screen, and the log says `fill: hook unavailable`. Windows removes a hook that answers too slowly without telling anyone: when the pointer moves and the hook saw nothing for a few seconds, wingspan sets it again and logs `fill: hook lost; set again`. It also sets it again after the session is unlocked and after the PC resumes. If setting it again fails, wingspan tries again at each 3-second check after the pointer has moved, logs the failure once and `fill: hook set again after N tries` when it works.
10. **Taskbar on a full-screen space.** While a screen shows a full-screen space, wingspan marks that space's window as full screen for Explorer (`ITaskbarList2::MarkFullscreenWindow`), and Explorer's own rule puts that screen's taskbar, and only that one, behind the window. No taskbar setting is changed (no `ABM_SETSTATE`), and the window is never moved for it; its size changes only by the reveal's one pixel (below).
    - **Only the window shown is marked.** It is unmarked as soon as its space stops being shown, it closes, or its screen goes away, and the taskbar comes back. Every call to Explorer runs on a worker thread, never on the main thread. If that thread cannot start, the taskbar stays as it is without wingspan.
    - **Reveal:** the pointer resting on the screen's bottom pixel row for `DWELL` (500 ms) unmarks the window, and the taskbar pops back over it, with no slide. A window whose title bar wingspan placed (M11) gives up its bottom pixel row until the reveal ends, so it does not cover the whole screen meanwhile. It goes behind again `HIDE_AFTER` (300 ms) after the pointer has left both the taskbar and that row. The pointer is polled every `POLL` (30 ms), and only while a screen shows a full-screen space; a pointer that only crosses the edge shows nothing, and so does any pointer there while Mission Control is open.
    - **Kept up:** a revealed taskbar stays while the foreground window is a shell surface opened from it (Start, search, quick settings, the notification centre, the hidden icons, a jump list or the taskbar itself; `dock::keeps_taskbar`) or a wingspan window. After Start or a jump list closes, the focus stays on the taskbar, so it stays up until the full-screen window is in front again.
    - **Auto-hide is left to Windows:** if the user's taskbar hides automatically (read with `ABM_GETSTATE`, never written), wingspan neither marks nor reveals.
    - **Apps that say "never full screen".** Notepad and File Explorer draw their own title bar and carry the window property `NonRudeHWND`, with which Explorer ignores the mark. wingspan takes that property, and nothing else, off the window just before the mark and puts it back with its old value just before the unmark. It stays off while the taskbar is revealed. If the app sets it again in full screen, the next mark or the window's next move takes it off again; a value the app has set by the unmark stays. A window in its own full screen (F11 in File Explorer) doesn't get it back from wingspan, since the app sets it itself when that ends. If Windows refuses the change, wingspan logs it once and only marks.
    - **Never left hidden.** Before each mark, a line naming the window, its process and the value of its `NonRudeHWND`, if it has one, goes into `%LOCALAPPDATA%\wingspan\taskbar.journal`; it is removed once the unmark has taken. Quit unmarks every window before anything else. After a crash, the keeper replays the journal, and so does every start: each line's window gets its property back and is unmarked, but only if it still exists and belongs to that process.
    - **Explorer restarts:** a new Explorer forgets every mark, but wingspan then shows every window (M8), so no full-screen space is left and the taskbar is back. A `TaskbarCreated` from the same Explorer (no restart) makes wingspan mark the shown windows again at once and every 5 s for a minute.
11. **New windows on a full-screen space.** wingspan is enabled and sees a new window, not excluded and not of a program running as administrator, appear on a screen that shows a full-screen space. Windows already open when wingspan starts are not new.
    - **A main window** is unowned, not a tool window, not a dialog (class `#32770` or a modal frame), and has a caption or a resizable frame with a maximize box (apps that draw their own title bar). An owned window joins its owner's space, and is never given a full screen of its own here. Every other window stays on the full-screen space: dialogs, tool windows and popups.
    - **Another app's main window** moves to the screen's normal space, the nearest one left of the space shown. If it is the foreground window at that moment, the screen shows the normal space at once, with no animation, and the window keeps the focus. If not, it waits there, and the screen switches when it comes in front; a window that never comes in front stays there quietly, as the Mac changes Spaces only when an app is activated.
    - **The full-screen app's own new main window** (the same program file; a Store app's frame counts as the app inside it) goes full screen on its own new space, right after the one shown, and the screen goes there with the chosen animation. This wins over the open-big Fill (rule 9). Leaving full screen takes it to the normal space. If it cannot go full screen, the screen shows the normal space with the window on it. A fixed-size one (no resizable frame or no maximize box: About, settings, a login) stays small on the full-screen space.

Notes:

- **Opens filled.** A window that opens already maximized (the app remembered its state) is filled (rule 9), never given its own space: on the Mac, windows open at their last size. The owner decided this on 2026-12-18, replacing "by hand only".
- **Foreground only.** A maximize the user performs always happens on the foreground window, so background windows that maximize themselves can never drag the user to another space. An opening window is filled in front or not, since a Fill switches nothing.
- **Paused** (Enabled unticked): rules 1 and 9 never fire. Windows already tracked still follow rules 2 to 6, and switching by key or by picking a window keeps working.
- **Which windows.** A space holds the windows `Alt+Tab` lists, and the dialogs of each go where it goes. A new window joins the space its screen shows; on a full-screen one, rule 11 decides. Excluded apps never go full screen, but hide and show with their space like any other.
- **Switching.** `Win+Ctrl+←/→` shows the next space on the screen under the pointer. A window held by its title bar meanwhile goes along to a normal space, with no slide under it; one that belongs to another window takes that one and its whole family along, as its card does in Mission Control. A hidden window that comes in front or is shown by someone else (the taskbar, `Alt+Tab`, Task View, the app itself) is followed: its screen shows its space. That space moves right after the one that was shown (the Mac's "Automatically rearrange Spaces based on most recent use", on by default), unless it lies next to it already or a full screen would come first; the keys and Mission Control never reorder. The focus moves to the space being shown before anything is hidden. It goes to the window last used there, if it can still take keys: a small one over the full screen as well as the full screen itself, and not one that is merely always on top.
- **Hiding.** Before wingspan hides a window it writes it to the journal. No journal written: nothing is hidden and the switch does not happen. Every kind of window tested can be hidden this way (Store, WinUI and administrator ones too), so there is no second way to hide. A window Windows refuses to hide stays visible, and the log says `cloak failed`. A call Explorer does not answer within two seconds is cancelled and made again once it answers, because Explorer may or may not have carried it out; till that is known, the window stays in the journal.
- **Owned windows.** A window that belongs to another one goes full screen like any other and goes back to the space its owner is on by then. Windows hides and shows an owned window with its owner, so while one is full screen, its owner is not hidden on any full-screen space of that screen: it lies behind the full screen. A window Windows shows only because its owner was shown is hidden again, never followed; one that comes in front is. The dialogs of an owned full-screen window stay with it. An owner on another screen hides with its own space there, and its window with it.
- **Away.** While the user is on a Windows desktop they made themselves, wingspan stands aside: no full screen, no following, and `Win+Ctrl+←/→` goes to Windows. It carries on when they come back. A window moved to such a desktop leaves its space once the user goes to that desktop. The next start asks about that desktop (rule 7).
- **Screens.** A screen that is plugged in gets one normal space. The windows of one that is unplugged join the space shown on the primary screen (the normal space nearest it, if that is a full screen), and its full screens end at their old size. Those Windows minimized as the screen went are shown again, not activated; one the user had minimized stays so. As on a Mac, the spaces come back with their screen (the same monitor at the same port, by its device interface name) for as long as wingspan runs: in their old order, the same one shown, each window where it stood, the full screens full screen again. A window moved to another space meanwhile stays there, and one that cannot be moved or covered again stays in view as a normal window. At another resolution or scaling a full screen fits its screen again, a minimized one once it is restored. A window sent to a screen that shows a full screen goes to the normal space nearest it.
- **Windows refuses a step** (for example the window belongs to a program running as administrator): undo what was done so far, stop, leave the window maximized where it is. A Fill that fails is logged, and the window stays maximized too.
- **Hidden API unreachable** (the shell's cloak does not answer, typically after a Windows feature update): write one line to the log, show it in the tray tooltip, and sit idle. Look again every ten seconds, or every three while Explorer is busy or has just started. Maximize then behaves as stock Windows. No crash loop, no dialogs.

## 5. Animation

**Goal:** entering looks like the Mac. In one continuous motion the window grows from where it was until it fills the screen, and the user ends up on its own space. Leaving is the reverse: it shrinks back into its old place on home. No flash, no double image, no stutter. Duration and easing are copied from a screen recording of the Mac, which the owner supplies.

**Three modes, chosen in settings:**

- **Mac-style** (custom-drawn). The default.
- **Slide.** wingspan's own slide of the one screen that switches (M8), made of live window thumbnails. It replaced Windows' desktop slide.
- **Off.** Instant.

**Mac-style, starting point for the builder.** This is a candidate to evaluate, not a mandate:

- A borderless, click-through, always-on-top overlay window covering the window's monitor. wingspan never hides it, so it stays visible across the switch.
- Live window thumbnails from the compositor (`DwmRegisterThumbnail`) drawn on the overlay and animated frame by frame from the window's restored rectangle to the full monitor, in step with the compositor.
- Under the overlay, do the real work with instant calls: cover the monitor with the window, make its space, show and hide windows. Take the overlay away last, once Windows' own fade of the covered window is over: before that the desktop shows through it.
- If thumbnails cannot look right, the next candidate is window capture plus composition visuals.

**Known hard part:** wingspan only learns about a maximize after Windows has started its own maximize animation. Stopping the two from showing together is the main problem to solve.

**Hard rules:**

- A failure anywhere in the animation skips it and does the instant path. So does one that is not on screen within a second. Once it is on screen, it is gone within a second on top of its own length, whatever happens.
- Only the monitor that switches is animated. The others do not switch. Each screen has an overlay and an animation thread of its own, so two screens slide at the same time; a new animation ends only the one on its own screen.
- **The owner judges, from the PC.** They send screen recordings of each test build; compare them with the Mac recording frame by frame.

**Slide, how (M8):** the overlay comes up showing the old space, which slides out at once as the new one slides in on the Mac's measured curve (417 ms; 500 ms on a Mac-style leave). The windows are hidden and shown beneath it meanwhile; if that takes longer than the slide, its last frame stays until it is done. Only where a window is resized under the slide (enter, leave and close with `Slide`) does it wait for the switch first. `Slide` uses it for the keys, for following a window, and for enter, leave and close. A full screen that ends because its window was moved or resized, and **Show all windows**, are instant in every mode. `Mac-style` uses it for the keys (`Win+↓` too), for following a window and for a close, runs the grow over it on enter, and slides home back in on leave. Both start with the overlay's first frame. The grow follows the Mac's curve from the moment of the maximize: black covers the rest of the screen, so Windows' own maximize animation is not seen beneath. On leave the live window shrinks on the Mac's measured curve (474 ms) from the whole screen to its old place, over home sliding in; the switch is made beneath. If the overlay is not up within a second, the switch is instant. With Windows' animation effects off, every switch is instant.

## 6. Tray, settings, exclusions, start at login

**Settings live in the tray: a flyout on left click, and the same settings in a menu on right click or from the keyboard.**

The menu, on right click or when the icon is picked with the keyboard:

| Menu item | What it does |
|---|---|
| wingspan vX.Y.Z | Label only |
| Enabled | Tick to run, untick to pause |
| Animation ▸ | Mac-style / Slide / Off |
| Excluded apps ▸ | Apps wingspan has seen recently, tick to exclude. Plus "Edit list…" |
| Start at login | Tick or untick |
| Updates ▸ | Check automatically (tick or untick) / Check now |
| Update to vX.Y.Z… | Shown only when a newer version exists. Bold; greyed while it installs |
| Open log | |
| Show all windows | Rule 8, and wingspan runs on |
| Quit wingspan | Rule 8 |

The flyout, on left click, runs the same commands:

| Flyout part | What it does |
|---|---|
| Header | Logo, name, version. An "Update to X.Y.Z" button only when a newer version exists, greyed while it installs |
| Enabled | Switch, as in the menu |
| Animation | Mac-style / Slide / Off, side by side |
| Excluded apps | Shows how many apps are excluded; opens the menu's Excluded apps list |
| Start at login, Check for updates | Switches. Start at login shows a pending switch while its change runs |
| Show all windows · Settings · Docs | Settings opens the settings file, as the menu's "Edit list…" does. Docs opens the website's docs in the browser |
| Check now · Open log · Quit | As in the menu |

- Switches and the animation choice apply at once and the flyout stays open. The buttons close it, and so do `Esc` and a click elsewhere. Keyboard: `Tab` and `Shift+Tab` move, `Space` or `Enter` acts, `←` and `→` pick the animation.
- While wingspan sits idle (section 4, hidden API unreachable), a line under the header says so.
- The flyout and the menu follow Windows mode (the taskbar's light or dark). The dark menu needs an undocumented uxtheme call; without it the menu stays light.
- With High Contrast on, or if the flyout cannot be made, a left click opens the menu.
- **Tray icon:** the logo, in four pictures. The first that applies wins: **problem** (an amber badge) while wingspan sits idle (section 4, hidden API unreachable), **paused** (greys) while Enabled is unticked, **update** (a green dot) while a newer version is offered, else **working** (the logo).
- **Storage:** one small, human-readable file under `%APPDATA%\wingspan\`. Changes from the tray apply at once. Hand edits are picked up without a restart.
- **Exclusions** match the program's file name (for example `game.exe`), ignoring case. An excluded app's windows are never given their own space, nor filled.
- **Start at login:** asked once, on first run, with a plain yes/no. After that it is set from the tray. When it is on, wingspan runs from a stable per-user folder (it copies itself there first) and is registered under the current user's `Run` registry key. No administrator rights.
- **One copy only:** named mutex; a second launch exits quietly.
- **Log:** `%TEMP%\wingspan.log`, cleared on each start.

## 7. Updates

- **Checking** is on by default and can be turned off. It happens at start and about once a day, and contacts only this project's GitHub Releases over HTTPS. Nothing about the user or the machine is sent.
- **When a newer version exists:** one tray notification, a green dot on the tray icon, the flyout's "Update to X.Y.Z" button and the "Update to vX.Y.Z…" menu item appear. Nothing is downloaded yet.
- **Only when the user clicks it:** download, **verify the signature against a public key built into wingspan**, swap the exe, restart. If verification fails, refuse, keep the current version, and say so.
- **Keep the previous exe** until the new one has started successfully, and roll back if it does not.
- **Release side:** the release workflow signs the exe with the project's signing key and also publishes a SHA-256 and a build provenance attestation. The signing key is created once by the owner and stored as a protected secret. The builder picks the smallest sound signature scheme.
- **Testing while the repo is private:** private release downloads need a login, so the update source must be overridable for tests.

A downloaded program that runs itself is the most dangerous thing wingspan does. Do not simplify the verification away.

## 8. Fixed decisions (do not reopen)

- **Rust, one program, no console window.**
- **One Windows desktop.** Spaces hide windows with the shell's cloak (`IApplicationView::SetCloak`, called through the raw vtable in `src/cloak.rs`). A cloaked window stays in the taskbar and `Alt+Tab`.
- **`winvd` crate**, pinned to an upstream commit, only to fold old Windows desktops in at start and to notice that the user is on another one. If it does not answer, those two are skipped and spaces work.
- **`windows` crate** for Win32, including the tray and the overlay. Its version must match the one `winvd` depends on (0.58 today), so both use the same window-handle type.
- **Static C runtime** (`+crt-static`), so the exe runs on a clean Windows install with nothing else to download.
- **Few dependencies.** Each one beyond those two needs a reason written next to it in `Cargo.toml`.
- **As small as this feature list allows.** A handful of files, each with one job, such as core decisions, spaces, the cloak, the keeper, tray and settings, animation, updates.
- **Detection by state, not by click:** a global `SetWinEventHook` for window location-change, hide and destroy events, plus a plain message loop. Keep the last known state of each top-level window and react to changes. A low-level mouse hook (`WH_MOUSE_LL`, on its own thread) notes Fill gestures, so a maximize can be told apart (rule 9). It also starts a drag-away's resize itself, asynchronously: it never waits for an app, and it does nothing else by itself.
- **A pure decision function** takes (enabled?, excluded?, tracked?, gone?, covering?, moved screen?, just entered?, was maximized?, maximized?, minimized?, fullscreen?, foreground?, opening?, Fill gesture?, just filled?) and returns one of: enter, fill, leave, forget, nothing. "Gone" means destroyed or hidden; "covering" means its frame still covers its monitor; "just entered" means it went full screen less than `FILL_SETTLE` ago, with no mouse press on it since; "just filled" means wingspan filled it less than `FILL_SETTLE` ago, with no mouse press on it since. It has unit tests and no Windows imports.
- **Tracking state in memory, plus the journal.** `%LOCALAPPDATA%\wingspan\cloaked.txt` lists every hidden window and every full-screen window's old place. It is replaced whole before each change that hides something, and removed when there is nothing to list. The marker in a desktop's name is kept only to recognise desktops made before M8.
- **MIT licence.**

Rejected, with reasons: an AutoHotkey script (needs AutoHotkey or two files, antivirus flags, no tests); C#/.NET with our own copies of the hidden interface tables (we would fix every Windows-update break ourselves, far larger exe); forking MaximizeToVirtualDesktop (about 122 KB of C# built around a different trigger).

## 9. Tooling (owner's instructions)

**Taskfile**

- A `Taskfile.yml` (go-task, schema `version: '3'`) is a **local convenience**: every developer action is a task. It does not have to run the same things as CI.
- Follow Task's current best practices and use its newest stable features. Read taskfile.dev and the latest release notes before changing it. At minimum: a `desc` on every public task, `task` with no arguments lists them, `sources` and `generates` so repeat runs skip finished work, `preconditions` with helpful messages for missing tools, `platforms` on OS-specific tasks, and `requires` or `internal` helpers wherever a task needs them.
- Tasks today: `fmt`, `fmt:check`, `lint`, `test`, `check` (type-check the Windows target), `build`, `lint:actions`, `release:check` (check a published release the way wingspan checks an update), `verify` (every local check before pushing), `hooks` and `site` (build the website and serve it for a local preview).

**GitHub Actions**

- **Workflows run the tools directly and never call Task.** Each check is its own job with its own status: format, Clippy, tests (Windows), build (Windows, uploads the exe), actionlint, zizmor.
- `actionlint` and `zizmor --pedantic` run on every push and pull request, once a week on a schedule, and locally through `task lint:actions`.
- **Both are installed fresh at their latest release on every CI run, not pinned.** A new zizmor release can therefore turn CI red with no change on our side. That is intended: the bar is zero findings on the latest version.
- **Zero findings from both.** zizmor covers workflows and `dependabot.yml`. No ignore comments and no ignore rules without the owner's approval for that specific finding.
- Expect to need, from the first commit: every action pinned to a full commit SHA with a version comment, `permissions: {}` at workflow level and least privilege per job, `persist-credentials: false` on checkout, no `${{ }}` expressions inside `run:` blocks (pass them through `env:`), concurrency groups, job timeouts.
- While the repo is private, code-scanning upload may be unavailable. Run zizmor so that any finding fails the job directly. When the repo goes public, consider also uploading zizmor's results to code scanning so findings show up as alerts.

**Dependabot (mandatory)**

- `cargo` **and** `github-actions` ecosystems, plus `rust-toolchain` for the pinned Rust version and `pre-commit` for the hook versions.
- Weekly schedule, grouped pull requests (minor and patch together, majors on their own), an explicit `cooldown`, a Conventional Commits prefix per ecosystem, Dependabot's default labels.
- Dependabot alerts and security updates switched on for the repo.
- CI must pass on Dependabot's pull requests, so the checks cannot depend on secrets.
- Rust comes from a pinned `rust-toolchain.toml`, which Dependabot bumps.
- Follow GitHub's current Dependabot guidance; read the options reference before changing the file.

**Pre-commit hooks**

- The `pre-commit` framework. `task hooks` installs them.
- On every commit: whitespace and file hygiene, valid YAML and TOML, actionlint, zizmor pedantic, Rust format check.
- On every push: Clippy and tests.
- Remote hooks are pinned to a commit SHA and bumped by Dependabot. Hooks call the tools directly, not Task. Never bypass them.

## 10. Working setup

- **Code is written on the owner's Mac. The Mac cannot run wingspan.** Ask before installing tools.
- **Commits are written as the owner:** Conventional Commits, the owner's GitHub no-reply address, no tool attribution and no co-author trailers. The same goes for pull requests, reviews and everything tracked in the repo.
- **Target machine:** the owner's PC, Windows 11 25H2.
- **Local checks on the Mac:** unit tests, the lint gates, and a type-check against the Windows target. CI on a Windows runner is the source of truth.
- **CI builds the exe** on every push and uploads it as an artifact. The owner downloads it, runs it on the PC, and sends back `%TEMP%\wingspan.log`, plus a screen recording when animation is involved.
- **Each round trip costs the owner minutes, so make each one count:** a test build exposes every candidate behind a switch, logs every event and every decision, and comes with exact steps to try.
- **Verify before you write:** library APIs, GitHub Actions syntax, and the exact names and paths of Windows settings on 25H2.

## 11. Milestones

Each one ends with the owner's sign-off. Do not start the next without it.

- **M0. Foundation.** Git repo, Cargo project, Taskfile, pre-commit hooks, the decision function with unit tests, CI green (format, Clippy with warnings as errors, tests and release build on a Windows runner, exe artifact), `actionlint` and `zizmor --pedantic` at zero findings, Dependabot. Ends with a smoke-test exe the owner runs once on the PC, proving the hidden API is reachable there.
- **M1. Feel test.** First decide how to get desktop reorder (missing from the released `winvd`; rule 1's "immediately to the right of home" and the Windows slide both need it), and add a panic hook that appends to the log, because the release profile aborts on panic. Then rules 1 to 3 end to end with instant switching, plus switches to compare:
  - Entering with the Windows slide: any flash of the old desktop, behaviour with `Win` still held after `Win+↑`, behaviour with PowerToys remaps active.
  - Leaving with a single "remove own desktop, falling back to home" call versus "move window, go, then remove". If the single call makes Windows move the window home and switch by itself, rules 2 and 3 are one call each.
- **M2. Core complete.** Rules 4 to 8 and the notes under them, the log.
- **M3. Tray and settings.** Section 6.
- **M4. Mac-style animation.** Section 5. Expect several rounds with recordings.
- **M5. Releases and updates.** Section 7, and a `v*` tag publishing the signed exe, SHA-256 and attestation as a GitHub Release.
- **M6. README and GitHub Pages.** The last milestone before the first public version.
  - **README:** what it is with a demo recording, install, how it behaves, settings, Mac-like setup tips, what the update check contacts, known limits, building from source, credits, licence.
  - **Site:** a landing page (a small copy of the green button to try, clips, download button to the latest release, shortcuts, questions) and the docs. The docs are Markdown in `site/docs/`, readable on GitHub too; `site/build.mjs` turns them into pages with one pinned package, `marked`. Deployed by a Pages workflow that passes the same lint gates.
  - GitHub Pages on a private repo needs a paid GitHub plan. If that is not available, build and check the site in CI while private, and turn deployment on when the repo goes public.

Then, on the owner's word: the repo goes public and the first public version is tagged.

## 12. Needs the owner's go-ahead, every time

- Creating the GitHub repo. It is `isarns/wingspan` and starts **private**.
- Changing repo settings: Dependabot alerts, Pages, environments, secrets.
- Creating the signing key.
- Any zizmor or actionlint ignore.
- Making the repo public.
- Pushing a `v*` tag.
- Anything that departs from this PRD.

## 13. Done means

On the owner's PC, with their PowerToys remaps active:

- [ ] Maximize by button, by `Win+↑`: each takes the window full screen on its own space right of the one shown, on that screen only.
- [ ] Double-click on the title bar, drag to top, on either screen: the window fills its screen's work area, edge to edge, and stays on its space. A second double-click puts back its old size. The maximize button on a filled window takes it full screen.
- [ ] Leave by the maximize button, a title bar double-click, `Win+↓`: window back on home at its old size, its space gone.
- [ ] Close while full screen: back on home, its space gone.
- [ ] Hide-to-tray app while full screen: same as close.
- [ ] Two full-screen windows at once, left in either order: both return correctly.
- [ ] Minimize a tracked window: home is shown, its space stays; restored, it is back on it.
- [ ] Fullscreen video in a tracked browser: browser stays on its own space.
- [ ] Fullscreen video and F11 in a browser on the desktop: a space of its own, and back when it ends, at the same size. The same for a borderless game and a slide show.
- [ ] A window that belongs to another one (an app's second window) goes full screen on the same screen and stays visible for 10 s; its owner picked from the taskbar shows home, once, and the full screen picked shows it again.
- [ ] `Win+Ctrl+←/→` switches the screen under the pointer; the other screen does not change.
- [ ] A hidden window picked in the taskbar or `Alt+Tab`: its screen goes to its space.
- [ ] App that opens already maximized, and a window maximized when wingspan starts: filled where it is.
- [ ] Excluded app: maximizes like stock Windows.
- [ ] Paused: maximizes like stock Windows; full-screen windows still return home.
- [ ] Explorer restart: every window is shown and wingspan keeps working.
- [ ] Kill wingspan with windows hidden: every window is shown.
- [ ] Sign out with windows hidden: every window is shown first; one Windows desktop after the next login.
- [ ] Quit from the tray: every window is shown, full-screen ones maximized.
- [ ] Window running as administrator: never full screen or filled, no errors.
- [ ] Mac-style animation in and out: the owner says it feels right. Killing wingspan mid-animation leaves no overlay stuck on screen after restart.
- [ ] Every setting survives a restart.
- [ ] Start at login: on, sign out, sign in, wingspan is running. Off: it is not.
- [ ] Update: declining changes nothing; accepting installs and restarts into the new version; a tampered download is refused.

In the repo:

- [ ] CI green, on Dependabot pull requests too.
- [ ] `actionlint` and `zizmor --pedantic`: zero findings, zero ignores.
- [ ] Dependabot pull requests arriving for both Cargo and Actions.
- [ ] A tag produces a release with the signed exe, checksum and attestation.
- [ ] README complete; site live.

## 14. README must tell the user

- **Mac-like setup** (optional): taskbar auto-hide (not needed for full screen); PowerToys Keyboard Manager remaps for `Win+Ctrl+←/→`.
- **Slide and Mac-style need** Settings → Accessibility → Visual effects → Animation effects turned on.
- **Known limits:** it stops working when Microsoft changes the hidden interface (a few times a year) until an update is installed; the exe is not code-signed for Windows, so SmartScreen warns on first run; administrator windows never go full screen, and while one is in front `Win+Ctrl+←/→` does not reach wingspan; an Explorer restart shows every window and the spaces start over; `taskkill /f /im wingspan.exe` ends the keeper too.
- **Credits:** `winvd` / VirtualDesktopAccessor, MaximizeToVirtualDesktop, MScholtes/VirtualDesktop.

## 15. Left to the builder

- The exact form of the name marker, and how the app name is obtained.
- Exact event filtering, and ignoring the events caused by wingspan's own moves.
- The settings file format.
- The signature scheme and how the exe is swapped while running.
- Workflow layout, toolchain setup and caching.

## 16. Owner's instructions

Recorded on 2026-12-06 and built into the sections above:

- Taskfile with all best practices and the newest features → section 9.
- GitHub Actions: `actionlint` plus `zizmor` pedantic, latest versions, zero alerts → section 9.
- Dependabot is a must, for workflows and code, with best practices → section 9.
- README and GitHub Pages as the last milestone before the public version → M6.
- Before the first public version: custom-drawn animation, settings, tray icon, exclusion lists, updates only when the user says OK, start at login → sections 3, 5, 6, 7.

Recorded on 2026-12-07:

- Workflows do not use the Taskfile. Each check is its own job. The Taskfile does not have to run the same things as CI → section 9.
- Pre-commit hooks → section 9.
- Commits use the GitHub no-reply address, and nothing in the repo mentions the tools used to write it → section 10.

> _Owner: add anything else for the builder here._

## References

- winvd / VirtualDesktopAccessor: https://github.com/Ciantic/VirtualDesktopAccessor
- MaximizeToVirtualDesktop: https://github.com/shanselman/MaximizeToVirtualDesktop
- MScholtes/VirtualDesktop: https://github.com/MScholtes/VirtualDesktop
- Task: https://taskfile.dev
- zizmor: https://github.com/zizmorcore/zizmor
- actionlint: https://github.com/rhysd/actionlint
- Dependabot options: https://docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference
