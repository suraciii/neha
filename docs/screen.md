# Watch and control a Bot's screen

A Bot on a worker-backed Hosted Computer has a screen of its own: a desktop and a browser, with that Bot's own browser profile. The Chat shows that screen in a panel, so you can see what the Bot is doing and take over when it needs you.

A Local Computer's panel shows whether its daemon can access a screen and lists the desktop permissions it reports. An `unknown` permission means Neha has not checked its state.

A Hosted Computer the Space runs inside its own process has no screen: it has no container to run a desktop in.

## Watch a Local Computer

On another device, open a Bot you own on your Local Computer and choose **Watch**. You see the machine’s shared display, including windows outside the Bot. The same account must own both the Bot and the Computer. **I’m done** closes your watch. Closing the last viewer stops capture.

The daemon checks the screen when it connects. On Linux it uses the X11 display named by `DISPLAY`. On Windows it needs the primary display of an active, unlocked interactive desktop. On macOS 14 or later, enable Screen Recording for the process that launches Neha in **System Settings → Privacy & Security**. The daemon checks permission without opening a prompt. Reconnect it after granting access.

A failed capture or an all-black frame ends the watch. Unlock the desktop and reopen **Watch**. Windows secure-desktop transitions, mixed-DPI displays, and macOS permission changes during a watch still need verification on physical machines.

Watching leaves the Bots running. When the daemon offers verified input, choose **Take control** to use your keyboard and mouse. All Bots on this Local Computer wait before their next screen or application action. Choose **I’m done** to return control. An older daemon offers a read-only watch.

On the paired machine the Computer panel shows status without opening its own screen. For the Computer started by the desktop app, open the **Local Computer** application menu (press Alt to reveal the menu bar on Windows). It shows **Online**, **Being watched remotely**, or **Controlled remotely**. Choose **Stop Local Computer** to disconnect every viewer and end remote input. When the daemon ends the menu shows **Offline**. The Space stays open. Restart the app and open **This computer** to resume with your saved choice.

The daemon releases held keys and buttons as it closes its viewers. If it stalls, the app forces it to exit after eight seconds. Choosing Stop again forces it to exit immediately. After a forced exit, release any stuck key or mouse button on the machine.

## Watch a Hosted desktop

Open the Bot's Chat and open the panel with **Screen**. The panel shows the Bot's desktop live: the page it has open, the windows it leaves, and what it does next. Watching changes nothing for the Bot — it keeps working, and the panel takes no input while you are not in control.

The first time you open a screen, its desktop starts, which takes a few seconds. The panel says it is starting; if the desktop cannot start, the panel says so and offers **Retry**.

Close the panel whenever you like. The desktop may stay up for up to a minute after the last viewer leaves, so reopening it is usually immediate; a desktop no one watches stops on its own.

## Take control

Choose **Take control** in the panel. It says you have the screen, and your keyboard and mouse reach the desktop: click, scroll, and type as if it were in front of you. On a Hosted desktop, the Bot pauses before its next Computer action. Other Bots have their own desktops.

Choose **I'm done**, or close the panel, to give the screen back. The Bot takes a fresh screenshot or Local application snapshot before its next screen input and continues from what it sees, so anything you changed on the desktop is part of its work.

Without the panel, `neha computer control release <bot>` gives the screen back from a terminal. It releases the control your account holds, inside the two-minute reconnect grace as well.

One User holds a screen at a time. Another tab can watch it, and its clicks and keys change nothing; a claim on a screen another tab holds says so in the panel. Control belongs to your account rather than to one tab: a client that reconnects, or reloads, inside two minutes keeps it. Control returns to the Bots after two minutes without a client, and they continue on their own.

A Bot can ask you to take over, for example to sign in. The Chat shows a Card with the Bot's sentence about what it needs: **Take control** opens the screen and claims it, and **Not now** lets the Bot continue another way. The Run resumes when you are done with the screen. If the screen does not open, the Card stays until you claim it; **Not now** then withdraws the request.

A terminal can answer that Card too: `neha chat send` prints the Bot's sentence and asks, and `n` answers Not now. Taking control needs the web panel, because a terminal has no screen to type into.

## What is recorded

A change of control is recorded as `neha.computer.control`; when a Bot moves to another Computer, its old screen's control ends with the move and the record's action is `moved`. The Run that pauses for the User is recorded as `neha.run.waiting`, and its resume as `neha.run.resumed`. The panel does not record what you type or click: a password you enter stays on the screen and out of the record. What the Bot sees is the next screenshot it takes, kept with its action like any other.

## What the Bot sees

Before its first screen action of a run, the Bot asks in the Chat whether it may use screen tools on its Hosted Computer for that run. An allow covers the rest of that run, and Always allow covers every screen action for that Bot. Without a lasting rule, the next run asks again.

The Bot then sees a JPEG of its desktop, kept with the action that took it. Its clicks, drags, scrolls, and typing are actions like any other: the record keeps each one, and reopening the Chat shows it with the action. Text is typed with the keyboard map, so a desktop receives Chinese as the characters a keyboard would send.

## What the panel does not do yet

- Local input requires a verifiable application window. Neha’s own windows and helpers are protected. If an input refusal closes the viewer, move the protected window aside on the machine and reopen the panel.
- On X11 an application can grab the pointer or keyboard. A grab activated by the current press is expected: held pointer motion and release stay with the original window and process, and the pointer target is still checked. If the receiving window disappears, Neha checks the X server's button state: an already released button clears the debt without a synthetic up, while a button still held asks you to release it on the machine. Release a menu or popup before retrying. X11 cannot identify a different client that takes the grab between the press and release; that routing limit remains.
- Windows UIPI limits input into elevated applications. Locked sessions and secure desktop prompts cannot be controlled. On macOS, enable Accessibility as well as Screen Recording and reconnect the daemon. Windows and macOS input still await physical-machine acceptance.
- A screen shows one display; multiple displays are not specified.
- Typing Chinese or another composed script into a controlled screen is not available yet: the panel sends the keys a keyboard would send, and an input method's composed text does not reach the desktop. Ask the Bot to type such text with its own screen tool.
- Nothing carries the clipboard between your machine and a screen.
- The Computer is the security boundary. Bots on one Computer share its machine user, so a Bot's shell and another Bot on the same Computer can reach the desktop. The screen card governs the screen actions the record shows, not the machine user's reach.

## What a screen costs

A Hosted Computer runs a desktop for each Bot that has one, and stops a desktop nobody has watched for a minute. A screen you control, or one waiting for you to reconnect, keeps its desktop up: reconnecting inside the grace brings back the same desktop and the same page. Expect roughly a third of a gigabyte of memory for a Bot's desktop, plus traffic while the picture changes: about 75 KiB per second while the page scrolls, and nothing at all while the screen is still.
