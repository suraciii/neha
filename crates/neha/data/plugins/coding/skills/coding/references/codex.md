# Codex (`codex`)

Read this before installing, configuring, or running `codex`.

## Install

Install after User confirmation.

- macOS and Linux: `curl -fsSL https://chatgpt.com/codex/install.sh | sh` (installs to `~/.local/bin/codex`, already probed by `neha-computer`), `npm install -g @openai/codex`, or `brew install --cask codex`.

## Auth and readiness

- Readiness check (read-only): `codex login status` exits `0` when ready; `OPENAI_API_KEY` also works.
- Interactive login: run `codex login --device-auth` inside a PTY (`process_start(pty: true)`) and pass the link and device code to the User.
- API key: call `request_credential` with `openai-api-key` so Neha injects `OPENAI_API_KEY` directly into `shell` and `process_start`, or sign in without echoing the secret (`printenv <VAULT_ENV> | codex login --with-api-key`, using `OPENAI_API_KEY` or the exact `env` variable reported by `request_credential`/`list_credentials`).

## Run and resume

- First run:
  `codex exec --json -s workspace-write "<task>"`
- Use `-s read-only` for read-only codebase analysis, or `codex exec review` for non-interactive code review.
- Add `--skip-git-repo-check` outside a Git repository, and `--worktree` to isolate parallel changes in a managed Git worktree. `-o <file>` writes the final message cleanly to a file.
- `--full-auto` was removed and is unavailable; use `--approve-for-me` when automatic approval is needed, or `codex -a never exec ...`.
- Read `thread_id` from the `thread.started` JSONL event.
- Resume:
  `codex exec resume <thread_id> --json "<follow-up>"`
- Keep `codex exec resume <thread_id>` at the very front and put every other flag after it so the Background Processes panel can copy the resume command. Putting `-s`, `-C`, or `--add-dir` before `resume` hides the resume command from the panel; `codex exec resume` itself does not accept `-s`, `--approve-for-me`, `-C`, or `--add-dir`.
- The human handoff command is `codex resume <thread_id>`.
