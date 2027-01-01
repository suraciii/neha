# Quick start

[English](quickstart.md) | [简体中文](zh-CN/quickstart.md)

This guide gets you from a fresh Neha installation to your first conversation with a Bot—including running real tools on a Computer, attaching files, and inviting a teammate.

If you have not installed Neha yet, pick a download or deployment path in [Install Neha](install.md).

## Start Neha and create your account

### With Neha Desktop (macOS or Windows)

1. Open **Neha** and choose **Start on this computer**.
2. Neha creates a Local Space, sets up your account automatically, and opens your Chat with **Neha** (your built-in Primary Bot).
3. Your computer is paired automatically as a Local Computer in **Ask once** mode, so Neha asks for your consent in Chat the first time a Bot tries to run a command.

### With the Linux binary or CLI

Start a Space with a dedicated data directory:

```bash
export NEHA_HOME="$HOME/.local/state/neha"
neha serve
```

On an empty home, `neha serve` prints a one-time `Setup:` link:

```text
Neha is listening on http://127.0.0.1:7337
Setup: http://neha-<hash>.localhost:7337/setup#<secret>
Local browser: http://neha-<hash>.localhost:7337
```

Open the `Setup:` link in your browser, choose a username and a password (at least 8 characters), and sign in. The first User becomes the Space Owner and Operator.

You can switch the interface between **English** and **Simplified Chinese** on the sign-in page or anytime under **Settings → Preferences**.

### Join as the Space Owner from the CLI

To drive the Space from the terminal as well, join with the same one-time `Setup:` link (or sign in later with `neha login`):

```bash
neha join 'http://neha-<hash>.localhost:7337/setup#<secret>' --name Ada
neha whoami
```

Credentials are stored in `$XDG_CONFIG_HOME/neha/credential.json` with mode `0600`. On a headless terminal, run `neha login --url <origin> --device-code` and approve the code from your browser or another signed-in terminal with `neha device approve <code>`.

## Connect a model provider

In your first Chat, connect a Model to start writing. On a phone, use the globe at the top right to change the language. If someone else connects the Model, select **Check again**. The message box appears when a Model is ready.

### In the browser

1. Choose a Provider such as OpenAI or Anthropic, or choose a custom endpoint.
2. Paste your API key. If the endpoint cannot list its Models, enter the Model names it accepts. Connect the Provider. Your API key is encrypted at rest under the Space's master key.
3. Open **Settings → Models** to check the Space default. When you have another enabled Model that can call tools, select the current default to change it. Check the Provider name when two Models have the same name.

To connect another Provider, choose **Add Provider** and search by name. Settings enables all Models the Provider lists. Expand the Provider to turn individual Models on or off. To turn off the default Model or its Provider, choose a different default first. Turning a Provider off keeps its Model choices for when you turn it back on.

### From the CLI

Connect a provider from the built-in catalog:

```bash
neha catalog list
NEHA_PROVIDER_KEY=sk-... neha provider connect openai
```

Or add any custom OpenAI-compatible, OpenAI Responses, or Anthropic endpoint:

```bash
NEHA_PROVIDER_KEY=sk-... neha provider add \
  --base-url https://api.example.com/v1 --discover
```

Check connected providers and models, and set the default model:

```bash
neha provider list
neha model list
neha model default <model-id>
```

## Chat with Neha and create a Bot

Every Member has a built-in Primary Bot (**Neha**) at the top of the sidebar. Your Primary Bot can chat, use tools, and help manage your Bots, Groups, and Tasks (with Approvals for destructive or sensitive changes). Quick questions stay right in your Chat; when work grows into an ongoing project or multi-turn design, your Bot can set up a Group and track each topic as a Task—posting a clickable Task Card in Chat and surfacing the Group's **Board** view automatically.

Send your first message in the browser. On a phone, a short draft stays beside Send. When you insert a line break or the text wraps, the draft expands above the controls. Delete back to one line to bring them alongside it again.

Or send a message from the CLI:

```bash
neha chat send "Hello! Summarize what you can do."
```

Create a dedicated Bot for a specific role (for example a researcher or coder):

- **In the browser**: choose **+ → New Bot** at the top of the sidebar or press `Cmd/Ctrl+Alt+N`. Enter a name and choose **Create Bot** to open its Chat. You can also add a description, expand **Instructions** to explain how the Bot should work, or choose another **Computer** if one is available. Otherwise the Bot uses the Default Computer. If the Space has no default Model, the form names the Personal Model the Bot will use.
- **From the CLI**:

  ```bash
  neha bot create Scout --description "Research and release notes"
  BOT_ID=$(neha bot list | awk '$2 == "Scout" {print $1; exit}')
  neha chat send --bot "$BOT_ID" "Check the files in your workspace."
  ```

To change the picture, select it beside the name. Each of the six styles keeps its own adjustments when you switch. Use **Undo** or `Cmd/Ctrl+Z` to step back. Choose **Done** to apply the picture, or close the editor to keep the original.

To start from a `.neha-bot` file or a public link, choose **From template** at the bottom of the form. [Bot templates](bot-templates.md#import-a-template) explains what gets copied.

Each Bot gets its own folder in its Computer's working directory. A Bot works on one request at a time. Messages sent while it is busy join the active work unless you choose **Queue for later** in **Settings → Preferences** (`neha preference set queue`).

By default, while the Bot works, the square at the end of the empty message box stops the Run. Type a Message or attach a File and the square changes to a send arrow. You can also stop a Run with `neha run stop <run-id>`.

## Manage a Bot in the browser

Select a Bot's name in the Chat header to open its overview sidebar:

- **Activity** shows the Bot's current work, its Computer, and its Automations. When the owner gave the Bot a description, **About** shows those words under four lines with an in-place expand; an empty description shows no About block. For recent work, look for the title or the request that started it. Select the entry for details.
- In Bot settings, **Usage & runs** opens the Bot's Activity page. **Current work** shows **Status**, **Concurrency**, **Computer**, and folded **Plan** and **Tools** details; **Recent work** starts with six Runs and **Load more** reveals more and reads older Runs; **Usage** groups token counts and cost for all retained Runs, the last 7 days, and the last 30 days. Select a Run to open Work details.
- When several Runs are active, the overview shows a **Current work** card with waiting, running, and queued counts. Select it, the queue row above a message field, or the **Active** row in the Activity page's **Current work** section to open the Active work list; the list groups waiting, running, and queued work, and each row opens its conversation, thread, or process.
- **Library** collects Pages and Files the Bot sends you. Pinned items appear first. To find a File you uploaded, use [Search](#search-the-record).
- The Bot's picture, name, and description are the reading entry: select the picture to open the picture chooser in Bot settings, or the pencil beside the name to open Bot settings with the name and description ready to edit. A long name stays cut inside the row, and the full name is always readable in Bot settings.
- **Bot settings** lets the Bot's owner edit the same name and description, **Working instructions**, **Memory**, **Automations**, **Model**, **Voice**, **Notifications from** the Bot, the Group response mode, and **Tools & permissions** (Computer, MCP tools, credentials, and Approval rules). The owner's **Share** entry sits at the end of the identity row, while a reader the Bot is shared with sees a read-only **Who can use it** row. **Voice** is this browser's read-aloud preference for the Bot, not a Bot setting: it stays on this device.

You can also share a Bot's setup offline as a `.neha-bot` template (excluding credentials and private notes) from **Share → Send a copy** in Bot settings or via `neha bot template export` and `neha bot import`.

## Let a Bot work on a Local Computer

Neha Desktop pairs the computer running its Local Space automatically. For another computer, open **Settings → Computers** and choose **Add your own computer** or **+**. In Neha Desktop on the computer you want to add, sign in to the same Space and confirm **Add this computer**. For a server, use [Pair via command line](computer.md#pair-another-machine). Pairing in Settings does not grant an existing Bot access; choose a Bot in the computer's details afterward.

On Linux, pair with a Space running on the same machine and keep the terminal open:

```bash
neha computer pair
neha computer run
```

Create a Bot targeting that Local Computer:

```bash
neha bot create Runner --computer local
neha chat send --bot Runner "pwd && echo hello > hello.txt"
```

Because a Local Computer runs commands natively as your OS user, it starts in **Ask once** mode and pauses for your Approval card before its first action. See [Computers](computer.md) and [Approvals](approvals.md) to configure execution policies, SSH Computers, and container-backed Hosted Computers.

## Send and view Files

Drag and drop up to 10 files (up to 100 MB each) into any Chat, or attach them from the CLI:

```bash
printf 'remember the milk\n' > notes.txt
neha chat send --file notes.txt "Summarize the attached file."
```

Images and audio preview or play inline in the browser, and PDFs open in an in-app preview dialog; other file types keep a one-click download button. From the CLI, list Chat files with `neha chat files` and download with `neha file get <file-id>`. See [Send and receive Files](files.md).

## Search the record

Press `Cmd/Ctrl+K` or choose **Search** in the sidebar. Reopen a recent Bot, Group, or Board, or type words from a Message, File name, Page title, or Canvas. You can also search for a Bot, Group, or Board by name.

Use the arrow keys and Enter to open a result or expand a long group. If the same words appear in a Message and its attachment's name, you can find each in its own group. If all the matches in a group come from one Chat and one author, the heading shows the source. Matches from the same minute also share a time. Group conversations keep the source on each row.

Select **With a File** to see matching Files first, followed by matching Messages with attachments. You can also narrow the search to one Bot, Group, or Board or choose a time range. **Clear filters** keeps your search words.

From the CLI:

```bash
neha search budget
neha search release --kind page --since 2026-01-01T00:00:00Z
```

Other Users' Chats, Vault secrets, and Bot Memory are never returned in Search.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Cmd/Ctrl+K` | Open Search |
| `Cmd/Ctrl+Alt+N` | Create a new Bot |
| `Cmd/Ctrl+1`–`9` | Switch to the Nth sidebar conversation |
| `Alt+↑` / `Alt+↓` | Previous or next conversation in the sidebar |
| `Cmd/Ctrl+D` | Start voice dictation when the message box is empty |
| `Escape` | Close the active overlay or dialog |

## Invite teammates and share Bots

When you want to collaborate in a Space:

1. Create an invitation in **Settings → Members & invitations** (or run `neha invitation create --for "Alice"` from the CLI).
2. Share the one-time invitation link or QR code (valid for 7 days).
3. To share a Bot you own, open **Bot settings** and select **Share** beside the Bot's name, or run `neha bot share "$BOT_ID" --everyone`. Each Member gets their own Chat with the shared Bot.

See [Share a Space with other people](users.md), [Chat in a Group](groups.md), and [Boards and Tasks](boards.md).

## Connect a client over the network

To reach a Local Space from your phone or another laptop, use Direct Access, a self-hosted Relay, Tailscale Serve, or a reverse proxy—see [Reach a Local Space from a phone or another computer](remote-access.md).

To host a permanent Space on your own domain behind Caddy or Nginx, see [Serve a Space on a domain](deploying.md) or [Run a Space in containers](container.md).

## Next steps

- [Watch and control a Bot's Screen](screen.md) — watch live work and take control at any time.
- [Automations](automations.md) — schedule recurring tasks and command watchers.
- [Vault](vault.md) — give Bots credentials safely without exposing them to the model.
- [Chat channels](channels.md) — talk to your Bots from WeChat or Telegram.
- [Upgrade a Space](upgrading.md) — back up, verify, upgrade, and roll back safely.
