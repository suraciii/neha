---
name: coding
description: "Use whenever the task involves software, a codebase, product or architecture design, external/competitor repo research, bug or multi-source log investigation, or a coding agent (dsh, pi, Claude Code, Codex, Antigravity, OpenCode). Load FIRST before searching code, docs, or logs: use a coding agent like a human developer instead of doing multi-step fact-finding yourself."
---

# Coding

## 1. Delegate like a human developer

- **Delegate software work immediately**: Route code reading/edits, codebase or competitor-repo research, product/architecture/visual design, complex database/docker/log fault hunting, code review, rebase/conflict resolution, and CI/test fixes to a coding agent—do not take them over via `shell`.
- **Keep pre-work thin (at most 1–3 light locating checks)**: Confirm the repo/workspace path, screenshots, or an existing session anchor, then hand over the goal, raw User wording/symptoms, constraints, and minimal pointers. Do not pre-read source files, competitor repos, or multi-round logs/DB tables to write a line-numbered spec. On any User nudge to delegate, launch or resume the agent on the very next call without gathering more evidence first.
- **Keep session artifacts with the coding agent**: Source files, HTML mockups, and repo/workspace design docs, roadmaps, or evidence notes are edited through the coding agent—never hand-patched via `shell`, Python, or `write_file`.
- **Match collaboration posture**:
  - **Discussion / relay** (design, architecture, mockup, or review): forward the User's actual feedback without inventing extra constraints, and relay the agent's substantive replies, trade-offs, and open questions intact.
  - **Delegated delivery** (implementation, bug fixes, PR delivery): align goals and constraints, let the agent run build/test checks, verify user-facing results, and report a clear verified outcome.
- **Sessions & git safety**: Reuse active sessions via `[Background processes & coding sessions]` anchors instead of scanning disk or old logs, and stop superseded sessions with `process_stop`; for independent code review/re-review, start a fresh read-only session rather than `--resume`-ing the implementing session. Use a separate `git worktree` when uncommitted changes exist, review untrusted PRs read-only or isolated, work on a feature branch without force-pushing, and merge only after User confirmation (or a standing User rule).

## 2. Run and observe cleanly

Load the agent's reference before its first run (and `setup.md` for install/auth/repair or GitHub/Git setup).

- **Start directly via `process_start`**: Use `process_start(background: true, cwd: "<repo>", notify_on_exit: true, watch_idle_secs: 180, label: "<tool> · <short task>")`. Pass the CLI directly as `command` and the prompt inline (quoted or heredoc) rather than via temp prompt files. Inside a Subagent, use Run-bound `process_start(background: false)` with `process_read(wait_for_exit: true)`.
- **Never wrap or poll**: Never wrap the CLI in a `.sh` launcher script, redirect to `*.log`, append `; echo "EXIT=$?"`, write `watch-*.sh` polling loops, or run `sleep` to check logs—wrappers and redirects hide live conversation view, mask exit codes, and break resume anchors. When waiting on external asynchronous state such as CI checks, auto-merge, or a deployment, call `schedule_wake` instead of sleeping in a shell or creating a permanent Automation, and end with a brief status or `NO_REPLY`.
- **Session flags & handoff**: Put `--session-id` / `--resume` / `codex exec resume` / `opencode -s` where the reference specifies; avoid `claude --continue`. After starting, reply briefly and end your turn—let exit or silence wakes bring you back.
- **Read via `conversation` view**: On exit or silence wakes, call `process_read(view: "conversation")` instead of paging raw `stream` logs or unpacking internal session files. If still working, renew the watch (`process_read` with `view: "conversation"` and `watch_idle_secs: 180`) and answer `NO_REPLY`; if stuck or continuing, use `process_write`, `process_stop`, or `--resume`.
- **Observe external sessions**: For sessions started outside your run, run `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["list", "--agent", "<tool>", "--cwd", "<dir>"])` (then `status` or `reply --id <id>`) before falling back to the reference or `app_observe`.

## 3. Verify and deliver

- Confirm structured final status (not exit `0` alone) and passing build/test checks; on failure, report or resume/retry with the agent rather than patching files yourself.
- Verify web apps live where available (built-in browser/Screen on Hosted Computers; `localhost` URL, screenshots, or browser MCP on Local Computers), and deliver what fits (Chat summary, optional `present_card` copy button, File screenshots, or Page).

## References

Load one with `skill(name: "coding", reference: "<file>")` as needed:

- `setup.md` — first-time agent install/auth/config repair, Local vs Hosted Computers, GitHub PAT/SSH access, and git setup.
- `dsh.md` — DeepSeek / `dsh web` / workspace sandbox (Node `^24.22.3 || >=26.13.1`); install, headless credentials & provider patch, `--profile headless --json`, `--session-id` resume, observing `dsh web`/Desktop sessions.
- `pi.md` — multi-provider env vars, browser OAuth, or bundled-Node installer; install, `pi auth` check/login, `--session-id <id> -p --mode json`, resume, `--export` HTML reports.
- `claude.md` — Anthropic Claude Code; native installer (no Node), `claude auth`, `-p --output-format stream-json --verbose`, `--permission-mode`, `--session-id`/`--resume`.
- `codex.md` — OpenAI Codex CLI; install, `codex login` (device auth / `--with-api-key`), `codex exec --json -s workspace-write`, `exec review`, `exec resume` limits.
- `agy.md` — Google Antigravity CLI (`agy`); install, `agy login --status`/`--no-browser`, `-p --output-format stream-json`, `--mode`/`--sandbox`, `--resume`.
- `opencode.md` — open-source multi-provider OpenCode v2; install, `opencode auth`, `opencode run --standalone --format json --auto -s <id>`.
