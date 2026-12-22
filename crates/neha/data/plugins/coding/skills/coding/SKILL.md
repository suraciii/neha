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

Complete this setup gate before starting code work; skip straight to Step 2 once a chosen agent is installed and ready.

- **Computer**: Works on any Computer that supports `process_*` sessions—Local or Hosted (Home, or a Granted Local Computer in the owner's solo private conversation). SSH Computers have no `process_*` sessions, so if the target is SSH-only, help the User switch to or pair a Local Computer (or run on a Hosted Computer). On a Hosted Worker container, the root filesystem is read-only and `/tmp` is `noexec`, so install user-space binaries under `$HOME` (for example `$HOME/.local/bin` or `npm install -g`, which join `PATH` automatically) and set `TMPDIR="$HOME/.tmp"` when an installer unpacks executables.
- **Detect**: Check what is already installed (`command -v dsh pi claude codex agy opencode` on POSIX; `Get-Command` on Windows). Honor an explicit User choice (including another installed CLI via its `--help`) or saved Memory preference; otherwise reuse an already ready agent, preferring `dsh` or `pi`.
- **If none is installed**: Ask the User which coding agent they want to install—offer 2–3 clear choices suited to their setup (such as `pi` or `opencode` for multi-provider, `dsh` for DeepSeek/sandbox, or `claude`/`codex`/`agy` if they use those accounts). Confirm before installing unless they already asked for that CLI (`Run directly` executes without an Approval card), then load its reference and install it.
- **If installed but not configured**: Check readiness via environment variables or the CLI's status command (per its reference) rather than printing credential files such as `.credentials.yaml` or `.env`, then help the User finish setup:
  - Guide the User to pick a model provider and authentication method.
  - For browser/device OAuth sign-in, start the CLI's native login flow in a PTY (`process_start(pty: true)`) and pass the login link or code to the User.
  - For API keys, collect them with `request_credential` (never ask for plaintext keys in Chat) and wire them into the CLI's environment or local config per its reference, or let the User configure local files directly.
  - Re-check readiness before moving on. Once the repository path, branch/worktree convention, and preferred coding agent setup are confirmed, save them to Bot Memory so later sessions reuse them directly.

## 2. Run the coding agent

Load the chosen agent's reference before its first run in the conversation.

- Work in the target repository, a clean subfolder under the Bot's working directory, or a `git worktree` for parallel tracks.
- **GitHub access**: When the work touches a GitHub repository, first check the machine's existing access (`command -v gh` and `gh auth status`, or existing `git` credentials); an already authenticated Local Computer needs no new Token. If `gh` is missing, install it as user software (for example under `$HOME/.local/bin`) or fall back to `GIT_ASKPASS` or an SSH remote. If no credential works (a fresh Hosted Computer or an unauthenticated machine), request a repository-scoped GitHub Fine-grained PAT with `request_credential` (template `secret`, name `gh-token`): the Vault injects it as `GH_TOKEN` into `shell` and `process_start` and redacts it from every output. On a machine that reaches GitHub over SSH, reuse a Vault `ssh` entry instead (`*_PRIVATE_KEY_FILE`) and use an SSH remote.
- **Branch guardrails**: For an HTTPS remote, authenticate `git` through `gh auth setup-git` (or `GIT_ASKPASS`) so clone, fetch, and push use `GH_TOKEN`; for an SSH remote, use the Vault key (`GIT_SSH_COMMAND` or ssh-agent) and leave the HTTPS helper off. Keep the Token out of `.git/config` remote URLs and plaintext files. On a fresh Hosted Computer, confirm `git user.name` and `git user.email` before the first commit. Work on an independent feature branch and open a PR or Draft PR; leave the default branch untouched, never force-push, and merge only after the User confirms.
- Start coding-agent runs with `process_start(background: true, cwd: "<repo>", notify_on_exit: true, watch_idle_secs: 180, label: "<tool> · <short task>")`. Pass `cwd` instead of `cd ... &&`, and let output stream directly to stdout/stderr rather than redirecting to log files so live view, silence watches, and exit notices capture it (inside a Subagent, use Run-bound `process_start(background: false)` with `process_read(wait_for_exit: true)`).
- After starting a background coding agent, reply briefly with what is running and end your turn—the Space wakes you on exit or silence rather than polling, sleeping, or starting a duplicate run while work is in flight.
- On a silence wake, check the latest output: if it is still compiling or running tests, renew the watch (`process_read` with `watch_idle_secs: 180`) and answer `NO_REPLY`; if it is waiting on a prompt or stuck, intervene with `process_write` or `process_stop`.
- Keep session and resume flags in the position the reference specifies (before `-p` for `pi`, `claude`, and `agy`; `codex exec resume <thread_id>` leading for `codex`; `-s`/`--session` on `opencode run`) so the Background Processes panel identifies the tool and offers one-click session copy.
- Keep raw multi-thousand-line logs out of the main conversation context.

## 3. Verify and deliver

- Confirm the run truly finished: check structured JSON final status when a CLI exits `0` on model errors, and confirm its build/test checks passed.
- On a worker-backed Hosted Computer, use the built-in browser (`browser_navigate` to `http://127.0.0.1:<port>`) or Screen to verify web apps live; on a Local Computer, share the `localhost` URL or attach screenshots via File—or, when a Computer-local browser MCP (such as `chrome-devtools` or `playwright`) is configured, use it to verify the web app live.
- Deliver layered outcomes matched to what the User wants: a concise summary in Chat, a compact `present_card` with a `copy` button for the coding agent's resume command or working directory so it remains one click away even after history compaction, screenshots/artifacts via File, or a saved Page for deep code reviews and multi-file reports. Stay in Chat by default; suggest a Board for multi-track or ongoing work.

## References

Load one with `skill(name: "coding", reference: "<file>")` before installing, configuring, or running that tool:

- `dsh.md` — DeepSeek / `dsh web` / workspace sandbox (Node `^24.22.3 || >=26.13.1`); install, headless credentials & provider patch, `--profile headless --json`, `--session-id` resume.
- `pi.md` — multi-provider env vars, browser OAuth, or bundled-Node installer; install, `pi auth` check/login, `--session-id <id> -p --mode json`, resume, `--export` HTML reports.
- `claude.md` — Anthropic Claude Code; native installer (no Node), `claude auth`, `-p --output-format json`, `--permission-mode`, `--session-id`/`--resume`.
- `codex.md` — OpenAI Codex CLI; install, `codex login` (device auth / `--with-api-key`), `codex exec --json -s workspace-write`, `exec review`, `exec resume` limits.
- `agy.md` — Google Antigravity CLI (`agy`); install, `agy login --status`/`--no-browser`, `-p --output-format json`, `--mode`/`--sandbox`, `--resume`.
- `opencode.md` — open-source multi-provider OpenCode v2; install, `opencode auth`, `opencode run --standalone --format json --auto -s <id>`.
