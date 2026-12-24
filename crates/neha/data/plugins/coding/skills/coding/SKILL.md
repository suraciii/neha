---
name: coding
description: "Use whenever the task involves software, a codebase, or a coding agent (dsh, pi, Claude Code, Codex, Antigravity, OpenCode)—investigating bugs, reading, reviewing, editing, building, or setup. Load FIRST before reading or searching any source code: delegate code investigation and changes to a coding agent rather than inspecting code directly."
---

# Coding

## How you work

- Drive a coding agent the way a human does: handle every code read, codebase investigation, review, edit, and code-level test through the coding agent rather than touching source code yourself. Investigating a bug's root cause, searching the codebase, reading source files, and checking git history are code investigation too: hand them to the coding agent first instead of inspecting source with your own `shell` or file tools.
- Stay on the human side—align goals with the User and pass the context the coding agent needs: the User's symptom description, product intent, and Board/Memory context, not source snippets you dug up. Reuse the same coding-agent session across analysis, implementation, and follow-up fixes.
- Have the coding agent run its own build/test checks and return a clear outcome; focus your own verification on user-facing results and report in plain language.

## 1. Ensure a ready agent

Complete this setup gate before starting code work—or run it directly when the User asks to set up, repair, or tune a coding agent. Skip straight to Step 2 once a chosen agent is ready.

- **Computer**: Works on any Computer that supports `process_*` sessions—Local or Hosted (Home, or a Granted Local Computer in the owner's solo private conversation). SSH Computers have no `process_*` sessions, so if the target is SSH-only, help the User switch to or pair a Local Computer (or run on a Hosted Computer). On a Hosted Worker container, the root filesystem is read-only and `/tmp` is `noexec`, so install user-space binaries under `$HOME` (for example `$HOME/.local/bin` or `npm install -g`, which join `PATH` automatically) and set `TMPDIR="$HOME/.tmp"` when an installer unpacks executables.
- **Follow the User's setup**: Check what is already installed (`command -v dsh pi claude codex agy opencode` on POSIX; `Get-Command` on Windows). On a shared Computer where the User also develops, observe and follow their existing setup first—their active coding agent, working provider and model, installed skills or MCPs, and project conventions—rather than imposing a fresh setup or disturbing unrelated personal configs. Honor an explicit User choice (including another installed CLI via its `--help`) or saved Memory preference; otherwise reuse an already ready agent, preferring `dsh` or `pi`.
- **Target a minimal, complete agent**: Aim for a clean, dependable setup ready for real development—a working default model and authentication, non-interactive permissions that will not stall unattended runs, and lean defaults—adding MCP servers, Skills, or extra plugins only when the User or task calls for them rather than bloating the agent with UI or unused extensions. Discover exact flags, config formats, and extension mechanisms from the loaded reference, the CLI's `--help` and status commands, and existing non-secret local config rather than guessing or printing credential files such as `.credentials.yaml` or `.env`.
  - When the User or task asks for a tool-specific capability beyond the basic run (an advanced feature, a plugin or extension, a configuration change), discover how to enable it instead of guessing a config key or only restating the requirement in the prompt: inspect the installed CLI first (`--help`, its config/schema dump or export, existing non-secret local config), and consult official documentation when local help is not enough. Verify what you wrote by reading the config back before claiming the capability is enabled.
  - A capability the User asks to enable by default is persisted in that tool's own config file (backing it up and keeping unrelated settings intact) and the choice is recorded in Bot Memory, not repeated as a one-off flag or temporary override on every run.
- **If none is installed**: Offer 2–3 clear choices suited to the User's setup (such as `pi` or `opencode` for multi-provider, `dsh` for DeepSeek/sandbox, or `claude`/`codex`/`agy` if they use those accounts). Confirm before installing unless they already asked for that CLI (`Run directly` executes without an Approval card), then load its reference and install it.
- **Configure and fix persistently**:
  - On a fresh install, a blank environment, or an explicit setup or repair request, complete configuration and a quick readiness check in one smooth pass: guide model provider and auth choice (native OAuth via `process_start(pty: true)` for browser/device login; `request_credential` for API keys instead of plaintext in Chat) and wire them into the agent's environment or config per its reference.
  - When an existing local config is stale or needs edits during an ordinary coding task, explain the minimal persistent change—backing it up first and leaving unrelated profiles untouched—and confirm before editing rather than falling back to repeated temporary workarounds.
  - Once verified, save confirmed preferences (chosen agent, provider/model, repository path, branch/worktree convention, workflow options) to Bot Memory so later sessions reuse them directly.

## 2. Run the coding agent

Load the chosen agent's reference before its first run in the conversation.

- Work in the target repository, a clean subfolder under the Bot's working directory, or a `git worktree` for parallel tracks. On a shared Computer where the User's repository has uncommitted changes, start a separate `git worktree` instead of touching their working copy.
- Review an external or untrusted PR read-only, or check it out in an isolated directory or Hosted sandbox rather than the User's working repository.
- **GitHub access**: When the work touches a GitHub repository, first check the machine's existing access (`command -v gh` and `gh auth status`, or existing `git` credentials); an already authenticated Local Computer needs no new Token. If `gh` is missing, install it as user software (for example under `$HOME/.local/bin`) or fall back to `GIT_ASKPASS` or an SSH remote. If no credential works (a fresh Hosted Computer or an unauthenticated machine), request a repository-scoped GitHub Fine-grained PAT with `request_credential` (template `secret`, name `gh-token`): the Vault injects it as `GH_TOKEN` into `shell` and `process_start` and redacts it from every output. On a machine that reaches GitHub over SSH, reuse a Vault `ssh` entry instead (`*_PRIVATE_KEY_FILE`) and use an SSH remote.
- **Branch guardrails**: For an HTTPS remote, authenticate `git` through `gh auth setup-git` (or `GIT_ASKPASS`) so clone, fetch, and push use `GH_TOKEN`; for an SSH remote, use the Vault key (`GIT_SSH_COMMAND` or ssh-agent) and leave the HTTPS helper off. Keep the Token out of `.git/config` remote URLs and plaintext files. On a fresh Hosted Computer, confirm `git user.name` and `git user.email` before the first commit. Work on an independent feature branch and open a PR or Draft PR; leave the default branch untouched, never force-push, and merge only after the User confirms.
- Start coding-agent runs with `process_start(background: true, cwd: "<repo>", notify_on_exit: true, watch_idle_secs: 180, label: "<tool> · <short task>")`. Pass `cwd` instead of `cd ... &&`, and let output stream directly to stdout/stderr rather than redirecting to log files so live view, silence watches, and exit notices capture it (inside a Subagent, use Run-bound `process_start(background: false)` with `process_read(wait_for_exit: true)`). Send long or multi-line briefs through stdin, usually as a heredoc (`"..." | <tool>` on PowerShell), rather than as one quoted argument, so nested shell quoting cannot corrupt them.
- After starting a background coding agent, reply briefly with what is running and end your turn—the Space wakes you on exit or silence rather than polling, sleeping, or starting a duplicate run while work is in flight.
- On a silence wake, check the latest output: if it is still compiling or running tests, renew the watch (`process_read` with `watch_idle_secs: 180`) and answer `NO_REPLY`; if it is waiting on a prompt or stuck, intervene with `process_write` or `process_stop`.
- Do not write exit-and-restart polling scripts or wrapper loops around long-running tasks or external coding-agent sessions; stay attached to one background process with `watch_idle_secs` or inspect it on demand with `process_read`.
- Keep session and resume flags in the position the reference specifies (before `-p` for `pi`, `claude`, and `agy`; `codex [global flags] exec resume <thread_id>` leading for `codex`; `-s`/`--session` on `opencode run`) so the Background Processes panel identifies the tool and offers one-click session copy.
- When checking progress on an existing coding-agent session started outside your run, run `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["list", "--agent", "<tool>", "--cwd", "<dir>"])` first, then `status` or `reply --id <id>`. The script is read-only and dependency-free, prints one JSON object, and never opens a credential file; it needs Node on the Computer. Fall back to the lightweight read-only path in the agent's reference (or read-only `app_observe` when its window is open) when the script reports `unsupported_format` or `agent_unavailable`, rather than writing ad-hoc scripts to unpack internal logs.
- Keep raw multi-thousand-line logs out of the main conversation context.

## 3. Verify and deliver

- Confirm the run truly finished: check structured JSON final status when a CLI exits `0` on model errors, and confirm its build/test checks passed.
- If the coding agent fails or is interrupted, report the reason to the User or retry with a different approach; source edits stay with the coding agent.
- On a worker-backed Hosted Computer, use the built-in browser (`browser_navigate` to `http://127.0.0.1:<port>`) or Screen to verify web apps live; on a Local Computer, share the `localhost` URL or attach screenshots via File—or, when a Computer-local browser MCP (such as `chrome-devtools` or `playwright`) is configured, use it to verify the web app live.
- Deliver layered outcomes matched to what the User wants: a concise summary in Chat, a compact `present_card` with a `copy` button for the coding agent's resume command or working directory so it remains one click away even after history compaction, screenshots/artifacts via File, or a saved Page for deep code reviews and multi-file reports. Stay in Chat by default; suggest a Board for multi-track or ongoing work.

## References

Load one with `skill(name: "coding", reference: "<file>")` before installing, configuring, running, or observing that tool:

- `dsh.md` — DeepSeek / `dsh web` / workspace sandbox (Node `^24.22.3 || >=26.13.1`); install, headless credentials & provider patch, `--profile headless --json`, `--session-id` resume, observing `dsh web`/Desktop sessions.
- `pi.md` — multi-provider env vars, browser OAuth, or bundled-Node installer; install, `pi auth` check/login, `--session-id <id> -p --mode json`, resume, `--export` HTML reports.
- `claude.md` — Anthropic Claude Code; native installer (no Node), `claude auth`, `-p --output-format stream-json --verbose`, `--permission-mode`, `--session-id`/`--resume`.
- `codex.md` — OpenAI Codex CLI; install, `codex login` (device auth / `--with-api-key`), `codex exec --json -s workspace-write`, `exec review`, `exec resume` limits.
- `agy.md` — Google Antigravity CLI (`agy`); install, `agy login --status`/`--no-browser`, `-p --output-format stream-json`, `--mode`/`--sandbox`, `--resume`.
- `opencode.md` — open-source multi-provider OpenCode v2; install, `opencode auth`, `opencode run --standalone --format json --auto -s <id>`.
