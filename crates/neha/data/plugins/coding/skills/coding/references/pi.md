# pi

Read this before installing, configuring, or running `pi`.

## Install

Install after User confirmation.

- macOS and Linux (recommended; ships a private Node):
  `curl -fsSL https://pi.dev/install.sh | sh`
  Installs to `~/.pi/agent/bin/pi`. On a Local Computer, `neha-computer` already probes `~/.pi/agent/bin`, so `neha computer run` needs no restart. On an SSH Computer, use the absolute path or add `~/.pi/agent/bin` to the PATH your shell uses.
- Windows:
  `powershell -c "irm https://pi.dev/install.ps1 | iex"`
  The default `bash` tool needs Git for Windows. For native PowerShell, set `"defaultTools": ["read", "powershell", "edit", "write"]` in `~/.pi/agent/settings.json`, or pass `--tools +powershell,-bash`.
- Direct npm (Node `>=22.19.0`):
  `npm install -g --ignore-scripts @earendil-works/pi-coding-agent`

## Auth and readiness

`pi` reads common provider environment variables automatically: `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, and others.

Readiness check, read-only:

`pi auth check --provider <provider> --json --no-refresh`

Pass `--provider` or `--model`. Exit `0` means ready, `1` not configured, and `2` invalid. Leave out `--credentials`. A `pi --list-models` call always exits `0`, so it does not show readiness.

For interactive login, run `pi auth login <provider> --no-browser` in a PTY with `process_start(pty: true)`, then give the login link or device code to the User.

## Run and resume

Choose a short safe session ID whose first and last characters are letters or digits, matching `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$` and at most 128 characters, such as `pi-fix-auth`. `pi` creates that ID when it does not exist yet. Put `--session-id <id>` before `-p` so the Background Processes panel recognizes the tool and exposes `pi --session <id>` for any option combination:

`pi --session-id <id> -p --mode json "<task>"`

Resume in the same `cwd` with the same command and `--session-id <id>`. Staying in one directory avoids the interactive fork prompt that `--session` raises across directories. The human handoff command is `pi --session <id>`.

With `--mode json`, `pi` still exits `0` when the assistant `stopReason` is `"error"`, `"aborted"`, or `"length"`. Wait for `agent_settled` and verify the final `message_end` event's `stopReason`.

`pi` has no built-in tool sandbox. `--approve` and `--no-approve` control only project-local extension and skill trust (`.pi/*`), not tool execution approval.

## Export an HTML report

`pi --export <path-to-jsonl> <out.html>` needs the real session file path, such as `~/.pi/agent/sessions/--<encoded-cwd>--/<timestamp>_<id>.jsonl`. A bare session ID fails with File not found. On a Local Computer the exported HTML can be delivered with `neha page save`; on an SSH Computer, return it through the available file transfer or attachment path.
