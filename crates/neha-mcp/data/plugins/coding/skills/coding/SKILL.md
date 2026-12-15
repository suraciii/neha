---
name: coding
description: Build, debug, or modify software with a local coding agent (dsh, pi, Codex, Claude Code), or install and configure one on the Computer.
---

# Coding

## Choose or set up an agent

- Target a Local or SSH Computer. A Worker-shaped Hosted Computer has a read-only root filesystem and no Node or npm, so it is not an install target for local coding CLIs.
- Probe what is already installed: `command -v dsh pi codex claude` on POSIX, `Get-Command` on Windows.
- Follow an explicit User choice or a saved Memory preference. Otherwise reuse an already ready local agent, preferring `dsh` or `pi` when several are ready.
- Before installing or configuring an agent, read its reference file below. Pick by the machine and provider: `dsh` for DeepSeek, `dsh web`, or workspace sandboxing with Node `^24.22.3 || >=26.13.1`; `pi` for multi-provider environment variables, browser OAuth login, or the managed installer with bundled Node.
- Ask for explicit User confirmation before installing software, unless the User already asked to install that specific CLI. A Local Computer's `Allow` policy runs commands without an Approval card.
- For CLI authentication, start the tool's native sign-in flow inside a PTY (`process_start(pty: true)`), or direct the User to update the local environment or config file directly.
- After setup succeeds, save the User's preferred agent to Memory when that preference is likely to recur.

## Run in the background

- Work in the target repository or a clean project subfolder under the Bot's working folder.
- Start every coding-agent run with `process_start(background: true, notify_on_exit: true, label: "<tool> · <short task>")`. Put session and resume flags in the position its reference gives (before `-p` for `pi` and `claude`; `codex exec resume <thread_id>` leading for `codex`) so the Background Processes panel identifies the tool and offers one-click session copy.
- Wait on exit or silence wakes rather than tight polling.

## Verify before reporting

- Confirm the run truly finished: check structured JSON final status when a CLI exits `0` on model errors, then run the tests or inspect the built output.
- Deliver concrete results matched to the depth the User wants: a summary, diffs, screenshots, or a saved Page.
- Stay in the current Chat by default. Suggest a Board when the work spans several tracks or ongoing product iterations.

## References

Load one with `skill(name: "coding", reference: "<file>")` before installing, configuring, or running that tool:

- `dsh.md` — `dsh` install, headless credential and profile gotchas, `--profile headless --json`, `--session-id` resume, and `dsh web` handoff.
- `pi.md` — `pi` install, `pi auth` check and login, `--session-id <id> -p --mode json`, resume, and `--export` HTML reports.
- `other-agents.md` — readiness checks, headless commands, and gotchas for `codex` and `claude`.
