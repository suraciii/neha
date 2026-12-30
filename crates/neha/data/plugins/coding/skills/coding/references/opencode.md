# OpenCode (`opencode`)

Read this before installing, configuring, or running `opencode` (v2).

## Install

Install after User confirmation.

- macOS and Linux: `curl -fsSL https://opencode.ai/v2/install | bash` (installs to `~/.opencode/bin/opencode`, already probed by `neha-computer`).
- npm: `npm install -g @opencode/cli`
- Windows: install Node.js and run `npm install -g @opencode/cli`.
- Homebrew (macOS): `brew install anomalyco/tap/opencode-v2`
- If several copies are on `PATH`, `which -a opencode` (or `Get-Command -All opencode` in PowerShell) lists them; follow the copy the User actually invokes.

## Auth and readiness

`opencode` is model-agnostic and reads provider credentials from saved integrations, `~/.config/opencode/opencode.json`, or standard provider environment variables (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, and others).

- Readiness check (read-only): run `opencode auth list --standalone --format json` and `opencode models --standalone`. Note that `opencode auth list` exits `0` even when empty (`[]`), so verify at least one usable `provider/model` is configured before running.
- Interactive login: run `opencode auth login` inside a PTY (`process_start(pty: true)`) and guide the User through provider selection and sign-in.
- API key: call `request_credential` with the matching provider entry name (for example `anthropic-api-key` → `ANTHROPIC_API_KEY`, `openai-api-key` → `OPENAI_API_KEY`) so Neha injects it directly into `shell` and `process_start`; if the User grants an entry under another name, map the exact `env` variable reported by `request_credential`/`list_credentials` on launch (for example `ANTHROPIC_API_KEY="$<VAULT_ENV>" opencode run ...`) without printing the secret.

## Run and resume

- Choose a short safe session ID starting with `ses` (matching `^ses[A-Za-z0-9._-]+$` and at most 128 characters, such as `ses_fix_auth`); `opencode` rejects IDs that do not start with `ses`, and creates a `ses*` ID automatically if it does not exist yet:
  `opencode run --standalone --format json --auto -s <ses_id> "<task>"`
- Stream directly to stdout/stderr; never redirect output to a `.log` file or append `; echo "EXIT=$?"`. The exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`; pass the brief as the normal prompt argument.
- Or omit `-s` on the first run and read `sessionID` from the first NDJSON event (`{"type":"step_start","sessionID":"ses_...",...}`), then pass `-s <sessionID>` on resume.
- Pass `--standalone` to run a private server rather than depending on a shared background service, `--auto` to auto-approve non-denied permissions (v2 uses `--auto`, not `--dangerously-skip-permissions`), and `-m <provider/model>` when choosing a specific model.
- **Completion check**: `opencode run --format json` still exits `0` on validation, quota, and provider errors (`{"type":"error",...}`). Inspect the JSON stream to confirm there is no `"type":"error"` event and a final `"type":"text"` response arrived.
- `opencode` has no built-in OS write sandbox; permission rules live in `opencode.json`. When `opencode` itself runs inside a container or Hosted Worker, rely on that container boundary—there is no separate OS sandbox to nest.
- Resume in the same `cwd` with the same command and `-s <ses_id>`. The human handoff command is `opencode -s <ses_id>`.

## Observe an existing session (read-only)

- `coding-observe.mjs` calls both commands and returns the session text: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["reply", "--agent", "opencode", "--id", "<id>"])`.
- `opencode session list --standalone --format json` lists saved sessions, and `opencode session export --standalone --sanitize <id>` exports one session as sanitized JSON. Both are read-only and ship with the CLI, so they keep working across session-storage schema changes.
- Read session data only to follow a session the User started outside your run; leave credential and environment files (`.credentials.yaml`, `.env`, or the CLI's auth store) untouched.
