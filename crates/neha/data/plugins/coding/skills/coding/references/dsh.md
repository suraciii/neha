# dsh

Read this before installing, configuring, running, or observing `dsh`.

## Install and prerequisite

- `dsh` requires Node `^24.22.3 || >=26.13.1`; Node 22 and Node 25 do not satisfy it.
- Install after User confirmation: `npm install -g @deepseek-ai/dsh`
- Verify with `dsh --version`.

## Headless profile scope, credentials, and config

`dsh --profile headless` (shorthand `dsh headless`) inherits the full `dsh-base` coding harness—shell, OS sandbox, background jobs, filesystem/search/web tools, project and user skills, `AGENTS.md`/`CLAUDE.md` instructions, subagents/team, and compaction—so it is already a minimal, complete coding agent without mounting `dsh web` UI plugins.

- `headless` omits `@deepseek-ai/dsh-mcp-manager` (mounted in `web-app` and `sdk-app`) and stays lean without MCP by default; when a task or the User asks for MCP inside `dsh headless`, add only the requested `@deepseek-ai/dsh-mcp-client` row(s) in `$DSH_HOME/profiles/headless/cordis.patch.yml` (which waits for connection and tool discovery before turn 1; re-enable `credentials` only if using `${credential:...}` `expandTemplates` or OAuth).
- `headless` disables `credentials`, `authorization`, and `deepseek-account` by default, so it ignores `$DSH_HOME/.credentials.yaml` and the account login saved by `dsh web` or Desktop.
- It reads the API key from the launch environment, then `<cwd>/.env`, then `$DSH_HOME/.env`, in that order. An exported empty `DEEPSEEK_API_KEY=""` shadows `.env`; `unset` it first.
- Readiness check (read-only): check whether `DEEPSEEK_API_KEY` (or the configured provider key) is non-empty in the environment (`test -n "${DEEPSEEK_API_KEY:-}"`) or whether `$DSH_HOME/profiles/headless/cordis.patch.yml` configures a provider or re-enables saved credentials, rather than printing `.credentials.yaml` or `.env` contents.
- When collecting an API key via `request_credential`, request the matching Vault entry name (for example `deepseek-api-key`, which Neha injects directly as `DEEPSEEK_API_KEY` into `shell` and `process_start`). If the User grants an entry under another name, map the exact `env` variable reported by `request_credential`/`list_credentials` on launch (for example `DEEPSEEK_API_KEY="$<VAULT_ENV>"`) without printing the secret; let the User edit `$DSH_HOME/.env` directly if they want a local file instead.
- To let `headless` reuse GUI-saved credentials, set `disabled: false` for `credentials`, `authorization`, and `deepseek-account` in `$DSH_HOME/profiles/headless/cordis.patch.yml` (or pass `--patch` for a one-off override).

`dsh web` Settings → Models writes `$DSH_HOME/profiles/web/cordis.patch.yml`, and `headless` does not read that file.

- On a machine where the User already uses `dsh web`, inspect its non-secret provider and default model setup and align `$DSH_HOME/profiles/headless/cordis.patch.yml` persistently (backing it up first, and re-enabling saved credentials when reusing them) rather than repeating temporary `--patch` files.
- Before editing `cordis.patch.yml` or passing `--patch`, ask the installed `dsh` what it actually configures: `dsh --profile headless --dump-config` prints the composed entry list with the real plugin `id`s, and `dsh --profile headless --dump-config-schema` prints the JSON Schema for those entries and for patches. Neither mounts the profile or needs a model call, so they are the zero-token way to find an id or field name instead of guessing one, and to confirm an edit took effect (`--dump-config` again after writing).
- When changing `- id: llm-pi-ai` or `agent-default-model`, write only to `$DSH_HOME/profiles/headless/cordis.patch.yml`. Cordis replaces a block instead of deep-merging it, so writing `- id: llm-pi-ai` to root `$DSH_HOME/cordis.patch.yml` overwrites and erases every Provider configured in `dsh web`; for the same reason, copy the existing fields of any block you patch from `--dump-config` and change only what you mean to change.
- To share a new Provider across profiles, mount it with `- insert:` on `@deepseek-ai/dsh-llm-pi-ai/provider`.

Out of the box, only `DEEPSEEK_API_KEY` (`deepseek-official` / `deepseek-flash`) works directly. Third-party Providers such as `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` need `providers` under `llm-pi-ai` and `agent-default-model` in `$DSH_HOME/profiles/headless/cordis.patch.yml`.

## Run and resume

- First run (pass `cwd` in `process_start`, stream NDJSON to stdout rather than redirecting to a log file, never append `; echo "EXIT=$?"`, and omit `--session-id` because an unknown ID is an error):
  `dsh --profile headless --json --approval-policy never "<task>"`
- The exit wake and `process_read(view: "conversation")` return the scrubbed reply and `agent_session_id`; pass the brief as the normal prompt argument. Once started in the background with `notify_on_exit: true`, reply briefly and end your turn to wait for exit or silence wake.
- Do not wrap a `dsh` session in an exit-and-restart polling script; stay attached to one background `process_start` with `watch_idle_secs` or check on demand with `process_read`.
- This keeps the default `workspace-write` OS sandbox and uses `--approval-policy never` so a headless run does not stall on an approval.
- Add `--add-dir <abs-path>` for extra writable directories. In a linked `git worktree` of a trusted repository, also pass `--add-dir "$(git rev-parse --path-format=absolute --git-common-dir)"` so `git add`/`git commit` can write the shared object store and refs; repeat it when resuming. `--permission-mode danger-full-access` disables all OS sandboxing; use it only with explicit User approval or when the environment is already sandboxed.
- Read `sessionId` from the first NDJSON line `{"type":"session","sessionId":"session-...","cwd":"..."}`.
- Resume in the same `cwd` (keep `--session-id` first for the background panel):
  `dsh --profile headless --session-id <id> --json --approval-policy never "<follow-up>"`
- `--permission-mode`, `--approval-policy`, and `--add-dir` do not persist; repeat them on every resume.
- A run is complete only when the exit code is `0` and `final.reason.kind` is `"completed"`.
- For a human handoff, open the session in `dsh web`: it shows a headless session's snapshot.

## Working with `dsh web` and Desktop

- `coding-observe.mjs` reads the projcache for `list`/`status` and decompresses the session log for `reply`: `run_skill_script(skill: "coding", script: "coding-observe.mjs", arguments: ["reply", "--agent", "dsh", "--id", "<id>", "--turns", "5"])`.
A session has one writer: `dsh web` cannot write while a run holds the session, and `dsh web` holds the lock from its first write until that process exits. Resume only sessions that headless created; sessions created by `dsh web` carry `agentPreset: "standard"` and headless refuses to adopt them.

To check progress on an existing `dsh web` or Desktop session without taking it over:

- Use a configured read-only `dsh` observer tool or MCP first when available.
- Otherwise read the plain JSON projection cache at `$DSH_HOME/storages/session_projcache/sessions/<session-id>.json` (`turnBoundary`, `turnOutline`, `sessionStats`, `todos`, `goal`, `userQuestions`, `approvalState`, plus `timeline` when enabled) for current state and brief activity without decompressing `.jsonl.zstd`—it refreshes atomically on `turn/end` and periodically during active runs.
- When the target `dsh` window is open on screen and a quick UI status check is enough, read-only `app_observe` works without extra setup or write approvals.
- Read the tail of `session.v4.jsonl.zstd` in read-only mode only when you genuinely need an untruncated assistant reply beyond the 120-character `turnOutline` preview, and leave `$DSH_HOME/.credentials.yaml` untouched.

## Windows

`--add-dir` widens only the harness file read/write tools; it does not widen the sandbox for child-process directories.
