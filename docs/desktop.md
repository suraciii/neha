# Use Neha Desktop

[English](desktop.md) | [简体中文](zh-CN/desktop.md)

Neha Desktop brings Neha to macOS and Windows as a local-first app. It can run a Local Space directly on your computer, connect to Hosted Spaces or Spaces on other machines, and pair your machine as a Local Computer so Bots can work with your local files and tools.

## Install

In a browser, open **Get the app** in a Space's account menu and choose the
installer for this computer. After it is installed, the same dialog opens the
Space in the app. You can also download the installer for your platform from
[GitHub Releases](https://github.com/suraciii/neha/releases):

- **macOS**: `Neha-<version>-mac-arm64.dmg` (Apple Silicon). Requires macOS 13 or later. Open the disk image and drag **Neha** to **Applications**.
- **Windows**: `Neha-Setup-<version>.exe`. Run the installer to install Neha for your user account.

If an experimental preview installer is not code-signed, macOS Gatekeeper or Windows SmartScreen may ask you to confirm before opening it. Download installers only from the official Releases page, and verify build provenance as shown in [Install Neha](install.md#verify-downloads).

## First launch

On first launch, Neha opens the welcome screen (**Neha is here**):

- **Start on this computer** — Creates a Local Space stored on this machine, sets up your account automatically, and signs you in. If you later want to sign in from another browser or terminal, set a password in **Settings → Devices & security → Password & sign-in**.
- **Connect to Neha remotely** — Join a Space hosted on a server or another computer by pasting its `https://` address, an invitation link, or a Direct Access connect code (`neha-connect/1:…`).

## Switch between Spaces

Neha Desktop keeps your Local Space and any other Spaces you connect to in one list.

- Open **Spaces** from the chip at the top of the sidebar or press `Cmd+Shift+K` (`Ctrl+Shift+K` on Windows).
- Choose **Add a Space…** to connect another hosted URL, invitation link, or Direct Access code.
- Rename a saved Space to set a personal label on this computer (this never renames the Space for other Members).
- Choose **Remove from this app** to sign out and forget a saved Space on this machine without leaving or deleting the Space.

Opening another Space never starts your Local Space automatically.

## Your Local Computer

When you open your Local Space in Neha Desktop, Neha automatically starts and pairs your machine as a Local Computer:

- **Explicit consent first**: New Local Computers start in **Ask once** mode. The first time a Bot tries to run a command or use file tools on your computer, Neha asks in Chat whether to allow only that Bot (**Only `<Bot>`**) or all your Bots (**Allow all my Bots** / **Allow all Bots on `<Computer>`**). You can change this policy at any time under **Settings → Approvals → My computers** or on the Computer's page in **Settings → Computers**.
- **Working directory**: Bots on your Local Computer work in their own folders under `~/.neha/local` (macOS) or `%USERPROFILE%\.neha\local` (Windows). You can change the working directory root in **Settings → Computers**.
- **Adding this computer to a Hosted Space**: Open that Space, go to **Settings → Computers**, and choose **Add this computer**. Neha asks for confirmation before pairing.
- **Status**: The **Local Computer** menu and menu bar or system tray icon show whether your machine is online, idle, or being watched or controlled by a Bot.

For details on execution policies and security boundaries, see [Computers](computer.md#the-execution-policy) and [SECURITY.md](../SECURITY.md#a-local-computer-runs-with-the-machine-users-rights).

## Background behavior and tray

By default, closing the Neha window hides it to the macOS Dock/menu bar or the Windows system tray so your Local Space, Automations, and Local Computer keep running in the background.

- Click the Dock icon, menu bar item, or system tray icon to bring the window back.
- Choose **Quit Neha** from the menu or tray icon to stop your Local Space and take your Local Computer offline.
- Enable **Neha → Quit when window closes** if you prefer closing the window to quit the app immediately.

## Desktop companion and Point and Chat (experimental)

Neha Desktop includes an optional floating Bot, a global **Quick Ask** bar, and **Point and Chat** screen selection on macOS and Windows. Enable **Desktop companion** under **Settings → Experimental features** on the computer you want to use it on.

- **Quick Ask**: Click the floating Bot or press the global shortcut (`Option+Space` on macOS, `Ctrl+Alt+Q` on Windows) to ask any Bot from another app without switching windows. Every message and reply lives in that Bot's real Chat.
- **Voice from Quick Ask**: When real-time voice conversation is enabled, the Voice button in Quick Ask starts a live conversation without showing the main window. The bar keeps a compact call strip with the Bot, the Space that owns the call, its phase, **Mute**/**Unmute**, and **Hang up**. The Space view stays alive with audio and a sleep blocker while the call is active, so the call continues while Neha is in the background; ending it returns the bar to the start button. Hanging up releases the call without stopping the Bot's work or answering a waiting card. Only one call runs at a time across Spaces: the bar and the tray keep the active call visible and hang-up-able after you switch Spaces, and starting a call in another Space first ends the one already running. Linux and the web app keep the Voice Dock in the Chat instead.
- **Point and Chat**: Click the pointer button in Quick Ask, or choose **Point and Chat…** from the floating Bot, menu bar, or tray menu. Hover to snap a page or app block (scroll to widen or narrow the block), drag to crop any region, or hold `Shift` while clicking or dragging to attach up to four regions at once. Password inputs are skipped automatically.
- **Pin on top**: Click the pin button and drag the top bar to keep Quick Ask alongside a browser, document, or grading sheet while you work. While pinned, the global shortcut toggles Point and Chat directly without hiding the bar, and previous replies stay one click away.
- **macOS permissions**: Point and Chat uses **Screen Recording** to capture cropped regions and **Accessibility** to snap blocks directly. If macOS asks for permission, open System Settings from the banner in Quick Ask and restart Neha if a new grant does not take effect immediately.

## Remote Access and Direct Access

To reach your desktop Local Space from a phone or another laptop:

1. Open **Remote Access** from the app menu or tray menu and choose **Remote Access Settings…**.
2. **Direct access** is enabled by default so another Neha app on your local network or Tailscale can pair with a one-time connect code without exposing any web port.
3. Turn on **Enable Remote Access** to expose your Local Space over HTTPS through a self-hosted [Neha Relay](relay.md) or your own reverse proxy / Tailscale Serve, then scan the phone pairing QR code.
4. Leave **Keep this computer awake** enabled in the app menu, tray menu, or launcher settings so your phone can still connect while the display sleeps; see [Keep the computer reachable](remote-access.md#keep-the-computer-reachable) for both power tiers.

See [Reach a Local Space from a phone or another computer](remote-access.md) for full setup and troubleshooting.

## Updates and release channels

Packaged Release builds check the official release feed, published on [GitHub Releases](https://github.com/suraciii/neha/releases) and served through the official CDN at `https://dl.neha.bot/releases`, for updates automatically; packaged Nightly builds check the official Nightly feed at `https://dl.neha.bot/nightly/`. Release builds check shortly after launch and then every 12 hours; Nightly builds check shortly after launch and then every 6 hours. A newer version downloads differentially in the background, and the menu and the **Spaces** footer show progress and when it is ready.

- Before installing an update, Neha verifies the signed package, stops your Local Space and Local Computer cleanly, and backs up the local databases automatically.
- When a background check finishes downloading an update, choose **Restart to Update** from the menu bar or tray on this computer to install it.
- **Automatic updates (off by default)**: On this computer, turn on **Install updates automatically** in the menu bar or tray menu, or the update switch in the **Spaces** footer. When it is on, a downloaded and verified update installs and restarts on its own only when the app has been running for 10 minutes, you have not chosen **Not now** for that version, that version has not failed an automatic install, the install folder is writable, no Space has active work, remote viewing or control, or a voice call, and the computer has been idle for 10 minutes or locked. If Neha was hidden in the menu bar or tray, it returns hidden after the restart. Other devices show this setting as read-only under **Settings → Computers**; change it only on this computer.
- **When an automatic update cannot finish**: If the install folder needs administrator permission, the update stays ready and asks you to choose **Restart to Update** on this computer. If an automatic install fails, Neha pauses that version and asks you to restart manually instead of restarting in a loop; choosing **Restart to Update** manually or receiving a newer version clears the pause.
- When you trigger an update from a Space—using **Update** on the Computer's page or approving a Bot's update request—a newer version of Neha Desktop installs it and restarts safely on its own, then reconnects to the Space automatically. If Neha was hidden in the menu bar or tray before the restart, it returns hidden there instead of bringing the window forward.
- Closing or quitting Neha never installs an update automatically, even when automatic updates are on. Background checks alone never install an update unless you turned on **Install updates automatically** on this computer. If your Local Space is already paused for recovery, installing an update keeps the existing backup instead of replacing it.
- Older Desktop versions only pre-download an update and wait for you to choose **Restart to Update** from the menu bar or tray; after that one-time upgrade, Space-triggered updates finish automatically.
- If the app runs from a read-only volume on macOS, the update stays ready and asks you to choose **Restart to Update** from the menu bar or tray on this computer.
- Nightly builds update only to newer Nightly builds and never switch back to Release automatically. Unsigned macOS Nightly builds do not update automatically. To move from Nightly back to Release, see [Release channels](install.md#release-channels).

## If your Local Space will not open after an update

Neha backs up the Local Space data before installing an update. If the Local Space cannot open after the update, Neha pauses it and opens a recovery page instead of showing an error.

- **Restore from the backup**: When an automatic backup is available, the page shows when it was made and which version made it. Choose **Restore backup and open**, then confirm **Restore backup** to replace the Local Space data with that backup and open it again. The copy that cannot open stays complete in a recovery folder, and changes made after the backup are not included.
- **If the Space list also needs restoring**: The recovery page says so before you restore, and the same backup restores both together.
- **No automatic backup**: If no backup is found, your files and logs are not deleted. Choose **Try again**, open the logs folder, or switch to another Space.
- **If it still does not open**: When the backup was restored but the Local Space still did not open, choose **Try again**. If an update starts while the backup is being restored, the page says the Local Space will open after the update.
- **Nothing restores by itself**: Neha never restores a backup or replaces data without your choice on the recovery page. If the restored backup still cannot open, open the logs folder and share the log with support.

## Language, time zone, and logs

- **Language and time zone**: Set your preferred language (English or Simplified Chinese) and time zone under **Settings → Preferences → This app**. Neha Desktop keeps these choices across restarts and updates.
- **Open in browser**: Choose **Open Local Space in Browser** from the menu or tray to open your Local Space in your default web browser.
- **Logs**: Open **Neha → Open Logs Folder** to inspect `neha-desktop.log` when troubleshooting startup or connection problems. Logs stay on your machine and are never uploaded. See [Diagnostics](diagnostics.md#desktop-logs) for log paths and how to generate a redacted support report.
