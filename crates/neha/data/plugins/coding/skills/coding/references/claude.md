# Claude Code (`claude`)

Read this before installing, configuring, or running `claude`.

## Install

Install after User confirmation. The native installer bundles its runtime and needs no Node.js.

- macOS and Linux: `curl -fsSL https://claude.ai/install.sh | bash` (installs to `~/.local/bin/claude`, already probed by `neha-computer`).
- Windows (PowerShell): `irm https://claude.ai/install.ps1 | iex`
- Homebrew (macOS): `brew install --cask claude-code`

## Auth and readiness

- Readiness check (read-only): `claude auth status` (returns JSON; exits `0` when signed in, `1` when not), or check whether `ANTHROPIC_API_KEY` is set.
- Interactive login: run `claude auth login` inside a PTY (`process_start(pty: true)`) and pass the sign-in link to the User (`--console` for API billing, `--sso` for SSO).
- API key: call `request_credential` with `anthropic-api-key` so Neha injects `ANTHROPIC_API_KEY` directly into `shell` and `process_start`; if the User grants an entry under another name, map the exact `env` variable reported by `request_credential`/`list_credentials` (`ANTHROPIC_API_KEY="$<VAULT_ENV>"`) on launch without printing the secret.

## Run and resume

- First run (optional `--session-id <uuid>` before `-p` lets the Background Processes panel expose `claude --resume <uuid>` on run #1):
  `claude -p --output-format json --permission-mode acceptEdits "<task>"`
- Use `--permission-mode plan` for read-only codebase analysis and planning. Non-interactive edits need a suitable permission mode such as `acceptEdits`, `dontAsk`, or `auto`.
- For streaming NDJSON events, use `--output-format stream-json --verbose` (`stream-json` requires `--verbose`).
- Read `session_id` and `is_error` from the JSON output; confirm exit `0` and `is_error` is `false`.
- Resume (put `--resume <session_id>` before `-p` so the Background Processes panel parses it):
  `claude --resume <session_id> -p --output-format json --permission-mode acceptEdits "<follow-up>"`
- Use `--session-id` together with `--resume` or `--continue` only for an explicit fork, with `--fork-session`.
- The human handoff command is `claude --resume <session_id>`.
