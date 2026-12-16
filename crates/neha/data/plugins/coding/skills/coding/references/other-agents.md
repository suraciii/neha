# Other coding agents

Read this before installing, configuring, or running `codex` or `claude`.

## Codex (`@openai/codex`)

**Install** (after User confirmation): `curl -fsSL https://chatgpt.com/codex/install.sh | sh` on macOS and Linux, `npm install -g @openai/codex`, or `brew install --cask codex`.

**Readiness and login:** `codex login status` exits `0` when ready, and `OPENAI_API_KEY` also works. For login, run `codex login --device-auth` inside a PTY.

**First run:** `codex exec --json -s workspace-write "<task>"`

- Add `--skip-git-repo-check` outside a Git repository.
- `--full-auto` was removed and is unavailable; use `--approve-for-me` when automatic approval is needed, or `codex -a never exec ...`.
- Read `thread_id` from the `thread.started` event.

**Resume:** `codex exec resume <thread_id> --json "<follow-up>"`

- Keep `codex exec resume <thread_id>` at the very front and put every other flag after it so the Background Processes panel can copy the resume command.
- Putting `-s`, `-C`, or `--add-dir` before `resume` hides the resume command from the panel.
- The human handoff command is `codex resume <thread_id>`.

## Claude (`claude`)

**Readiness and login:** `claude auth status --json` or `ANTHROPIC_API_KEY`. For login, run `claude auth login` inside a PTY.

**First run:** `claude -p --output-format stream-json --verbose --permission-mode acceptEdits "<task>"`

- `stream-json` requires `--verbose`.
- Non-interactive file edits need a suitable permission mode such as `acceptEdits`, `dontAsk`, or `auto`; `--output-format json` returns the final JSON.

**Resume:** `claude --resume <session_id> -p --output-format json --permission-mode acceptEdits "<follow-up>"`

- Put `--resume <session_id>` before `-p` so the Background Processes panel parses it.
- Use `--session-id` together with `--resume` or `--continue` only for an explicit fork, with `--fork-session`.
- The human handoff command is `claude --resume <session_id>`.
