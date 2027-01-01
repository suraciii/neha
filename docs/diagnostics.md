# Diagnostics

Neha writes structured diagnostics for the person running a Space and for the
support report they may paste into an issue. The diagnostics stay on the
machine and carry identifiers and outcomes, never the messages, prompts, or
Files a Bot handles.

## Logs

`neha serve`, `neha computer run`, and the one-shot commands write one JSON
object per line to stderr. stdout keeps the command's result and the startup
lines the desktop app and the tests read, so a diagnostic never appears there.

A Space usually runs under systemd or Docker, and that manager collects stderr:

```sh
journalctl -u neha -o cat | jq .
docker compose logs -f space
```

Only Neha's own events are written. A dependency's own request, frame, or
message log is never enabled, even at `trace`, because those records can carry
the values Neha sends.

The default level is `info` for `neha serve` and `neha computer run`, and
`warn` for a one-shot command, so a normal command stays quiet. `NEHA_LOG`
raises or lowers the level:

```sh
NEHA_LOG=debug neha serve
NEHA_LOG=info,neha::http=debug neha serve
NEHA_LOG=off neha serve
```

A malformed value stops the start before the Space opens its home, with an
error that names the bad directive.

| Variable | Values | Default |
| --- | --- | --- |
| `NEHA_LOG` | a level, or `target=level` directives separated by commas | `info` for `neha serve`, `neha computer run`, and `neha computer worker`, `warn` for a one-shot command |
| `NEHA_LOG_FORMAT` | `json` or `text` | `json` |
| `NEHA_ENV` | `development`, `staging`, `production`, or `test` | `production` |

`NEHA_LOG_FORMAT=text` prints the target, event name, and event fields for a
person reading a terminal. The JSON format adds the per-line service identity
and trace identifiers, and is the one a log pipeline reads.

## Read one line

```json
{"timestamp":"2026-11-28T21:07:55.123456Z","level":"INFO","target":"neha::space","event":"space.start","message":"the Space is serving","service":"neha-space","service_version":"2026.12.1","deployment_environment":"production","version":"2026.12.1","addr":"127.0.0.1:7337","public_origin":"","storage_kind":"local","worker_mode":false,"ui":false}
```

The `event` name is the stable part. The `message` is for a person and may
change. A line inside a trace span also carries
`openTelemetry.traceId` and `openTelemetry.spanId`.

A panic replaces the raw panic line with a `diag.panic` event and one human
line that names the location; the panic payload is not copied. A backtrace
follows only when `RUST_BACKTRACE` asks for one.

Every HTTP response carries `x-request-id` and a W3C `traceparent`; a valid
caller-supplied `x-request-id` is kept. Set
`NEHA_LOG=debug` to see one `http.request` line per request; a 5xx answer
records exactly one `http.failed` error with the matched route template, not
the raw path. The same trace id follows one run into its
Computer and MCP server calls, so `grep` for the id connects the lines.

`eng/diagnostics.md` lists every event and field. Start with these:

| Event | Meaning |
| --- | --- |
| `space.start` | the Space serves, with the build, address, and storage kind |
| `space.stop` | a stop signal arrived, with the reason and uptime |
| `space.start.failed` | the Space could not start; the line names the phase and the report |
| `diag.panic` | a thread panicked, with the source location |
| `run.fail` | a run could not finish |
| `computer.connect.failed` | a Local Computer lost its channel and reconnects |

## Metrics

`GET /metrics` is closed by default (404). Set a token of 32 or more
characters with no whitespace to enable it:

```sh
export NEHA_METRICS_TOKEN="$(openssl rand -hex 32)"   # 64 characters
neha serve &                                         # listens on 127.0.0.1:7337
curl -H "Authorization: Bearer $NEHA_METRICS_TOKEN" http://127.0.0.1:7337/metrics
```

The response is Prometheus text (`text/plain; version=0.0.4`). A missing or
wrong token answers 401; a malformed token keeps the endpoint closed and logs
`metrics.disabled` at start. Do not expose the endpoint without a proxy rule
that limits who can reach it.

Useful queries:

```promql
# Run failure rate over five minutes
sum(rate(neha_runs_finished_total{status="failed"}[5m]))
  / sum(rate(neha_runs_finished_total[5m])) > 0.2

# Model retries
sum(rate(neha_model_retries_total[5m])) > 1

# Queue backlog
max_over_time(neha_runs_queued[10m]) > 5

# A Local Computer is offline while Local Automation backlog waits
neha_computers_connected < 1 and neha_runs_queued > 0

# Record growth over an hour
delta(neha_record_bytes[1h]) > 1e9

# MCP call latency (p95 by method)
histogram_quantile(0.95, sum by (le, method) (rate(neha_mcp_call_duration_seconds_bucket[5m])))
```

`GET /readyz` answers 200 `{"status":"ready"}` while the Space accepts new
work and 503 `{"status":"shutting_down"}` once shutdown starts. It reports
whether new work is accepted, not whether a dependency is healthy; `/healthz`
remains the liveness check.

## A diagnostics report

An Admin can ask the running Space for a local, content-free report:

```sh
neha diagnostics          # a Markdown report to paste into an issue
neha diagnostics --json   # the same report for a script
```

It names the build, OS and architecture, uptime, whether the listener is
loopback or public, the File store kind, worker mode, counts of accounts, Bots,
Chats, Computers (online/offline), runs (queued/running/waiting) and pending
approvals, the last ten runs (identifier, Bot, status, cursor, token usage), and
the logging and metrics switches. The `configuration.log` field reports only
`off`, a plain level, `default`, or `custom`: a custom `NEHA_LOG` directive can
name private targets, so its text is not echoed. It never contains message text,
display names, paths, prompts, tool arguments, credentials, or raw error
strings. The Admin only can fetch it; a Member receives 403.

This report summarizes the running Space; it is not a Run trace. `neha diag run`
and `neha diag chat` below read recorded Runs and can include shortened action
summaries and text fields after masking.

## Diagnose a Run or Chat

`neha diag run <run-id>` reads one Run's recorded trace and context composition
through the Space and prints an overview, its context usage, one line per step
with prompt tokens and cache hit rate, and the anomalies it finds.
`neha diag chat <chat-id>` diagnoses the most recent Runs in a Chat or Group;
`--limit N` sets how many Runs it reads, from 1 to 50, with 10 as the default.

Unlike `neha diagnostics`, these commands read the recorded Run trace and
context composition; the output includes action summaries and shortened text
fields from the Run after credential masking.

Add `--out report.html` to write a single-file, read-only HTML report. The
report embeds its own styles, loads nothing from the network, and shows the
overview, the four context parts, each step's input and cache hit rate, the
anomaly list, and action summaries. Add `--json` to print the same diagnostic
data as a structured document.

Before any terminal, JSON, or HTML output, the command masks credentials in
action arguments, outputs, errors, and headers, masks sensitive URL query
values and long encoded values, and shortens each text field. Review the result
before sharing it.

## A failed start

A `neha serve` that fails before it serves writes one private report under the
Space's home:

```text
<NEHA_HOME>/logs/startup-<unix-ms>-<pid>.log
```

The directory is readable only by the user and on Unix the file is mode 0600.
The report contains the build, the start phase, an error kind, and a typed
summary of the failure. The summary names the failed step and leaves out the
original error text, which can quote a
configuration value, a path, or a provider response. The same failure prints
one `space.start.failed` line with the report path; when the report cannot be
written, that line carries a `write_error` instead.

The command's own last line is its ordinary error message, not a diagnostic
line, and can name a configuration value. The JSON lines and the report are the
allowlisted form.

The report can still name the build, a provider, or a bucket through the
summary warning; review it before you paste it into an issue.

## What is never written

- message text, model replies, prompts, tool arguments or results;
- File names or File content;
- display names, passwords, invitation secrets, bearer tokens, cookies,
  headers, or provider keys;
- an absolute path outside the diagnostic's own file, except the startup
  report path you must find;
- a client IP address, outside the sign-in and rate-limit events;
- an audit trail of sign-ins or approvals; the record is the User-visible
  history, and diagnostics are not a compliance audit.

## Troubleshooting

Run `neha deployment doctor --json` (add `--public-url https://<your-domain>` to
probe through your reverse proxy or load balancer) before changing log levels or
restarting containers. It reports the deployment `phase` (`unhealthy`,
`awaiting_setup`, or `ready`), individual check results, and ordered
`next_actions`.

| Symptom | Check |
| --- | --- |
| `/api/*` returns `503` with `{"error": "setup_required"}` | expected while `phase` is `awaiting_setup`; run `neha deployment setup-url` and complete `/setup` in a browser instead of debugging the reverse proxy |
| Setup link stopped working or was missed in logs | run `neha deployment setup-url` (reuses an unexpired token across restarts; pass `--rotate` to issue a new one) |
| no logs at all | `NEHA_LOG` is `off` or higher than the event's level; a one-shot command defaults to `warn` |
| logs are text | `NEHA_LOG_FORMAT=text` is set; unset it for JSON |
| a start fails with no reason | read `space.start.failed` on stderr and the report it names under `<NEHA_HOME>/logs` |
| a service manager shows no stderr | the unit or compose service captures stderr; `journalctl` or `docker compose logs` shows it |
| a report is unreadable | the file is owned by the user that ran `neha`; on Unix the directory is 0700 |

## Desktop logs

The Neha desktop shell writes `neha-desktop.log` in Electron's per-user logs
directory and rotates it at 5 MB to `neha-desktop.old.log`:

- Windows: `%APPDATA%\Neha\logs`
- macOS: `~/Library/Logs/Neha`
- Linux: `~/.config/Neha/logs`

The shell logs its own events and the Space's stderr; it does not copy startup
stdout, and it logs a Space invitation's origin without its secret. On a failed start it shows the
error, the log tail, and the log path; **Neha → Open Logs Folder** opens the
directory. The file stays on this machine and is never uploaded; it can contain
local paths, so review it before sharing. `neha diagnostics` is the shareable
report.

## Related

- [Serve a Space on a domain](deploying.md)
- [Run a Space in containers](container.md)
- [Computers](computer.md)
