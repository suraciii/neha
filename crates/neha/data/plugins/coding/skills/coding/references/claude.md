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

- First run (prefer an explicit `--session-id <uuid>` before `-p` so the Background Processes panel exposes `claude --resume <uuid>` from run #1 and the transcript binds; background runs stream NDJSON so a thinking turn never looks silent):
  `claude --session-id <uuid> -p --output-format stream-json --verbose --permission-mode acceptEdits "<task>"`
- Use `--permission-mode plan` for read-only codebase analysis and planning. Permission modes differ on shell commands: `acceptEdits` auto-accepts file edits only, so an unattended run denies command prompts it cannot answer; `dontAsk` never prompts and allows only what existing permission rules already authorize; `auto` lets Claude Code's native classifier allow or deny permission requests. Pick `auto`, `dontAsk` with matching allow rules, or `bypassPermissions` (only inside an externally sandboxed environment) when the task needs unattended shell commands.
- `--output-format stream-json` requires `--verbose`. Read `session_id` from the events and treat the run as complete only when the terminal `type:"result"` event reports `subtype === "success"` and `is_error === false`—exit `0` alone is not enough. With `--output-format json`, verify the same fields on the single result object.
- Resume (put `--resume <session_id>` before `-p` so the Background Processes panel parses it):
  `claude --resume <session_id> -p --output-format stream-json --verbose --permission-mode acceptEdits "<follow-up>"`
- Use `--session-id` with `--fork-session` only for an explicit fork. Do not use `--continue`: a continued existing session has no fresh transcript watermark, so Neha refuses to bind its transcript and falls back to raw stream output.
- Stream directly to stdout/stderr; never redirect output to a `.log` file or append `; echo "EXIT=$?"`. The exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`; pass the brief as the normal prompt argument (an inline heredoc is fine when convenient).
- The human handoff command is `claude --resume <session_id>`.

## Observe an existing session (read-only)

- Saved sessions are plain JSONL at `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl` (`subagents/` holds a subagent's own log, not the session). Read that file to follow a session the User started outside your run, and leave credential and environment files untouched.
- `coding-observe.mjs` reads the project JSONL: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["reply", "--agent", "claude", "--id", "<session-id>"])`.
