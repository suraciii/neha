# pi

Read this before installing, configuring, or running `pi`.

## Install

Install after User confirmation.

- macOS and Linux (recommended; ships a private Node):
  `curl -fsSL https://pi.dev/install.sh | sh`
  Installs to `~/.pi/agent/bin/pi`. On a Local Computer, `neha-computer` already probes `~/.pi/agent/bin`, so `neha computer run` needs no restart.
- Windows:
  `powershell -c "irm https://pi.dev/install.ps1 | iex"`
  The default `bash` tool needs Git for Windows. For native PowerShell, set `"defaultTools": ["read", "powershell", "edit", "write"]` in `~/.pi/agent/settings.json`, or pass `--tools +powershell,-bash`.
- Direct npm (Node `>=22.19.0`):
  `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`
- If several copies are on `PATH`, `which -a pi` (or `Get-Command -All pi` in PowerShell) lists them; follow the copy the User actually invokes.

## Auth and readiness

`pi` reads common provider environment variables automatically: `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, and others.

Readiness check, read-only:

`pi auth check --provider <provider> --json --no-refresh`

Pass `--provider` or `--model`. Exit `0` means ready, `1` not configured, and `2` invalid. Leave out `--credentials`. A `pi --list-models` call always exits `0`, so it does not show readiness.

For interactive login, run `pi auth login <provider> --no-browser` in a PTY with `process_start(pty: true)`, then give the login link or device code to the User.

For API-key setup, call `request_credential` with the matching provider entry name (for example `anthropic-api-key` → `ANTHROPIC_API_KEY`, `openai-api-key` → `OPENAI_API_KEY`, `deepseek-api-key` → `DEEPSEEK_API_KEY`), which Neha injects directly into `shell` and `process_start`. If the User grants an entry under another name, map the exact `env` variable reported by `request_credential`/`list_credentials` on launch (for example `ANTHROPIC_API_KEY="$<VAULT_ENV>" pi ...`) without printing the secret.

## Run and resume

Choose a short safe session ID whose first and last characters are letters or digits, matching `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$` and at most 128 characters, such as `pi-fix-auth`. `pi` creates that ID when it does not exist yet. Put `--session-id <id>` before `-p` so the Background Processes panel recognizes the tool and exposes `pi --session <id>` for any option combination:

`pi --session-id <id> -p --mode json "<task>"`

Resume in the same `cwd` with the same command and `--session-id <id>`. Staying in one directory avoids the interactive fork prompt that `--session` raises across directories. The human handoff command is `pi --session <id>`.

Stream directly to stdout/stderr; never redirect output to a `.log` file or append `; echo "EXIT=$?"`. The exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`; pass the brief as the normal prompt argument (an inline heredoc is fine when convenient).

With `--mode json`, `pi` still exits `0` when the assistant `stopReason` is `"error"`, `"aborted"`, or `"length"`. Wait for `agent_settled` and verify the final `message_end` event's `stopReason`.

`pi` has no built-in tool sandbox. `--approve` and `--no-approve` control only project-local extension and skill trust (`.pi/*`), not tool execution approval. When `pi` itself runs inside a container or Hosted Worker, rely on the container boundary; there is no OS sandbox of its own to nest.

## Observe an existing session (read-only)

- `coding-observe.mjs` lists and reads these files without unpacking anything by hand: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["reply", "--agent", "pi", "--id", "<id>"])`.
- pi stores each session as plain JSONL at `~/.pi/agent/sessions/--<encoded-cwd>--/<timestamp>_<id>.jsonl`, where the directory name encodes the session's cwd. Read that file directly (its tail, for example) to follow a session the User started outside your run; leave credential and environment files (`.credentials.yaml`, `.env`, pi's auth store) untouched.

## Export an HTML report

`pi --export <path-to-jsonl> <out.html>` needs the real session file path, such as the one above. A bare session ID fails with File not found. Deliver the exported HTML with `neha page save`.
