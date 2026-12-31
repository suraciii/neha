# Let a Bot work on its Computer

This guide shows a Bot using the built-in tools to work in its own directory inside its Computer's working directory, and on a Hosted Computer in the rest of that working directory: a shell, file reads, file writes, and file listing. It follows [Quick start](quickstart.md), so the Space, an Admin, the Provider, the Bot, and the Chat already exist. It describes a Bot on a Hosted Computer; [Computers](computer.md) covers a machine of its own.

## What the Bot has

A Bot has five tools for files and commands, all starting in the Bot's own folder or a Run's chosen directory:

| Tool | What it does |
| --- | --- |
| `shell` | Runs a shell command in the Bot's directory (POSIX `sh` on Hosted, SSH, macOS, and Linux Computers; PowerShell on Windows Local Computers) and returns the exit code, stdout, and stderr. A command has a 30-second limit: split long tasks or start them in the background and poll. On a Hosted Computer the shell can reach the rest of the Computer's working directory. |
| `read_file` | Reads a text or image file the Computer's rules allow. Text files return 1-based line-numbered content (`1: ...`) with optional `offset` (default `1`) and `limit` (`1`–`2000`, default `2000`) pagination, capped at 2,000 characters per line and 32 KiB per response, with a footer telling how to continue. An image read (with `offset` and `limit` omitted) returns metadata such as `image: photo.png (PNG, 1920x1080, 342100 bytes)` and, for a Model that reads images, a bounded JPEG. On a Hosted Computer that is any file in the Computer's working directory; on a Local Computer it is any file the machine's user can read, except Neha's own configuration directories. |
| `write_file` | Creates, overwrites, or appends to a file the Computer's rules allow, under the same range. |
| `edit_file` | Edits an existing UTF-8 text file in place by replacing exact literal text (`old_string` -> `new_string`), requiring a unique match unless `replace_all: true` is set, under the same range and approval rules as `write_file`. |
| `list_files` | Lists a directory the Computer's rules allow, under the same range. |

A Bot on a worker-backed Hosted Computer whose Model reads images also has screen tools; [Watch and control a Bot's Screen](screen.md) covers them.

The Bot also has five tools for a command that outlives one answer or runs in a chosen working directory: `process_start`, `process_read`, `process_write`, `process_stop`, and `process_list`.

Files move through the Bot's shell with `neha file get` and `neha chat send --file`; [Send and receive Files](files.md) covers them. Audio files up to 25 MiB can also be transcribed through the Space's speech-to-text Model with `neha audio transcribe <path> [--timestamps] [--json]`. On a Local Computer, every tool action follows the machine's execution policy; [Approvals](approvals.md) covers when it asks.

The loop offers these tools to the Model. When the Model asks for a tool, the Space records the action, runs it on the Bot's Computer, records the result, and gives the result back to the Model. The Bot can take several steps this way before it answers in the Chat.

A Hosted Computer keeps its working directory in the Space's home, and the Bot starts in its own folder inside it:

```text
$NEHA_HOME/spaces/<space_id>/workspaces/<computer-id>/<bot-folder>
```

Each Bot gets its own readable folder named from its name at creation. A shared Hosted Computer keeps a `shared/` folder beside the Bot folders.

On a Hosted Computer, the sandbox mounts the Computer's working directory root at `/workspace` and starts the shell in the Bot's directory inside it; [Computers](computer.md#the-hosted-computer) covers the sandbox and the working directory root it lives in.

## Long-running processes

Use the `process_*` tools for a dev server, a long build, a test suite, or a long-running interactive program. Use `shell` when the command finishes inside its 30-second limit.

`process_start` runs the command under the same working directory and access rules as `shell`, accepts an optional `cwd` directory (such as a task's `git worktree`), and answers a session id with the first output. Add `background: true` to keep the session running after the Run ends, so the Bot can talk about something else and be woken when the process finishes or goes quiet. `process_read` answers only output after the cursors the last read returned; for Run-bound foreground sessions it waits up to 5 minutes (`300000 ms`) via `wait_ms` and accepts `wait_for_exit: true`, while for persistent background processes it rejects `wait_for_exit: true` and caps `wait_ms` at 15 seconds (`15000 ms`) so long waits happen through `notify_on_exit` or `watch_idle_secs` instead of holding the conversation open. `view: "screen"` answers the rendered terminal as clean lines instead of the raw byte stream. `view: "conversation"` answers a recognized coding agent's scrubbed natural-language turn—its session identifier, status, live status, prompt, and replies—instead of raw stream bytes; when no structured turn exists it explains why and points to `view: "stream"`. `process_start` adds a non-blocking note when a coding-agent command chains a trailing command such as `; echo "EXIT=$?"` that masks the real exit code. `process_write` sends text, or the `interrupt` and `eof` signals. `process_stop` ends a session and its process tree, and `process_list` names the Run's sessions and the Bot's background processes.

A terminal session comes from `pty: true` and combines stdout and stderr on one stream; a session without it keeps them separate. A terminal session gives the command a real terminal (POSIX PTY on Linux and macOS, ConPTY on Windows), and its `TERM` defaults to `xterm-256color`. On legacy Windows environments where ConPTY is unavailable, `pty` falls back to pipes and the answer says so.

The output at the end of a stream can arrive one read later, because a credential split across two reads must never appear half-plain. A later read returns the rest. The read that sees the process end answers `exited: true` with its exit code or signal.

An ordinary session ends with its Run, with `process_stop`, or when its Computer's channel closes. A Subagent may drive a session for work that must outlive the Chat turn; [Background work with Subagents](#background-work-with-subagents) covers it. [Approvals](approvals.md) covers the start's card.

## Background processes

A background process outlives the Run and the connection that started it. It belongs to the Conversation, Thread, and User that started it for as long as it runs: the Bot reaches it from a later Run in that same place, and no other Member of a shared Bot, and no Space Admin, can read its output or stop it. Only its own User, the Computer's owner, and the Bot's owner (after the User's Bot access was withdrawn) may stop it.

With `notify_on_exit` (the default for a background start), the Computer wakes the Bot when the process exits, and on a Board Task keeps the Task claimed until the exit wake settles. `watch_idle_secs` arms a one-shot silence watch: the Computer wakes the Bot after the process has been silent for that many seconds following some output, or when `watch_max_secs` expires at the latest. The wake is an ordinary turn in the same Conversation with the process's latest output as its input; for a recognized coding agent whose exit capture recorded natural-language replies, the wake carries the scrubbed replies and session identifier instead of the raw output tail. The Bot reads the rest with `process_read`, sends a line with `process_write`, or finishes with NO_REPLY when there is nothing to tell the User. A wake may also renew the silence watch in that same turn (preserving any existing `watch_max_secs` when omitted), so a long job needs no polling.

Each background process may wake its Conversation up to eight times between your messages. After that the Bot must wait for you, although a final exit notice still arrives once. If the Space recorded the end before the Computer reported the process's final output, that output arrives once more in a late-output notice when there is output to carry. A Hosted Computer also ends a background process after two hours, or after thirty minutes with no watch and no output, so a forgotten server cannot keep billing. The token a Run uses is not given to a background process: when a later turn needs `neha file` or `neha page`, its own Run token does the work.

The Bot uses the same tools for a coding agent's long session: a background terminal running `dsh`, `pi`, `claude`, `codex`, `agy`, or `opencode`, a test suite, or a development server. Nothing needs to be installed as a plugin; the CLI is ordinary software on the Computer. The built-in Coding plugin is optional: it adds the `coding` Skill with installation, configuration, and usage guidance for these CLIs. [Computers](computer.md#use-an-installed-coding-agent-cli) covers installing and running a coding-agent CLI.

In the app, the Chat header's process pill lists the Conversation's running background processes, **Coding chat** surfaces supported coding-agent sessions directly in the Chat or Thread ([Computers](computer.md#coding-chats-in-chat)), and **Activity → Computer** lists the Computer's running and recent ended processes (keeping exited session metadata copyable for 7 days, while live output buffers remain on the Computer for 30 minutes). A row shows its state, shows a tool badge for a `dsh`, `pi`, `claude`, `codex`, `agy`, or `opencode` command, copies the working directory and, when the command names one, the session identifier or resume command with one press, and offers Stop with a second confirmation press. To inspect a background process's terminal screen or raw output stream, run `neha computer process show` from the CLI ([Computers](computer.md#background-processes)). When a User stops a background process, the wake says the User stopped it and tells the Bot not to restart it unless asked; the session closes, so `process_read` can no longer read it, and the ended row stays so its working directory and session identifier remain copyable.

## Deferred self-wakes

When the Bot is waiting on external asynchronous state—such as GitHub CI checks, a PR auto-merge, or a deployment—instead of sleeping in a shell or creating a permanent Automation, it calls `schedule_wake` (`delay_seconds`: 30 to 3,600, `reason`: up to 160 characters) and ends its turn.

Each Chat, Group Thread, or Board Task holds at most one pending wake per Bot; calling `schedule_wake` again overwrites the pending wake, and passing `cancel: true` clears it. Pending wakes survive Space restarts, never appear in **Workspace → Automations**, and cancel automatically when you send a Message, when a new Run starts in that Thread, when a Board Task completes or settles, or when the container is archived or deleted. Like background processes, consecutive deferred wakes are capped at eight between human messages and inherit the scheduling Run's trust boundary without escalating it. While a wake is pending on a Board Task, the Task stays `in_progress` instead of auto-settling, and the Chat or Thread shows a quiet status bar above the composer with a **Cancel** control.

## Ask for work

Ask in the Chat. The Bot chooses the tools:

```bash
neha chat send "Create notes.txt with the text 'remember the milk', then read it back." | tee run.txt
RUN_ID=$(awk '/^  run / {print $2; exit}' run.txt)
```

The reply names what the Bot found. The run shows every step and action:

```bash
neha run show "$RUN_ID"
```

```text
Run 0193...: succeeded
  reply 0193...
  usage {"cache_read":0,"cache_write":0,"output":35,"reasoning":0,"uncached_input":120}
  step 1: 1 tool call(s)
  step 2: 1 tool call(s)
  step 3: 0 tool call(s)
  action 1 (step 1): write_file (succeeded)
    wrote 16 bytes to notes.txt
  action 2 (step 2): read_file (succeeded)
    1: remember the milk

    (End of file - total 1 lines)
```

A shell command works the same way:

```bash
neha chat send "Run printf 42 and tell me what it printed."
```

Add `--follow` to print steps and actions while the run works:

```bash
neha chat send --follow "List the workspace, then write a summary."
```

The final reply still prints on standard output; progress prints on standard error.

## Background work with Subagents

A Bot can put a long task in the background as a **Subagent** while the Chat stays responsive. Ask for it in the Chat, for example:

```text
Research the three options in the background and tell me which one fits. Keep chatting with me while it runs.
```

The Bot chooses `subagent_spawn` with a short title and the delegated request. The Subagent works in its own context, writes files to the Bot's shared directory, and returns its answer to the parent Bot. It never posts to the Chat itself: the parent decides what to tell you. A finished Subagent wakes the parent once, and several finishes before the parent's next turn are reported together.

The parent also has `subagent_list` to list the Chat's or Group's Subagents or read one in detail, `subagent_send` to give one a follow-up, and `subagent_stop` to stop one. A follow-up joins the Subagent's next turn; a working Subagent finishes its current Run first, and it reads its earlier answers. Stop on the Chat stops the main Run only; a Subagent keeps running until the parent stops it or it finishes.

In the app, the Chat header keeps a quiet background line while Subagents work. Opening it lists each active Subagent; choosing one opens its read-only detail, and its own Stop ends that Subagent without stopping the parent Chat. In a Group, the Thread that owns the work shows the same background list, detail, and Stop.

From a shell, the same Subagents are readable and stoppable:

```bash
neha subagent list                 # the Primary Bot's Chat
neha subagent list --bot Scout     # one Bot's Chat, by name or id
neha subagent list --group Team    # a Group, by name or id
neha subagent list --chat <chat>   # a Chat or Group by identifier
neha subagent show <subagent>
neha subagent stop <subagent>
```

`list` prints each Subagent's status, Run count, and title; `show` prints its latest Run, when it started, its Plan and step counts, and, for its Acting User, the latest output or failure. Add `--json` to either command to print the Space's answer for a script. `show` names the latest Run, so `neha run show <run>` reads the same work's steps and actions.

A Subagent cannot ask you a question, post a Message, File, or Page, or hand work to another Bot. It acts for you with the same authority as the parent Bot. Its Approvals appear in the Chat and expire as unattended requests. A Bot starts at most 4 Subagents at once, to a depth of one; extra spawns wait in the queue, and each Subagent has a 30-minute and 100-Action limit.

## Read the conversation's history

A Bot has two read-only tools for the Messages it can read:

| Tool | What it does |
| --- | --- |
| `search_history` | Finds earlier Messages that hold every word of a query; a File's name counts too. It can narrow the search to one Group Thread, one author, a time range, or a Message cursor. With no query, no Thread, and no author, it lists the Group's recent Threads or the Chat's recent Messages. |
| `read_history` | Reads a window of Messages around, after, or before a cursor, in the Chat or in one Group Thread. With a tool call's id from this Run, it reads back that result's original text, and `offset` and `limit` read a byte range of it. |

Both tools read the conversation the Run works in: in a Chat, that Chat; in a Group, every Thread of that Group. They never read another Chat or Group, the Vault, or another Bot's memory. Each call rechecks the Acting User's access, so a User removed from a Group reads nothing.

The reads need no approval and run nothing on the Computer. A read stops at the Messages that existed when the Run started, so the Bot sees one steady view of the history.

A tool result that leaves the context stays in the record. The placeholder in the context names the tool call, and the Bot can read the original text back with `read_history`. A picture the result carried does not come back with the text.

A summary stands in for earlier Messages only in the context. The Bot can search or read the Messages the summary covers to recover their exact wording, and a Group's other Threads are in reach too. [Memory](memory.md#long-chats-and-groups) covers summaries and what the Bot keeps.

A Subagent has the same two tools, under the parent Run's boundary.

## Find a File or Page in the Library

`library_search` finds a File by name or a Page by title in the Run's current Conversation or Board. It names the Pages this Bot wrote there and the Files in that scope; in a Board it also searches the reference Files uploaded there. A shared Group or Board hides narrowed `OwnerOnly` and `People` Pages, keeping only container-wide Pages the acting User reads. It reads only names and titles, newest first, and never document text; the Bot fetches the item with `neha file get` or `neha page get` to read its contents. With no query it lists the recent items. `kind` narrows the result to Files or Pages, and `limit` keeps the newest 1 to 20 items.

The rows live in the Run's current Conversation or Board: its own Pages and delivered Files, plus a Board's reference Files. A Page must also stay readable by the Acting User, and a deleted Group or Board, another Bot's Chat, and another User's Chat never appear. The tool needs no approval, runs nothing on the Computer, and a Subagent has it too.

## Search the web and read pages

Two read-only built-in tools reach the open web without a Computer: `web_search` searches for a query and returns titles, URLs, and excerpts; `web_fetch` reads one public `http://` or `https://` page as clean Markdown, with offsets for long pages. Both run in the Space, return their result to the Model as untrusted content, and need no approval on their own. Search results and page text mark the Run as having read outside content; after that, a page read on a host that is not already grounded by your message, this Run's search results, or pages it read asks for a one-time Allow, and the approval says it shares data outside the chat. `web_fetch` refuses Vault secrets in its URL, loopback and cloud metadata addresses, embedded credentials, and binary files or PDFs.

`web_search` appears when the Model has built-in server-side search or a search source is configured; `web_fetch` stays available without a search key. A dedicated search backend that rate-limits or fails pauses briefly and never replaces the built-in page reader. [Web search and page reading](web-search.md) covers how **Web search** in **Settings → Models** chooses between Automatic, the Model's own search, and Off, how a dedicated backend (DeepSeek Search, Tavily, Brave, or SearXNG), a connected DeepSeek Provider, or a Deployment hosted search is used, what each source costs, and how to read the folded search and page rows in a Run.

## Limits

The runtime enforces these limits, and an action that breaks one returns an error to the Model instead of failing the whole run:

- On a Hosted Computer a path must stay inside the Computer's working directory. On a Local Computer the file tools reach any path the machine's user can, at any depth, and follow symlinks or junctions as your own tools do; they refuse Neha's own configuration directories.
- A Local or Hosted Computer may run at most 20 background processes at once across all Bots by default; an exited process releases its running slot immediately while its output stays readable for 30 minutes. On a shared Computer, a member who does not own it may run at most 8 background processes at once across all Conversations. A start beyond a limit is refused immediately instead of queued and names how to stop a process with `process_stop` or retry later with `schedule_wake`. Run-bound process sessions end with their Run and do not count toward the background process limit.
- A shell command has 30 seconds. When it runs past the limit, the Space kills the whole process group. The result names the actual limit; a Unix signal termination names the signal, such as `exit code: none (killed by signal 9 / SIGKILL)`.
- If Linux cannot start a shell because its cgroup PID limit is full, the error includes the current and maximum PID counts when they are readable. Stop background processes and retry.
- On a Hosted Computer, the shell starts with an empty environment plus `PATH`, `HOME`, `TMPDIR`, and the Bot's `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT`; `HOME` is the Bot's own directory inside the sandbox whose root is the Computer's working directory. On a Local Computer, the shell inherits the machine user's normal terminal environment and `HOME` (stripping Neha daemon `NEHA_*` variables before injecting the run's variables) and sets `NEHA_WORKING_DIR` to the Bot's own directory so implicit `neha file get` / `neha page get` downloads still land in the Bot's working directory. Provider keys and other Space secrets are never placed in any shell environment.
- On a process-local Hosted Computer, the shell runs in a `bubblewrap` sandbox: the machine's system directories are read-only, the Computer's working directory root is the only place where files persist, and the process list, `/dev`, `/proc`, and `/tmp` are the sandbox's own. On a worker-backed Hosted Computer, the container is the fence instead: the shell runs in the container with a read-only root filesystem, its own `/tmp` tmpfs, and no nested sandbox. Either way Bots on the same Hosted Computer can reach each other's directories in the working directory, and the shell cannot see the Space's record, secrets, File store, or another Computer's working directory.
- On a Local Computer, the shell runs natively as the machine's user with the machine's real `PATH` and installed tools. The built-in file tools read and write any path that user can, at any depth and through symlinks or junctions, and refuse Neha's own configuration directories. That refusal protects the pairing and the Space database; it is not an operating-system sandbox.
- A shell or listing result keeps its first 8 KiB and last 24 KiB and names the omitted byte count, including output beyond the capture limit. On a Local or Hosted Computer, when a `shell` stream overflows its inline preview or a `process_*` stream overflows its 512 KiB in-memory ring buffer—and the command carries no Vault credentials—the Computer lazily saves the full stream (up to 20 MiB per stream) under `.neha-outputs/` in the workspace and reports the file path so the Bot can read or search it with `read_file` or `shell` without re-running the command; old spill files are pruned automatically (keeping at most 50 files and 24 hours). A `write_file` content argument or an `edit_file` `old_string`/`new_string` argument is limited to 64 KiB, and `edit_file` edits UTF-8 text files up to 8 MiB. A text `read_file` streams line-by-line and returns at most 2,000 lines, 2,000 characters per line, and 32 KiB per call with continuation offsets. PNG, JPEG, WebP, and GIF reads use the screenshot picture limits (up to 8 MiB) and reject `offset`/`limit`; a damaged image or one over the read limit returns a readable error instead of binary text.
- A Model that does not read images receives the image metadata followed by `[this Model does not read images; use shell tools to inspect it]`, never the picture bytes.
- A path outside the allowed range is refused with `the path escapes the workspace` and the rejected path.
- A run has no fixed step cap. It continues until the Model answers, the User stops it, or a failure ends it.

## What the tools do not do

- A process-local Hosted Computer's sandbox is not an independent machine image: it has no Screen or browser and shares the Space machine's network.
- A Worker has a minimal operating system. It has the shell and the tools the worker image installs, not the Space host's system directories; a package the Bot needs must be in the worker image or installed in its working directory.
- A Hosted Computer runs its sandbox actions, including screen actions, without asking unless an Ask rule names one. [Approvals](approvals.md) covers the gate.
- A Local Computer runs the same tools natively as its user in the Bot's own folder inside its working directory on that machine. The built-in file tools refuse only Neha's own configuration directories, and the shell has exactly the rights of the machine's user. [Computers](computer.md#the-local-computers-working-directory) covers the directory, [the working directory](computer.md#working-directory), and [offline behavior](computer.md#while-the-machine-is-offline).

## Screen tools

A Bot whose Model reads images can use `screenshot` and `screen_act` on a screen-capable Computer. `screen_act` runs one to twenty-four actions in order and takes a fresh screenshot at the end unless `observe` is false. A `wait` action accepts at most 25,000 milliseconds; the execution side enforces the same limit as the tool schema. A `scroll` action scrolls up, down, left, or right. A screenshot identical to the previous one is answered with text saying the screen is unchanged and coordinates remain valid, without a repeated picture. Three successful observing `screen_act` batches whose trailing pictures stayed unchanged since the last new screen picture add a warning to switch to a browser snapshot or another action; other actions neither increase nor reset that count, and a new screen picture resets it.

On a worker-backed Hosted Computer, a Bot can also use `browser_navigate`, `browser_snapshot`, and `browser_act` on the same visible browser without requiring a Model that reads images. Navigation accepts only `http://` and `https://` URLs and returns the final URL, title, and brief load status. A snapshot returns a bounded text view of the page URL, title, open tabs, and visible controls with stable `@eN` refs and optional query filtering. `browser_act` runs 1 to 24 ordered actions (click, fill, type, select, press, scroll, upload, switch_tab, back, and fill_secret) from the latest snapshot; refs go stale after navigation, a tab switch, a page change, or a new snapshot, and the first failure stops the batch. An upload accepts only a file inside the Hosted Computer's working directory. A `fill_secret` action forwards a Vault secret on an HTTPS page after checking that it is still the snapshot's exact origin, or on a non-card `http://` page after a one-time unencrypted-page Approval that pins the exact origin; payment cards stay HTTPS-only, and a `screen_act` `type_secret` cannot bypass an HTTP refusal. The fill itself reports only `done`, and the batch result never contains the value or its length. The browser tools share the Screen's persistent browser profile and are offered only when the Worker Screen is available.

The `key` action accepts one key or a chord. Common names include `Enter`, `Tab`, `Esc`, `Backspace`, `Delete`, `ArrowUp`/`ArrowDown`/`ArrowLeft`/`ArrowRight`, `Home`, `End`, `PageUp`, `PageDown`, `F1` through `F12`, `plus`, `minus`, `equal`, `insert`, `capslock`, `print`, and `pause`. Use `+` for the plus key, `ctrl++` for Ctrl+plus, or `ctrl+shift++` for Ctrl+Shift+plus. An empty chord segment such as `+a` or `ctrl+` is refused, and the error lists the available key names.

Screenshot errors distinguish a Screen that cannot be reached from one that is reachable but not ready: `this Computer has no screen: ...` means the display is unavailable, while `no browser window appeared within 20s` or `the screen stayed blank for 20s` means the Screen needs more time or recovery.
