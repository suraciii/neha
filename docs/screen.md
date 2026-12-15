# Watch and control a Bot's Screen

A Bot on a worker-backed Hosted Computer has a Screen of its own: a graphical environment and a browser, with that Bot's own browser profile. The Chat shows that Screen in a panel, so you can see what the Bot is doing and take control when it needs you.

Select the Bot's name in the Chat header and choose **Activity** to check the Computer without opening its Screen. The overview opens beside the Chat on a wide screen or as a separate layer on a narrow screen. Expand **Details** for the Workspace and the permissions a Local Computer reports. An `unknown` permission means Neha has not checked its state.

A Hosted Computer the Space runs inside its own process has no Screen: it has no Worker container to run a graphical session in.

## Watch a Local Computer

On another device, open a Bot you own on your Local Computer and choose **Watch**. You see the machine’s shared display, including windows outside the Bot. The same account must own both the Bot and the Computer. **I’m done** closes your watch. Closing the last viewer stops capture.

The daemon checks the screen when it connects. On Linux it uses the desktop portal in a Wayland session (`WAYLAND_DISPLAY` is set, or `XDG_SESSION_TYPE` is `wayland`) and otherwise the X11 display named by `DISPLAY`; `NEHA_SCREEN_BACKEND=x11` or `NEHA_SCREEN_BACKEND=wayland` overrides that choice. Wayland viewing and control need a running `xdg-desktop-portal` with the Screenshot, ScreenCast, and RemoteDesktop interfaces. On Windows it needs the primary display of an active, unlocked interactive desktop. On macOS 14 or later, enable Screen Recording for the process that launches Neha in **System Settings → Privacy & Security**. The daemon checks permission without opening a prompt. Reconnect it after granting access.

A failed capture or an all-black frame ends the watch. Unlock the desktop and reopen **Watch**. A display resolution change while you watch redraws the picture without closing the watch. On Wayland each frame is one portal screenshot rather than a live stream, so the picture refreshes more slowly than the X11 capture; the portal may also ask for screenshot permission the first time. Windows secure-desktop transitions, mixed-DPI displays, macOS permission changes during a watch, and Wayland capture and control still await verification on physical machines.

Watching leaves the Bots running. When the daemon offers control, choose **Take control** to use your keyboard and mouse. All Bots on this Local Computer wait before their next screen or application action. Choose **I’m done** to return control. An older daemon offers a read-only watch. On Wayland the first input that needs the portal opens the desktop portal’s remote-control dialog; approve it and continue, because the input that opened it is not replayed. The granted session then stays with the daemon as described below.

On the paired machine the Computer panel shows status without opening its own screen. For the Computer started by the desktop app, open the **Local Computer** application menu (press Alt to reveal the menu bar on Windows). It shows **Online**, **Being watched remotely**, or **Controlled remotely**. This computer runs with Neha and has no Stop action; quit Neha to disconnect every viewer and end remote input. When the daemon ends the menu shows **Offline**.

The daemon releases held keys and buttons as it closes its viewers. If it stalls, the app forces it to exit after eight seconds. After a forced exit, release any stuck key or mouse button on the machine.

## Watch a Hosted Computer's Screen

Open the Bot's Chat and open the panel with **Screen**. The panel shows the Bot's Screen live: the page it has open, the windows it leaves, and what it does next. Watching changes nothing for the Bot — it keeps working, and the panel sends no keyboard or mouse input to the Screen while you are not in control.

While you watch a live Screen and do not hold control, a one-line summary names the Bot's current Screen action, such as **Clicking…** or **Typing…**, and a brief monochrome ring marks the point of a click or other pointer action for up to 600 ms. The panel derives both on your client from the action's kind and, when it names one, its point: for a `screen_act` batch only its first action is named, and typed text, key chords, and Vault entry names or fields never appear. The line and any ring disappear when the action ends, and both signs are hidden while you hold control or open the workbench; a read-only Local watch shows neither.

The first time you open a Screen, its display session starts, which takes a few seconds. The panel says it is starting; while a Hosted Computer is restoring its Workspace it says that instead. If the Screen cannot start, the panel says so and offers **Retry**.

Close the panel whenever you like. The Screen may stay up for up to a minute after the last viewer leaves, so reopening it is usually immediate; a Screen no one watches stops on its own.

## Screen workbench

While you watch a live Screen, a compact button in the Screen header opens a workbench that switches between **Screen**, **Processes**, and **Files** on a phone and on a wide screen; it appears only when Processes or Files have content. The Screen stays live behind them. **Processes** shows the same read-only terminal snapshots and Stop authority as the Computer panel, and **Files** lists the Chat's Files, not the Computer's Workspace. A fresh panel shows the Screen, a tab whose content disappears returns to it, and Escape or the workbench button returns to the Screen before the next Escape closes the full-screen panel. The workbench button and its views are hidden while you hold control.

## Take control

Choose **Take control** in the panel. It says you have the Screen, and your keyboard and mouse reach the Screen: click, scroll, and type as if it were in front of you. On a phone, switch the control bar between **Direct touch** (tap, drag, and hold for a right click, with a scroll mode or the right-edge strip for wheel input) and **Trackpad** (slide to move a visible cursor, tap to click, tap-and-drag to hold, two-finger tap for a right click, two-finger slide to scroll, and pinch to zoom). Tap the keyboard button to open the system keyboard; the row above it carries Esc, Tab, modifiers, the arrow keys, paste, and Vault. Use the **Fit / 100%** control to switch between fitting the picture and its actual pixel size; when zoomed, drag with the mouse or two fingers to pan. On a worker-backed Hosted Computer, the Bot pauses before its next Computer Action. Other Bots have their own Screens.

A Hosted Computer's screen size is **Standard** (1280×800) or **HD** (1920×1080), chosen in **Settings → Personal Computers**. Changing it resizes the running desktops; the Computer must be awake and confirm the new size before the Space records it, a Bot's screen actions wait for the change, and each Bot takes a fresh screenshot before its next screen action. A refused or unanswered change keeps the previous size and reconnects the Computer so it restates that size. If the viewer connection falls behind, the panel steps the picture quality down and reconnects when it cannot keep up; the Space never drops part of a picture.

Chinese and other input-method text reaches the Screen as composed text, and the **Paste** action sends text from your own clipboard to the Screen when you ask for it. The Screen’s clipboard is never synchronized automatically. While you hold control, the **Vault** button fills a saved login’s field without showing its value: pick a login entry and a field such as Username or Password, and the Space types it from its own sealed copy. The value never returns to your browser, is not written to the record or logs, and does not enter the Bot’s context. Only single-line text, integer, and number fields can be filled; a multiline secret or file field is refused. An older Computer that does not accept composed text reports that the fill is unavailable.

Choose **I'm done**, or close the panel, to give the Screen back. The Bot takes a fresh screenshot or Local application snapshot before its next screen input and continues from what it sees, so anything you changed on the Screen is part of its work.

Without the panel, `neha computer control release <bot>` gives the Screen back from a terminal. It releases the control your account holds, inside the two-minute reconnect grace as well.

One account holds a Screen at a time. Another account can watch it, and its clicks and keys change nothing; a claim on a Screen another account holds says so in the panel. Control belongs to your account rather than to one tab: a client that reconnects, or reloads, inside two minutes keeps it, and another device you are signed in on can take control from the panel directly. The earlier panel switches to watching and releases any keys or buttons it still held. Control returns to the Bots after two minutes without a client, and they continue on their own.

A Bot can send a Control request asking you to take control, for example to sign in. The Chat shows a Control request Card with the Bot's sentence about what it needs: **Take control** opens the Screen and claims it, and **Not now** lets the Bot continue another way. The Run resumes when you are done with the Screen. If the Screen does not open, the Card stays until you claim it; **Not now** then withdraws the Control request.

A terminal can answer that Card too: `neha chat send` prints the Bot's sentence and asks, and `n` answers Not now. Taking control needs the web panel, because a terminal has no Screen to type into.

## What is recorded

A change of control is recorded as `neha.computer.control`; when a Bot moves to another Computer, its old Screen's control ends with the move and the record's action is `moved`. The Run that pauses for the User is recorded as `neha.run.waiting`, and its resume as `neha.run.resumed`. The panel does not record what you type or click: a password you enter stays on the Screen and out of the record, and a Vault fill is not recorded or logged at all. What the Bot sees is the next screenshot it takes, kept with its action like any other.

## What the Bot sees

A Hosted Computer runs screen actions without asking. An Ask rule you add for a screen tool makes that tool wait for an answer in the Chat.

The Bot then sees a JPEG of its Screen, kept with the action that took it. Its clicks, drags, scrolls, and typing are actions like any other: the record keeps each one, and reopening the Chat shows it with the action. Typed text is delivered as composed text, so a Screen receives Chinese and other scripts as written; a Local Linux Computer on X11 still limits typed text to the first two levels of its X11 keyboard map, while on Wayland text is synthesized through the desktop portal as keysyms.

## What the panel does not do yet

- On X11, Local input requires a verifiable application window. Neha’s own windows and helpers are protected. A protected target closes the viewer, so move that window aside on the machine and reopen the panel. Input the remote desktop cannot take, such as text its keyboard map cannot produce, reports a message in the panel without ending control.
- On Wayland, input goes through the desktop portal’s RemoteDesktop session, and the compositor routes it to whatever window has focus. Neha cannot tell which application will receive an input there and cannot exclude its own windows or helpers; the portal’s user permission is the security boundary instead of the X11 process check. Neha does not close that portal session when you give control back: the grant stays with the daemon process, so another **Take control** in the same daemon reuses it without asking again until you revoke it in the desktop portal or its settings, the compositor ends it, or the daemon exits. If the portal later refuses an input, Neha drops the cached session and the following input asks for permission again.
- On X11 an application can grab the pointer or keyboard. A grab activated by the current press is expected: held pointer motion and release stay with the original window and process, and the pointer target is still checked. If the receiving window disappears, Neha checks the X server's button state: an already released button clears the debt without a synthetic up, while a button still held asks you to release it on the machine. Release a menu or popup before retrying. X11 cannot identify a different client that takes the grab between the press and release; that routing limit remains.
- Windows UIPI limits input into elevated applications. Locked sessions and secure desktop prompts cannot be controlled. On macOS, enable Accessibility as well as Screen Recording and reconnect the daemon. Windows and macOS input still await physical-machine acceptance.
- A Screen shows one display; multiple displays are not specified. On Linux the daemon uses the Wayland portal in a Wayland session and the X11 display named by `DISPLAY` otherwise. On a Wayland desktop the portal’s screenshot can cover the whole desktop while its screen-cast stream covers the monitor chosen in the portal dialog, so pointer mapping is only reliable for a single monitor that is also the one chosen there.
- On a Local Linux Computer on X11, typed text is limited to the first two levels of the machine’s current X11 keyboard map. On Wayland typed text is sent to the portal as X keysyms and depends on the compositor accepting each keysym; a character the compositor cannot map is reported. A Hosted Computer types composed text through its own isolated X server, including characters its keyboard map lacks. An older daemon that does not accept text keeps physical-key typing only and reports where pasted or composed text is unavailable.
- The clipboard is not synchronized. **Paste** or Ctrl/Cmd+Shift+V sends text from your clipboard to the Screen only when you trigger it, and nothing returns from the Screen to your clipboard.
- The Computer is the security boundary. Bots on one Computer share its machine user, so a Bot's shell and another Bot on the same Computer can reach the Screen. The Screen Approval Card governs the screen actions the record shows, not the machine user's reach.

## What a Screen costs

A worker-backed Hosted Computer runs a Screen for each Bot that has one, and stops a Screen nobody has watched for a minute. A Screen you control, or one waiting for you to reconnect, keeps its Screen up: reconnecting inside the grace brings back the same Screen and the same page. Expect roughly a third of a gigabyte of memory for a Bot's Screen, plus traffic while the picture changes: about 75 KiB per second while the page scrolls, and nothing at all while the Screen is still.
