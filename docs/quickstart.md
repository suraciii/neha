# Quick start: chat with a Bot

This guide starts a Space on one machine, joins it as the Space Owner, connects an OpenAI-compatible Provider, and chats with a Bot. The result is one Chat where a Bot answers a User and can work in its own directory inside its Computer's working directory with tools.

Everything runs on the local machine. The Space listens on loopback and stores its record in `NEHA_HOME`. To reach it from a phone over HTTPS, [reach it from a phone or another computer](remote-access.md); [Serve a Space on a domain](deploying.md) covers a Hosted Space.

File bytes stay in `NEHA_HOME` by default too. [Storage](storage.md) shows how to keep them in an S3-compatible bucket instead.

To run a published build instead of building here, follow [Install Neha](install.md); the rest of this guide assumes a checkout and the commands below.

## Build from source

- Rust, pinned by [`rust-toolchain.toml`](../rust-toolchain.toml); the MSRV is 1.95.
- `just` for the verification recipes.
- Node 24 and pnpm 11 for the browser client.
- A Provider that speaks OpenAI Chat Completions, or a compatible local server.

Build the CLI and the browser client:

```bash
just build dev
```

To install `neha` and its browser client into `~/.local` so you can run `neha` from any directory instead of `target/debug/neha`, run `just install`.

## Start a Space

Pick a directory for the Space and start it:

```bash
export NEHA_HOME="$HOME/.local/share/neha/demo"
target/debug/neha serve
```

`neha serve` starts the unified Deployment runtime: one Control Plane and one default Space on one origin. On an empty home it prints a one-time setup link:

```text
Neha is listening on http://127.0.0.1:7337
Setup: http://neha-<hash>.localhost:7337/setup#<secret>
Local browser: http://neha-<hash>.localhost:7337
Files are stored in ...
Press Ctrl-C to stop.
```

The browser hostname is stable for this Deployment and keeps its cookie off shared loopback addresses. Use the `Setup` or `Local browser` line the CLI prints. The setup token is valid once; keep the terminal open until setup finishes.

The default is single-Space. `neha serve --multi-space --domain <domain>` keeps the existing multi-Space subdomain deployment.

## Join as the Space Owner in the browser

Open the `Setup` link. A Local Deployment started from a terminal asks for a username and a password of at least eight characters; no email is required. In Neha Desktop, choosing **Start on this computer** completes this Owner setup automatically without a password form and signs the app in; add a password later under **Settings → Devices & security → Password & sign-in** when you want to sign in from another browser or terminal. The first User becomes the Space Owner and Operator, and setup creates the default Space in the same step.

Setup also creates Neha, your built-in Primary Bot, and opens its Chat. Until a usable Model exists, the Chat shows Neha's greeting and a Provider form in place of the message box. Connect a Provider in that form; the message box returns as soon as the Space has a usable Model.

The browser keeps the Host Session in an HttpOnly cookie shared by the Control Plane and default Space; no token appears in the page or its URL.

The browser client is served from `ui/dist`, `<executable-dir>/ui`, or `<prefix>/share/neha/ui`. `neha serve` finds it automatically, or takes `--ui <directory>` or `NEHA_UI_DIR`.

The sign-in page has a language switch for English and Simplified Chinese. After sign-in, choose the language and time zone in Settings → Preferences. Both default to following the device, can be pinned at any time, and return to following the system when you choose Follow system. The choice belongs to the client, not the Space record; Neha Desktop keeps it across restarts and updates.

## Join as the Space Owner from the CLI

In a second terminal, join with the same setup link:

```bash
target/debug/neha join 'http://neha-<hash>.localhost:7337/setup#<secret>' --name Ada
```

The CLI asks for a password of eight bytes or more, then saves one unified Host credential in `$XDG_CONFIG_HOME/neha/credential.json` with mode 0600. It holds the root origin, Host Session token, Account, reachable Spaces, and selected Space. Later commands send that Host token to both the Control Plane and the selected Space.

Check the session:

```bash
target/debug/neha whoami
```

## Old flat data

The unified runtime stores Control Plane state in `$NEHA_HOME/host/` and each Space in `$NEHA_HOME/spaces/<space_id>/`. If an older release left a Space home at the root — including `db/neha.sqlite3`, `db.sqlite`, `home.json`, `attachments/`, `pages/`, `space.json`, `identity.db`, or its `db/` directory — `neha serve` refuses to start and asks you to archive that directory. It does not migrate or delete the old data. Start with an empty `NEHA_HOME` after archiving it.

## Connect a Provider

Neha ships the models.dev catalog. Connect a Provider it knows; its address, protocol, Models, and capabilities come from the catalog:

```bash
target/debug/neha catalog list
NEHA_PROVIDER_KEY=sk-... target/debug/neha provider connect openai
```

`neha catalog status` shows whether the built-in snapshot or a cached catalog is in use. `neha catalog refresh` fetches it again; a failed fetch keeps the last good copy. A Provider Neha cannot connect is listed with `(not connectable)`; an unsupported protocol is one reason, and a templated address or no tool-calling Model is another.

For any other OpenAI-compatible endpoint, add it explicitly. `--discover` asks the endpoint for its Models; without it, name each Model:

```bash
NEHA_PROVIDER_KEY=sk-... target/debug/neha provider add \
  --base-url https://api.example.com/v1 --discover
NEHA_PROVIDER_KEY=sk-... target/debug/neha provider add \
  --base-url https://api.example.com/v1 --model example-chat
```

`--protocol` selects `chat-completions` (the default), `openai-responses`, or `anthropic-messages`. `--thinking off|minimal|low|medium|high|max` sets the Space's default level (default `medium`). `neha provider refresh <provider>` reads the Models again.

The API key is sealed with AES-256-GCM under the Space's own master key at `$NEHA_HOME/spaces/<space_id>/secrets/master.key`, created with mode 0600. `NEHA_MASTER_KEY` is not read.

A fetched catalog is cached at `$NEHA_HOME/spaces/<space_id>/cache/catalog.json`; without a cache, the built-in snapshot is used. The Space home's `config.toml` can point at another catalog and change the background refresh interval; `refresh_hours = 0` disables it:

```toml
[catalog]
url = "https://models.dev/api.json"
refresh_hours = 24
```

List what the Space offers:

```bash
target/debug/neha provider list
target/debug/neha model list
```

`neha model list` prints the levels each Model accepts and the value each sends. `neha model thinking set <model> --level high=xhigh` replaces the complete mapping of a manual Model, so a level it does not name is removed; `--level high=` sends no value for High, and `off` carries no value. `neha model thinking reset <model>` restores its protocol's defaults.

## Create a Bot and chat

Every Member has one built-in Primary Bot, and the Space creates it when you join, whatever Providers, Models, or default Model the Space has. It is named `Neha` at first and sits at the top of the roster. Your Primary Bot stays with you while you are in the Space: you cannot delete it, switch it to another Bot, or share it one-to-one with other Users, and sharing a Bot never shares Space management. It still joins Groups and Boards, and you customize it like any Bot you own.

A new Bot gets its own Chat and starts on your Default Computer. That is normally the shared Hosted Computer every User receives, and the Space creates it the first time a Bot needs one. On a machine where Neha cannot provide a Hosted Computer (for example the packaged desktop app on macOS or Windows), your Default Computer is the machine running the Space: Neha appears as soon as you sign in, and the desktop app starts and pairs its Local Computer automatically. A new Local Computer starts at Ask once, so the Bot's first action on it asks in Chat; choose **Only {Bot}** for that Bot, or **Allow all Bots on {Computer}** to set Run directly for every Bot. Its working directory defaults to `~/.neha/local` (`%USERPROFILE%\.neha\local` on Windows); change the working directory in **Settings → Computers**. Chat works before the daemon connects; Computer tools answer offline only until it does.

Neha is already your Primary Bot, so `neha bot create Scout` adds a second Bot. The commands keep its ids in the shell for the rest of this guide:

```bash
target/debug/neha bot create Scout
BOT_ID=$(target/debug/neha bot list | awk '$2 == "Scout" {print $1; exit}')
CHAT_ID=$(target/debug/neha bot show "$BOT_ID" | awk '/^  Chat: / {print $2; exit}')
```

`neha bot list` prints each Bot's id, name, its one-line description when set, its sharing, and the Chat you have with it, or `-` when you have none. `neha bot show` prints that Chat and description too. `neha bot primary` prints your Primary Bot, which is built in and cannot change.

A Bot uses the Space's default Model and thinking level. Choose its own with `--model <model-id>` and `--thinking off|minimal|low|medium|high|max`; `neha bot show` prints them when set. `neha bot set <bot> --model <model-id> --thinking <level>` changes them later.

`neha bot create <name> --description "..."` gives a new Bot a one-line statement of what it does; `neha bot set <bot> --description "..."` changes it and `--clear-description` removes it. The Space refuses an empty description.

Your Primary Bot manages the Space: it lists metadata and can create, update, or delete your Bots and manage your Groups and Boards. It can also bind installed Plugins and Skills when it creates or updates your Bots; an Admin can install an uninstalled official built-in Plugin in the same call after one Approval card. Routine changes in an attended private Chat you started may run without a card, including setting a new Bot's first instructions, binding an installed scriptless and MCP-free Plugin or Skill to a new Bot, and binding your own Bot to your own Computer that still asks before it runs; installing an official Plugin, changing an existing Bot's Plugins or Skills, deletion, changing an existing Bot's instructions, Grants, adding or removing a person, and writes in a Group, Board, or Run you did not start ask for Approval. The capability belongs to your Primary Bot alone and never moves to another Bot. The tools never read another Bot's private Chat or Memory.

The output names the Bot, its Chat, and its Computer. Show them again, including the Bot's working directory folder:

```bash
target/debug/neha bot show "$BOT_ID"
```

For a Hosted Computer, `neha bot show` prints the Bot's own folder as `Working directory:`: `$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-folder>`. A Bot created before readable folder names keeps `<bot-id>` as its folder. A new Bot's folder name comes from its name and stays locked when the Bot is renamed or moved.

Send a Message and wait for the Bot's reply, including any steps it took on its Computer. Without `--bot` or `--chat`, the command uses your Primary Bot, which is Neha here:

```bash
target/debug/neha bot primary
target/debug/neha chat send "hello"
```

Name Scout with `--bot`, or its Chat with `--chat`, to talk with that Bot instead:

```bash
target/debug/neha chat send --bot "$BOT_ID" "hello"
```

The CLI prints the Bot's reply and the run that produced it. Read Scout's whole Chat:

```bash
target/debug/neha chat read "$CHAT_ID"
```

Give the Bot its instructions under **Working instructions** in its settings, then ask it in the Chat for the lasting Guidelines it should follow. [Memory](memory.md) covers the instructions, Guidelines, and Notes it keeps, and how to read or clear them.

To ask about part of a reply in a one-to-one Chat, select the passage or tap a sentence on your phone, then choose **Quote**. Type your question and send it. Quoting another passage replaces the first without changing your draft. **Undo** restores the previous quote. Select a quote in your draft or a sent Message to find the original passage. If the Chat scrolls, **Back to where I was** returns to your reading position.

A long Chat is summarized as it grows: the Chat keeps every Message and shows the marker **Earlier Messages were compacted** where a compacted part ends. [Memory](memory.md#long-chats-and-groups) covers it.

A Bot can also write files, read them back, and run shell commands in its own folder inside its Computer's working directory; on a Local Computer, the working directory root is the one you set for that machine. [Let a Bot work on its Computer](tools.md) shows how.

## A Bot does one thing at a time

A Bot works on one request at a time. A Message that arrives while the Bot works joins that request at its next step, so the Bot reads it and carries on with the same work. To start a new request after the current one, choose **Queue for later** in Settings → Preferences → While a Bot is working, use `neha preference set queue`, or queue one Message. A Message that arrives while the Bot waits for your approval or credential answer queues behind the active Runs. Sending never stops the earlier request.

A Message that answers an open Question settles it instead, and the same run continues.

Send a request that keeps the Bot busy, such as a shell command that waits:

```bash
target/debug/neha chat send "Run 'sleep 5' in the shell, then tell me the exit code."
```

Wait until that terminal prints `running`, then send another request from a second terminal. The second send prints its queue place. After the first run answers, the second run starts and prints the Bot's reply.

A Message that arrives while earlier requests wait in the queue joins that queue instead. A request waits in the queue when another client's request is already running ahead, the Computer is being reset, or Local Standing Work is waiting for its offline machine. An offline Local Computer no longer holds an ordinary request; its Computer tools answer offline. The browser client shows the waiting request and how many requests are ahead of it, and the CLI prints its place, such as `queued (position 2)`.

A Run can be stopped without sending a Message. In the browser, choose Stop on the work row above the message field in a single Chat, or in the Chat header in a Group, while the Bot works or waits: the Chat shows a quiet row that says the run stopped, and a new Run may start beside it. Stopping ends the run without a reply, and a run that only waits in the queue has nothing to stop.

`neha run show <run>` prints a run's status, `position N` while it waits in the queue, and no position once it starts. A stopped run prints `cancelled` as its status.

A script that already knows a run's id can stop it from the CLI while it works or waits:

```bash
target/debug/neha run stop "$RUN_ID"
```

The command prints `Stopped run <id> (cancelled).` It refuses a run that already ended. Without a terminal, `chat send` prints the run's id while the run waits for an approval or credential answer. It does the same for a Question.

The id also appears in the last line when the run finishes; while the run only works, another client shows the id. The browser's Stop control needs no id.

A Run can keep a plan of the work the Bot means to do for the request. Print it with:

```bash
target/debug/neha run plan "$RUN_ID"
```

The command prints `Plan for run <id>: 1 of 3 done`, then one line per entry with its state in brackets, such as `  [doing] Buy the ticket`. It changes nothing. A Run with no plan prints `Plan for run <id>: no plan`.

## Put a Bot on a Local Computer

A Local Computer is the machine where Neha runs: a Neha process that connects out to the Space and runs each Bot's actions in the Bot's own folder inside that Computer's working directory on the machine.

The Space runs in one terminal. Open another terminal and pair this machine. A Space on this machine shares direct loopback with the command, so the Space offers a Local ticket and the command asks you to confirm; no code is typed:

```bash
target/debug/neha computer pair
```

Answer `y`. It prints `Paired Computer <id> with <url>.`; the Computer belongs to you. A machine on another network, or a Space behind a proxy or in a container, pairs differently: pass `--space <url>` and the command prints an eight-letter Pairing code, shown as `XXXX-XXXX`, that expires after fifteen minutes. In Settings → Computers, choose **Add a computer → Add another computer or server (command line)** and enter the pairing code, or run `neha computer add <code>`. [Computers](computer.md#pair-another-machine) covers both paths.

Then start the daemon and keep this terminal open:

```bash
target/debug/neha computer run
```

In another terminal, list the Computers and create a Bot on the Local one. `computer list` prints each Computer's id, name, kind, sharing, state, and working directory; this machine shows `local` and the Space's Hosted Computers show `hosted`. The working directory column shows this machine's working directory root, and the daemon's `Working directory:` line names the root it serves:

```bash
target/debug/neha computer list
target/debug/neha bot create Runner --computer local
RUNNER_ID=$(target/debug/neha bot list | awk '$2 == "Runner" {print $1; exit}')
```

Without `--computer`, a new Bot goes on your Default Computer; `--computer local` puts it on your paired Local Computer. `--computer hosted` gives the Bot a new exclusive Hosted Computer of its own, and a Computer id names any Computer you own.

A Local Computer has one working directory on the machine. Set it in **Settings → Computers**, or with `neha computer update <computer-id> --workspace <path>`. A new pairing defaults the Local Space to `~/.neha/local` (`%USERPROFILE%\.neha\local` on Windows) and another paired Space to `~/.neha/<space-slug>` (Windows `%USERPROFILE%\.neha\<space-slug>`). New Bots get a readable folder inside it, locked at creation; older Bots keep `<bot-id>`. Changing the working directory moves no files and applies to later runs. [Computers](computer.md#working-directory) covers validation, the folder layout, and the missing-directory behavior.

Ask the new Bot to work:

```bash
target/debug/neha chat send --bot "$RUNNER_ID" "pwd; echo hi > a.txt"
```

The first action on this Local Computer follows its execution policy. A machine paired with `neha computer pair`, from a remote Space, or by a desktop Local Space starts at Ask once, so type `a` at the card to allow it; a desktop Local Space asks on that first action in Chat instead of at startup. [Approvals](approvals.md) covers the other answers.

The Bot works in its own folder on the machine, `~/.neha/local/<bot-folder>` for a Local Space (Windows `%USERPROFILE%\.neha\local\<bot-folder>`) and `~/.neha/<space-slug>/<bot-folder>` for another paired Space, and `pwd` prints that folder. A new Bot's folder name comes from its name; a Bot created before readable folder names keeps `<bot-id>`. A pairing saved before this change keeps its recorded root, such as `~/.neha/computer-workspaces/<slug>` or the version 1 `~/.neha/workspaces/<bot-id>`; [Computers](computer.md#the-local-computers-working-directory) covers the layout. The machine needs no sandbox: after your consent, commands and file tools run natively with your `PATH` and installed tools, at any directory depth, and a path you name in the Chat works directly. Files move through the Bot's shell with `neha file get` and `neha chat send --file`. [Computers](computer.md) covers [the execution policy](computer.md#the-execution-policy), pairing, offline behavior, and [moving a Bot](computer.md#moving-a-bot).

## Manage a Bot in the browser

Choose **Search** or **+** at the top of the roster to find a conversation or create a Bot, Group, or Board. Your name at the bottom opens the account menu and **Settings**. Open **Workspace** for **Boards**, **All Tasks**, **Automations**, and **Plugins**. On a phone, tap the stacked layers icon at the bottom right.

Choose a Bot to open its Chat. Your Primary Bot sits at the top of the roster as a larger avatar, without a star. While you’re in a different Chat on a computer, hover over the Primary Bot or focus it with the keyboard to preview its latest message without switching Chats. Press Escape to dismiss the preview.

Select the Bot's name in the Chat header to open its overview. On wide screens it starts closed; this browser remembers whether you leave it open or closed. When the Chat has room for both columns, the overview docks beside it; otherwise it covers only the Chat and leaves the roster usable. On phones it opens as a separate page with Back and the **Bot settings** action. Closing it keeps your draft.

- In **Activity**, select the current work to see its [plan or Run details](usage.md#run-activity). Under a Computer, select **Background processes** to see what is still running and what ended recently. **Scheduled tasks** links to the Bot's Automations. Expand **Details** for the Computer's kind, sharing, and working directory.
- **Library** lists the Pages and Files you can read, grouped by date, with pinned items first.

Drag a divider beside the roster or the overview to resize the columns; double-click a divider to restore its width, and this browser remembers the widths. On a wide desktop, drag the roster divider left past its list size to fold the roster into an avatar rail; drag it right to expand the list again. Drag the overview divider past its narrowest width and release to close it, or drag back before releasing to cancel. The arrow keys fine-tune a focused divider, Shift takes a larger step, Home and End reach its bounds, Enter resets it, and Escape cancels a drag.

**Settings → Preferences** groups theme, language and time zone for this browser separately from sending choices that follow you across devices. Settings has one flat navigation in two untitled groups: Preferences, Models, Computers, Channels, Approvals, and Vault; then Usage, Members, and Account & security. A personal Local Space hides Members and labels the last entry **Devices & security**; a multi-member Local Space keeps **Account & security** inline. A Hosted Deployment replaces the inline Account entry with an **Account & security in Console** link at the bottom. **Preferences** also holds **Notifications** and **Experimental features**, with **Space experimental features** after the personal group on a multi-member Local Space or Hosted Deployment. No General section exists: in a shared Space the Space's name sits at the top of **Members**, where the Space Owner renames it; the Model policies sit in **Models**, and the Automations pause sits on the Automations page. In Neha Desktop, language and time zone move to **This app** because the app keeps them across restarts, port changes, and updates; **Display** holds theme for the current view. Choose **Follow system** to use the device's language or time zone, or **System** for the theme. Open a preference to compare its options before changing it, and search the time zone picker by region, zone name, or UTC offset.

The roster offers New Bot when the Space has a default Model, or when it allows Personal Providers and you have a usable Personal Model of your own. Name the Bot there, choose its shape and color if you want more than the name's picture, and pick its Computer: the choice defaults to your Default Computer and lists the Local Computers you paired; one that is offline cannot be picked. When the Space has no default Model, the new Bot takes your usable Personal Model.

**New Bot** opens the new Chat right away. If you ask a Bot to create another Bot in a Chat, you stay in that conversation. Choose **Open Chat** under the reply to start working with the new Bot. If its working instructions could not be saved, choose **Set instructions** to finish setup without creating another Bot. In a new Chat, choosing a suggested prompt puts it in the message box for you to edit before sending.

To create a Bot from the CLI:

```bash
target/debug/neha bot create "Scout Two"
target/debug/neha bot create Runner --computer local
```

Open **Bot settings** from the top of the overview or the Bot's roster menu. The owner can change the Bot's picture, name, description, and **Working instructions**. Select a row with a right arrow, such as **Memory**, to open it. **Model** and **Reading voice** have their own controls; the voice applies only to this device. Back returns one page at a time without losing your place in the list.

**My notifications** controls your own alerts. **Group response mode** changes how the Bot responds in Groups, not in your one-to-one Chat. Your Primary Bot has no **Share** button. **Automations** previews the Bot's Automations by name and state. To pause, run, delete, or check past runs, choose **Manage in Automations**. Expand **Tools & permissions** for **Run Computer**, **Tools & credentials**, and **Approval rules**. **Usage & runs** is available without expanding the list.

Choose another Model or thinking level in **Model** or from the Model control beside the message box. When the Bot follows the Space's default, hover over the control to see the Model and thinking level. Choosing a Model changes the Bot, not just the next Message. A Model that is no longer available stays named and marked. Move the Bot to another Computer you own from **Tools & permissions → Run Computer**.

For a Bot on a Local Computer, **Tools & permissions → Run Computer** shows the Bot's folder in the Computer's working directory, the Computer's execution policy with a link to **Settings → Approvals**, and the Computers the Bot may use; current native Local Computers no longer show the older folder-grant or full-access controls. **Settings → Approvals** holds the approval mode with the review Model picker in place once **Auto review** is chosen, your **Ask first** and **Never ask** exceptions with an **Advanced** fold for hand-built rules, a shortcut to **Plugins & tools**, and **Personal computers**, where each Local (three tiers) or SSH (two tiers) Computer you own switches its execution policy in place; [Approvals](approvals.md#manage-approval-settings) covers the page. **Tools & permissions → Approval rules** lists the Bot's Ask and Allow rules read-only with delete and **Manage in Approvals**.

**Settings → Models** shows the default Model and connected Providers. When Personal Models are available, the **Models shown** control switches between **Space** and **My models**. On a Space with more than one Member, the Space scope starts with **Allow Personal Providers**, the switch that lets Members connect their own Providers. An Admin chooses the Space's **Review model** for Auto review in **Settings → Approvals**. Use the add action to connect another Provider. Removing a Provider removes its Models and saved key; Bots that used them keep their choice and their next request fails until you choose another Model. Turning **Allow Personal Providers** off reaches open Chats at once: a Chat on a Personal Model stops working without a reload. When another Model is usable, the Model control beside the message box reads **Choose model** and its chooser hides Personal Models; when no Model is usable, the Chat explains that Personal models are turned off in this Space and offers **Open Models settings** to an Admin or asks a Member to contact a Space Admin.

**Settings → Computers** lists your current machines, starting on **My computers**, including paired machines that are offline. On a multi-member Local Space or Hosted Deployment, an Admin with Space Computers can switch to **Space computers** at the top of the list. Open one to manage its Bots, permissions, and working directory. On a phone, the back arrow returns to the list, then to Settings. Choose **Add a computer** for another machine. A worker-backed Space offers **Wake** and **Stop** on its Hosted Default Computer. In the desktop app, a Local Deployment without a Hosted sandbox starts this machine with its Local Space and keeps every Space you added this computer to online in the background; a dropped daemon retries on its own, and quitting Neha takes this computer offline.

Notifications are opt-in for each installed browser. You can mute one Bot under **Notifications** in its settings or from its roster row menu, one Group from its header, or the whole Space in Settings → Preferences → Notifications. The same section turns notifications on or off for this device. A mute applies across your devices and leaves unread and waiting state unchanged.

Desktop activity can skip push notifications while you use a desktop client. [Notifications](notifications.md) explains which notices are skipped and which still arrive.

On a Space that runs worker-backed Hosted Computers ([container](container.md)), create one in Settings → Computers, choosing its name and whether it is shared or exclusive. Open its details to rename it or open a Bot's Chat and Screen; its menu offers **Make exclusive (one Bot only)** while it is shared with at most one Bot, and **Share with my Bots** while it is exclusive. An Admin also sets the per-member and per-Space Hosted Computer limits in Settings → Computers → Space computers on a multi-member Local Space or Hosted Deployment, or with `neha space quotas set`. A Local Space creates Hosted Computers with `neha computer create` or `neha bot create --computer hosted`. Set the Space's default Model in Settings → Models.

A Hosted Computer you created offers a reset in Settings → Computers; it asks for confirmation first, and it clears every Bot's directory in the Computer's working directory. A Bot moves under **Advanced settings → Computer & permissions** in its settings.

The CLI does the same work. Read the ids from the lists, then rename a Bot and set the default Model:

```bash
BOT_ID=$(target/debug/neha bot list | awk '$2 == "Scout" {print $1; exit}')
target/debug/neha bot rename "$BOT_ID" "Scout Two"
MODEL_ID=$(target/debug/neha model list | awk '/  tools/ {print $1; exit}')
target/debug/neha model default "$MODEL_ID"
```

[Approvals](approvals.md) covers Approval rules and the answers, and [Computers](computer.md#the-execution-policy) covers the Local Computer's execution policy.

## Invite someone else

On a multi-member Local Space or a Hosted Deployment, an Owner or Admin opens **Settings → Members** (labeled **Members & invitations**) and chooses **Invite member**, or creates the invitation from the CLI. A personal Local Space hides Members and invitations; use the CLI to create the invitation, after which the Space becomes multi-member and the full collaboration Settings returns. The browser shows the link and its QR code once, when the Space invitation is made; share either with the person you invite before choosing **Done** or leaving the Members section. The list keeps the pending invitation without showing the link or QR code again.

```bash
target/debug/neha invitation create
```

The command prints the link once. The Space invitation admits one new User as a Member and expires after seven days. Each link stands on its own, so you can invite several people at once.

List the pending Space invitations and when each expires, or revoke one before it is used. Pass `--for "Alice"` to label a Space invitation, and the list shows the label:

```bash
target/debug/neha invitation list
target/debug/neha invitation link <invitation-id>
target/debug/neha invitation revoke <invitation-id>
```

`invitation link` prints a pending link invitation's link again for its
creator, a Space Owner, or an Admin.

The invited person opens the link in an app or a browser, chooses a username and password, and joins as a Member. An existing Account signs in and accepts the invitation. A used or revoked Space invitation admits no one. In a Local Space, the link works only from a device that can reach the machine that runs the Space.

The join also creates Neha on the Member's own Default Computer, whatever Providers or default Model the Space has. It becomes the Member's built-in Primary Bot, and the browser opens its Chat directly; until a Model is usable, the Chat shows the Provider form. Rename Neha from its settings page, or with `neha bot rename`. A Member who joins a Local Space that has no Hosted sandbox, from a device that has not paired a computer, sees **Pair your computer to start talking to Neha** instead. Choose **Add a computer** to open Settings → Computers; pairing creates Neha automatically.

The Space Owner can make the new Member an Admin in **Settings → Members** (labeled **Members & invitations**, on a multi-member Local Space or Hosted Space). Open that Member's actions and confirm the role change, or use the CLI:

```bash
target/debug/neha user list
target/debug/neha user role <name> admin
```

`neha user list` prints each User's role and display name. The role command takes a display name or an identifier.

## Share a Bot with the new Member

Open **Bot settings → Share → Use together** on a Bot you own. Select the new Member and confirm. To give them a separate Bot instead, [send a copy](users.md#send-a-copy). The following command shares the same Bot with everyone, including Members who join later:

```bash
target/debug/neha bot share "$BOT_ID" --everyone
```

Each User you allow gets a Chat of their own with the Bot, and you cannot read it. [Share a Bot](users.md#share-a-bot) covers the choices and how to stop sharing.

Several Users and Bots can also share one stream in a Group. [Chat in a Group](groups.md) covers creation, member management, mentions, replies, parallel Bots, and Group Approvals.

## Send a file

A Message can carry up to 10 files of up to 32 MiB each. Send one or several with `--file` and ask the Bot to work on them. This Space now has two Chats, so name the Bot:

```bash
printf 'remember the milk\n' > notes.txt
target/debug/neha chat send --file notes.txt --bot "$RUNNER_ID" "Read the attached file and tell me what it says."
```

[Send and receive Files](files.md) shows how to list and download Files, and how the Bot takes a file into its own directory and delivers one back.

## Open a File in the browser

A Bot delivers a File with a Bot Message. Choose a PNG, JPEG, WebP, or GIF preview to open the original image; several images open in one viewer with arrow-key navigation. Audio plays in the Chat with a progress bar and speed controls, and a PDF opens in a preview without saving a copy first. On a desktop, hover over the preview or focus it with the keyboard to see the name, size, and download control. Touch screens show them below the picture.

Every file type keeps a download control, so a downloaded File opens in the application the machine names for its type. The CLI downloads the same File with `neha file get <file-id>`, from an id that `neha chat files` prints.

## Search the record

The browser client has one Search surface. The Search entry at the top of the roster opens it, and Cmd/Ctrl+K opens it from anywhere, including the composer.

From the search field, press Down to focus the first match or Up to focus the last. Use the arrow keys to move between results and Enter to open one. On a phone, Back returns to the screen you searched from.

The surface searches the newest Messages, Files, Pages, Bots, Groups, and Boards you can read, grouped by kind. Each result states where it is, who wrote it, when the record holds it, and the words that matched. Choosing a Message opens its Chat or Group at the Message, a File opens the Message that carries it, a Page opens its viewer in the Chat or Group (or in the Board's Library, or the shell when its container is gone), a Bot opens its Chat, and a Group opens its stream.

Group Messages and Files are searched only for current members. Open the Group to read its complete stream; [Chat in a Group](groups.md#read-the-stream) covers its history.

Narrow the search to one Bot, to Messages that carry a File, or to a time range: the past 24 hours, the past 7 days, or the past 30 days. Show older results widens the search to older matches. Escape closes the surface and gives the focus back to the control that opened it.

The CLI searches the same record:

```bash
target/debug/neha search budget
target/debug/neha search budget --chat "$CHAT_ID" --older
target/debug/neha search budget --bot "$BOT_ID" --since 2026-01-01T00:00:00Z
target/debug/neha search portfolio --kind page
```

`neha search` prints each kind's matches with the place, the author, the time, and the words that matched. `--kind` keeps one kind: `message`, `file`, `page`, `bot`, `group`, `board`, or `canvas`. A Page matches by its title and prints the Chat, Group, or Board it came from. `--file` narrows to Messages that carry a File, `--until` ends a time range, and `--older` widens the search. Another User's Chats, the Vault, and a Bot's memory are never searched, and a Page appears only for the people its sharing admits (see [Messaging](../specs/messaging/README.md)).

## Keyboard shortcuts

| Shortcut | What it does |
| --- | --- |
| Cmd/Ctrl+K | Opens Search |
| Cmd/Ctrl+Alt+N | Opens New Bot |
| Cmd/Ctrl+1–9 | Opens the Chat of the Nth roster row |
| Alt+↑ and Alt+↓ | Opens the previous or next Chat in roster order |
| Escape | Closes the surface that covers the others and returns the focus |

Every shortcut in the table reaches the page. Browsers keep Cmd/Ctrl+N for a new window and Cmd/Ctrl+Shift+N for a private one, so New Bot uses Cmd/Ctrl+Alt+N; the roster's New Bot entry does the same.

A shortcut other than Cmd/Ctrl+K and Escape does nothing while the focus is in a text field.

## Connect a client over the network

A Space that a desktop or phone client reaches over the network sits behind a
trusted TLS proxy. The proxy forwards to the Space's loopback listener and
preserves the public `Host` and `Origin` headers. Start the Space with its
public origin, and name the loopback proxy so sign-in limits count each
client rather than the proxy:

```sh
NEHA_DEPLOYMENT_MODE=standalone NEHA_TRUSTED_PROXIES=127.0.0.1 \
  NEHA_PUBLIC_URL=https://space.example.com neha serve
```

The printed invitation uses that public origin. The Space accepts the proxy's
Host and `https` Origin, issues a `Secure` session cookie, and redirects a
loopback browser request to the public origin. Do not expose the loopback
listener directly; terminate TLS at the proxy. A desktop client connects with
the Space URL, or with the invitation link for a Space that has no User yet.

For the same origin from a host, `NEHA_DEPLOYMENT_MODE=standalone neha serve
--domain space.example.com` works too. [Serve a Space on a domain](deploying.md)
covers the proxy, phone installation, and limits. On your own computer,
[Reach a Local Space from a phone or another computer](remote-access.md) covers
the QR connection.

## Restart and sign in again

Stop the Space with Ctrl-C. Start it again with the same `NEHA_HOME`:

```bash
target/debug/neha serve
```

The record, the Provider, the Bot, and the Messages survive. A new Space run prints no invitation. Sign in with the saved account:

```bash
target/debug/neha login --url http://neha-<hash>.localhost:7337 --name Ada
```

When the Deployment has a new root origin, or the saved credential is gone, pass `--url` with the root origin the CLI prints. Then read the old Chat again; it contains every recorded Message.

On a terminal with no password prompt, sign in with a device code instead. Open terminal sign-in under **Devices & security** in a personal Local Space, under **Account & security** in the Console on a Hosted Deployment, or under Settings → Account & security on a multi-member Local Space, to copy the command for this Space. Run it on that terminal, then open the printed link and allow the sign-in once; the page shows the code so you can match it with the terminal's. Running `neha device approve <code>` on another signed-in terminal does the same:

```bash
target/debug/neha login --url http://neha-<hash>.localhost:7337 --device-code
```

The terminal's session lasts until it signs out; closing the terminal does not end it. End it from the same place—**Devices & security** in a personal Local Space, **Account & security** in the Console on a Hosted Deployment, or Settings → Account & security on a multi-member Local Space—when you no longer need it, and keep its credential private.

Signing in saves the Deployment credential on this machine, so a second terminal does not sign in again. `neha space list` names the reachable Spaces, and `neha space use <address>` picks one without a new code. `neha whoami` prints the live Account and selected Space Membership; `neha logout` ends the Host Session and removes the credential.

## Export a Local Space

To move a Local Space to another deployment, open Local Settings → **Devices &
security** in the desktop app and choose **Export local data**, run
`neha space export --to <archive.tar.gz>` against a running Space, or stop the
Space and run `neha space export --offline --to <archive.tar.gz>`. The archive carries the
Space's record, Files, and installed Plugins without keys, Vault values,
Sessions, or password hashes. An Operator imports it with
`neha operator space import <archive.tar.gz> --owner <account>`. See
[Exporting and importing a Space](multi-space.md#exporting-and-importing-a-space)
for the selection flags, rollback behavior, and limits.

## Limits

- The Hosted Computer runs in a `bubblewrap` sandbox on the Space's machine. The sandbox mounts the machine's system directories read-only and the Computer's working directory root as the only place where files persist; the run starts in the Bot's own directory inside it, and Bots on the same Computer can reach each other's directories. It has its own `/tmp` and process list, and it shares the machine's network. It cannot see the Space's record, its secrets, its File store, or another Computer's working directory.
- In a Local Space, Hosted Computers run only in the Space process. Starting, stopping, or deleting one on demand, and worker containers or a Supervisor, are not available there.
- A Vault entry reaches a Bot's shell and skill scripts on a Local Computer and a Hosted Computer. The file tools receive no Vault value. In a Local Space a Hosted Computer runs in the Space process and has no Screen, while a worker-backed Hosted Computer has a Screen its User can watch and take control of. [Approvals](approvals.md) covers the gate.
- Boards are outside this guide. Groups support shared history, member management, mentions, replies, parallel Bots, and Approvals; [Chat in a Group](groups.md) covers their limits.
- Removing a User or leaving a Space, resetting a forgotten password, and managing devices and sessions are outside this guide.
- The browser client covers joining, the first-run Owner setup, one-to-one and Group Chat with its live state, tool activity, and the Approvals, Questions, and Credential requests that wait, plus Tasks, search, the Bot settings page, the Settings dialog, and the unified Computers page with **My computers** and **Space computers** scopes. Notifications are available in an installed browser client on a public HTTPS origin; see [Notifications](notifications.md).
- The browser client previews PNG, JPEG, WebP, and GIF Files in the Message and in the image viewer; every other file type, and every download control, downloads the File.
- The Bot's settings page shows a Bot's picture and who can use it. The owner can choose another picture color and roll a new result there. Other Users read the picture.
- A Bot on a worker-backed Hosted Computer does not ask before screen actions; an Ask rule it has for a screen tool still asks. **Advanced settings → Approval rules** in its settings lists and removes those rules for a Skill's script or an MCP server's tool.
- While you wait for a reply, a row above the message field shows the Bot's current plan entry, tool, or working state. When an arrow appears, select the row to see progress without losing your draft. If the Run fails, the conversation shows why.
