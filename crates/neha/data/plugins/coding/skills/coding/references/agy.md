# Antigravity (`agy`)

Read this before installing, configuring, or running `agy`.

## Install

Install after User confirmation.

- macOS and Linux: `curl -fsSL https://antigravity.google/cli/install.sh | bash` (installs to `~/.local/bin/agy`, already probed by `neha-computer`).
- Windows (PowerShell): `irm https://antigravity.google/cli/install.ps1 | iex`

## Auth and readiness

`agy` authenticates with a Google Account, Google Workspace, enterprise SSO, or Google Cloud project and shares sign-in state with the Antigravity App and IDE.

- Readiness check (read-only): `agy login --status` exits `0` when signed in and `1` otherwise.
- Interactive login: run `agy login --no-browser` inside a PTY (`process_start(pty: true)`), give the sign-in URL to the User, and paste back the authorization code.

## Run and resume

- First run:
  `agy -p "<task>" --output-format json --mode accept-edits --no-server`
- Use `--mode plan` for read-only codebase analysis and planning, or `--mode auto` for auto-approved execution. Add `--sandbox` to enable terminal sandbox restrictions, `--add-dir <path>` for extra workspace directories, and `--model <model>` or `--effort <level>` when choosing a model or effort level.
- `--no-server` runs an embedded server instead of attaching to a shared local server.
- Read `conversation_id` and `status` from the JSON response (`{"conversation_id":"...","status":"SUCCESS","response":"..."}`). Confirm exit `0` and `status` is `"SUCCESS"`.
- For streaming NDJSON events, use `--output-format stream-json`.
- Resume in the same `cwd` (put `--resume <conversation_id>` before `-p` so the Background Processes panel parses it):
  `agy --resume <conversation_id> -p "<follow-up>" --output-format json --mode accept-edits --no-server`
- The human handoff command is `agy --resume <conversation_id>` (or `agy --hub` for the local web UI).
