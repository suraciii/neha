# Antigravity (`agy`)

Read this before installing, configuring, or running `agy`.

## Install

Install after User confirmation.

- macOS and Linux: `curl -fsSL https://antigravity.google/cli/install.sh | bash` (installs to `~/.local/bin/agy`, already probed by `neha-computer`).
- Windows (PowerShell): `irm https://antigravity.google/cli/install.ps1 | iex`
- If several copies are on `PATH`, `which -a agy` (or `Get-Command -All agy` in PowerShell) lists them; follow the copy the User actually invokes.

## Auth and readiness

`agy` authenticates with a Google Account, Google Workspace, enterprise SSO, or Google Cloud project and shares sign-in state with the Antigravity App and IDE.

- Readiness check (read-only): `agy login --status` exits `0` when signed in and `1` otherwise.
- Interactive login: run `agy login --no-browser` inside a PTY (`process_start(pty: true)`), give the sign-in URL to the User, and paste back the authorization code.

## Run and resume

- First run (stream NDJSON directly; the exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`):
  `agy -p "<task>" --output-format stream-json --mode accept-edits --no-server`
- Use `--mode plan` for read-only codebase analysis and planning, or `--mode auto` for unattended command execution. `--mode accept-edits` auto-approves file edits only: shell commands still need approval, and in `-p` mode an approval that cannot prompt is auto-denied unless a permissions allow-rule covers it. `--mode auto` auto-approves edits and safe commands under the terminal sandbox and still prompts on irreversible actions; add `--sandbox` to enable terminal sandbox restrictions. Add `--add-dir <path>` for extra workspace directories, and `--model <model>` or `--effort <level>` when choosing a model or effort level.
- `--no-server` runs an embedded server instead of attaching to a shared local server.
- Events are keyed by `event` (not `type`), with `conversation_id` at the top level; read `conversation_id` from them. A run succeeds only when the terminal `event:"result"` reports `result.status === "SUCCESS"`, an empty `result.denied_actions`, and no early-stop `finished_reason` such as `print_timeout`—exit `0` alone is not enough. With `--output-format json`, verify the same fields on the single result response (`{"conversation_id":"...","status":"SUCCESS","response":"..."}`).
- Resume in the same `cwd` (put `--resume <conversation_id>` before `-p` so the Background Processes panel parses it):
  `agy --resume <conversation_id> -p "<follow-up>" --output-format stream-json --mode accept-edits --no-server`
- `-p` requires a string argument (redirecting `-p < file` fails with `flag needs an argument: -p`). Pass the prompt as a normal quoted argument or an inline heredoc when convenient; the native transcript captures the full instruction regardless of how it was passed, so no temp prompt file is needed. Never append `; echo "EXIT=$?"` or redirect output to a `.log` file: chaining masks the exit code, and the exit wake plus `process_read(view: "conversation")` already return the refined reply and `agent_session_id`.
- The human handoff command is `agy --resume <conversation_id>` (or `agy --hub` for the local web UI).
- When `agy` itself runs inside a container or Hosted Worker, the terminal sandbox used by `--sandbox` and Auto mode may be unavailable; rely on the container boundary instead of forcing a nested sandbox, and check the warning when Auto mode falls back. `--dangerously-skip-permissions` auto-approves every tool permission request and is only for environments already sandboxed externally.

## Observe an existing session (read-only)

- `coding-observe.mjs` wraps both sources: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["list", "--agent", "agy"])`, then `status` or `reply --id <conversation-id>`.
- `agy conversations list` lists saved conversations with ID, status, size, and title; `--limit` and `--sort` adjust the list.
- Plain-text history lives at `~/.gemini/antigravity-cli/history.jsonl`; each conversation's transcript is `~/.gemini/antigravity-cli/brain/<conversation-id>/.system_generated/logs/transcript.jsonl`.
- Use these commands and files to follow a session the User started outside your run. Read session data only: leave credential and environment files (`.credentials.yaml`, `.env`, OAuth token files) untouched.
