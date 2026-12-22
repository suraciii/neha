# dsh

Read this before installing, configuring, or running `dsh`.

## Install and prerequisite

- `dsh` requires Node `^24.22.3 || >=26.13.1`; Node 22 and Node 25 do not satisfy it.
- Install after User confirmation: `npm install -g @deepseek-ai/dsh`
- Verify with `dsh --version`.

## Headless credentials and profiles

`dsh --profile headless` (shorthand `dsh headless`) disables `credentials`, `authorization`, and `deepseek-account` by default.

- It ignores `$DSH_HOME/.credentials.yaml` and the account login saved by `dsh web` or Desktop.
- It reads the API key from the launch environment, then `<cwd>/.env`, then `$DSH_HOME/.env`, in that order.
- An exported empty `DEEPSEEK_API_KEY=""` shadows `.env`; `unset` it first.
- Readiness check (read-only): check whether `DEEPSEEK_API_KEY` (or the configured provider key) is non-empty in the environment (`test -n "${DEEPSEEK_API_KEY:-}"`) or whether `$DSH_HOME/profiles/headless/cordis.patch.yml` configures a provider or re-enables saved credentials, rather than printing `.credentials.yaml` or `.env` contents.
- When collecting an API key via `request_credential`, request the matching Vault entry name (for example `deepseek-api-key`, which Neha injects directly as `DEEPSEEK_API_KEY` into `shell` and `process_start`). If the User grants an entry under another name, map the exact `env` variable reported by `request_credential`/`list_credentials` on launch (for example `DEEPSEEK_API_KEY="$<VAULT_ENV>"`) without printing the secret; let the User edit `$DSH_HOME/.env` directly if they want a local file instead.
- To let headless reuse GUI-saved credentials, set `disabled: false` for `credentials`, `authorization`, and `deepseek-account` in `$DSH_HOME/profiles/headless/cordis.patch.yml` (or pass `--patch`).

`dsh web` Settings → Models writes `$DSH_HOME/profiles/web/cordis.patch.yml`, and headless does not read that file.

- When changing `- id: llm-pi-ai` or `agent-default-model`, write only to `$DSH_HOME/profiles/headless/cordis.patch.yml`.
- Cordis replaces a block instead of deep-merging it, so writing `- id: llm-pi-ai` to `$DSH_HOME/cordis.patch.yml` overwrites and erases every Provider configured in `dsh web`.
- To share a new Provider across profiles, mount it with `- insert:` on `@deepseek-ai/dsh-llm-pi-ai/provider`.

Out of the box, only `DEEPSEEK_API_KEY` (`deepseek-official` / `deepseek-flash`) works directly. Third-party Providers such as `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` need `providers` under `llm-pi-ai` and `agent-default-model` in `$DSH_HOME/profiles/headless/cordis.patch.yml`.

## Run and resume

- First run (pass `cwd` in `process_start`, let NDJSON stream to stdout rather than redirecting to a log file, and omit `--session-id` because an unknown ID is an error):
  `dsh --profile headless --json --approval-policy never "<task>"`
- Once started in the background with `notify_on_exit: true`, reply briefly and end your turn to wait for exit or silence wake.
- This keeps the default `workspace-write` OS sandbox and uses `--approval-policy never` so a headless run does not stall on an approval.
- Add `--add-dir <abs-path>` for extra writable directories. `--permission-mode danger-full-access` disables all OS sandboxing; use it only with explicit User approval or when the environment is already sandboxed.
- Read `sessionId` from the first NDJSON line `{"type":"session","sessionId":"session-...","cwd":"..."}`.
- Resume in the same `cwd` (keep `--session-id` first for the background panel):
  `dsh --profile headless --session-id <id> --json --approval-policy never "<follow-up>"`
- `--permission-mode`, `--approval-policy`, and `--add-dir` do not persist; repeat them on every resume.
- A run is complete only when the exit code is `0` and `final.reason.kind` is `"completed"`.
- For a human handoff, open the session in `dsh web`: it shows a headless session's snapshot.

## Working with `dsh web` and Desktop

A session has one writer: `dsh web` cannot write while a run holds the session, and `dsh web` holds the lock from its first write until that process exits. Resume only sessions that headless created; sessions created by `dsh web` carry `agentPreset: "standard"` and headless refuses to adopt them.

## Windows

`--add-dir` widens only the harness file read/write tools; it does not widen the sandbox for child-process directories.
