# Codex (`codex`)

Read this before installing, configuring, or running `codex`.

## Install

Install after User confirmation.

- macOS and Linux: `curl -fsSL https://chatgpt.com/codex/install.sh | sh` (installs to `~/.local/bin/codex`, already probed by `neha-computer`), `npm install -g @openai/codex`, or `brew install --cask codex`.
- Windows: install Node.js and run `npm install -g @openai/codex`.
- If several copies are on `PATH`, `which -a codex` (or `Get-Command -All codex` in PowerShell) lists them; follow the copy the User actually invokes.

## Auth and readiness

- Readiness check (read-only): `codex login status` exits `0` when ready; `OPENAI_API_KEY` also works.
- Deeper diagnostics (read-only): `codex doctor` checks the local installation, config, auth, and runtime health.
- Interactive login: run `codex login --device-auth` inside a PTY (`process_start(pty: true)`) and pass the link and device code to the User.
- API key: call `request_credential` with `openai-api-key` so Neha injects `OPENAI_API_KEY` directly into `shell` and `process_start`, or sign in without echoing the secret (`printenv <VAULT_ENV> | codex login --with-api-key`, using `OPENAI_API_KEY` or the exact `env` variable reported by `request_credential`/`list_credentials`).

## Run and resume

- First run:
  `codex exec --json -s workspace-write "<task>"`
- Stream directly to stdout/stderr; never redirect output to a `.log` file or append `; echo "EXIT=$?"`. The exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`; pass the brief as the normal prompt argument.
- Use `-s read-only` for read-only codebase analysis, or `codex exec review` for non-interactive code review.
- Add `--skip-git-repo-check` outside a Git repository, and `--worktree` to isolate parallel changes in a managed Git worktree. `-o <file>` writes the final message cleanly to a file.
- `--full-auto` was removed and is unavailable; use `--approve-for-me` when automatic approval is needed, or `codex -a never exec ...`.
- Read `thread_id` from the `thread.started` JSONL event.
- Resume:
  `codex exec resume <thread_id> --json "<follow-up>"`
- Keep the resume command in `codex [global flags] exec resume <thread_id>` shape so the Background Processes panel can copy it: the panel recognizes Codex's leading global options (`-a`, `-s`, `-m`, `-c`, `-p`, `-C`, `-i`, `--add-dir`, `--enable`, `--disable`, `--remote`, `--remote-auth-token-env`, `--local-provider`, `--oss`, `--search`, `--approve-for-me`, `--worktree`, `--strict-config`, `--no-daemon`, the `--dangerously-bypass-*` switches, and their `--flag=value` forms) before `exec`/`resume`, and stops at an unknown option or `--`. `codex exec resume` itself does not accept `-s`, `--approve-for-me`, `-C`, or `--add-dir` after `resume`.
- When `codex` itself runs inside a container or Hosted Worker, nested OS sandboxing may be unavailable; rely on the container boundary, and use `--dangerously-bypass-approvals-and-sandbox` only when that outer boundary is trusted.
- The human handoff command is `codex resume <thread_id>`.

## Observe an existing session (read-only)

- `coding-observe.mjs` reads the index and rollout files: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["reply", "--agent", "codex", "--id", "<thread-id>"])`.
- Saved sessions are plain JSONL at `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*-<uuid>.jsonl` (`$CODEX_HOME` defaults to `~/.codex`), with `session_index.jsonl` in that same home mapping session IDs to thread names and update times.
- Read session data only to follow a session the User started outside your run; leave credential and environment files (`auth.json`, `.credentials.yaml`, `.env`) untouched.
