# Diagnostics

This page states the rules every diagnostic signal follows. It is the one
authority for the event catalog, the field allowlist, the configuration
variables, and the startup report. Code comments and user guides link here
instead of repeating the rules.

## Signals stay on the machine

A diagnostic signal leaves the process only on stderr. stdout carries the
command's result, the startup lines the desktop and the tests parse, and a
Desktop-managed daemon's NDJSON control events, so a diagnostic never writes
there.

The Desktop shell and its bundled daemon ship in lockstep, so the control-event
protocol has no version negotiation: an older Desktop shell and a newer daemon
(or the reverse) are not expected to work together.

The Space sends no telemetry anywhere. No external sink, collector, product
analytics endpoint, or crash service receives a signal. A future sink is a
separate product decision; until then, an operator reads stderr through
journald, Docker, or the desktop shell.

The record stays the source of truth and the User-visible audit. A diagnostic
signal references a record identifier; it never copies a message, a reply, a
prompt, a tool argument or result, a file name or content, a display name, or a
credential.

## Configuration

| Variable | Values | Default | Invalid |
| --- | --- | --- | --- |
| `NEHA_LOG` | level names or `target=level` directives | `info` for `serve`, `supervisor`, `computer run`, and `computer worker`, `warn` for a one-shot command | the start fails before the home opens |
| `NEHA_LOG_FORMAT` | `json` or `text` | `json` | the start fails |
| `NEHA_ENV` | `development`, `staging`, `production`, `test` | `production` | the start fails |
| `NEHA_LOG_BACKTRACE` | `1` or `0` | `0` | any other value disables the extra frames |

`NEHA_LOG` uses the same directive language as `RUST_LOG`. A plain list of
levels and targets uses a stateless target filter; a directive that names a
span or a field uses the richer filter. Neha reads only `NEHA_LOG`, so a
`RUST_LOG` set for another program cannot change a Space's logging.

The text format exists for a person reading a terminal. It carries the target,
the event name, and the event fields as `key=value` pairs; it omits the per-line
service identity and the trace identifiers. A log pipeline reads the JSON
format.

`NEHA_ENV` also becomes the line's `deployment_environment` field.

## Line shape

Only the Neha targets in the table below are enabled. A dependency's own
events are never written, at any level: a WebSocket or HTTP dependency logs its
requests and messages, including the values Neha sends, and those records would
bypass the scrubber and the catalog.

The JSON format writes one object per line on stderr:

| Key | Type | Meaning |
| --- | --- | --- |
| `timestamp` | string | RFC 3339 in UTC, microsecond precision |
| `level` | string | `TRACE`, `DEBUG`, `INFO`, `WARN`, or `ERROR` |
| `target` | string | stable module name from the target table |
| `event` | string | stable dotted event name from the catalog |
| `message` | string | short sentence for a person; not a contract |
| `service` | string | `neha-space`, `neha-computer`, `neha-supervisor`, or `neha-cli` |
| `service_version` | string | the package version |
| `deployment_environment` | string | the `NEHA_ENV` value |
| `openTelemetry` | object | present inside a trace span: lowercase hex `traceId` and `spanId` |
| event fields | any | snake_case values named by the catalog |

The catalog reserves these keys; an event field never repeats one. The
`openTelemetry` key is reserved for the tracing rules; a process that emits no
span omits it.

Event fields follow these types:

- an identifier is a string;
- a duration is `*_ms` as an integer in a log event and seconds in a metric;
- a size is `*_bytes`;
- a classification is a bounded enum such as `outcome`, `status`, `reason`,
  `error_kind`, `phase`, or `storage_kind`;
- an error is a fixed `error_kind` and, where a message is safe, an
  `error_message` from [`scrub_error`](../crates/neha/src/diagnostics.rs)
  that is at most 1024 characters; the scrubber removes credentials, quoted
  values, URLs' private parts, and absolute paths;
- a user-controlled value comes from `sanitize_value`, which removes control
  characters and bounds the length.

A field is allowed when this page names it. A new field changes this page and
the code together, and the reviewer checks that it cannot carry content, a
credential, a path, or an unbounded identity.

## Targets

| Target | Code |
| --- | --- |
| `neha::space` | Space lifecycle |
| `neha::hosting` | Hosting lifecycle |
| `neha::http` | HTTP requests, responses, and server errors |
| `neha::ws` | client WebSocket connections |
| `neha::command` | one client command |
| `neha::model` | Provider Model calls |
| `neha::mcp` | MCP server calls |
| `neha::mcp_app` | MCP App card tool and resource relays |
| `neha::security` | refused requests and sign-in limits |
| `neha::metrics` | the metrics endpoint |
| `neha::store` | record reads, appends, and recovery |
| `neha::blob` | File bytes storage |
| `neha::catalog` | model catalog refresh |
| `neha::runs` | run execution |
| `neha::computer` | Computer pairing and channel |
| `neha::computer::status` | Local daemon connection and screen activity diagnostics |
| `neha::screen` | Screen viewer lifecycle |
| `neha::worker` | worker lifecycle |
| `neha::supervisor` | the Docker Supervisor (Local and Standalone) and its Local bridge |
| `neha::push` | Web Push delivery |
| `neha::diag` | diagnostics themselves and panics |
| `neha::cli` | CLI progress that is not a diagnostic |

## Event catalog

An event name is a contract; a message is not. Each event carries the
identifiers that connect it to the record, and no content.

| Event | Level | Fields | When |
| --- | --- | --- | --- |
| `diag.start` | debug | `log_format` | the subscriber is installed |
| `diag.shutdown` | debug | — | the process stops |
| `diag.panic` | error | `location`, `thread`, and `frames` when backtraces are enabled | a panic hook runs |
| `space.start` | info | `version`, `schema_version`, `protocol_version`, `addr`, `public_origin`, `storage_kind`, `worker_mode`, `ui` | the Space serves |
| `space.stop` | info | `reason`, `uptime_s` | a stop signal arrives |
| `space.start.failed` | error | `phase`, `error_kind`, `error_message`, and `file` when a report was saved, `write_error` when it could not be, or neither when the home is unknown | the Space cannot start |
| `config.flag.unknown` | warn | `flag_key`, `source` | an unknown or retired feature flag key is ignored in `staging` or `production` |
| `labs.flag.updated` | info | `flag_key`, `scope`, `enabled` | a User or Space Admin toggled or reset an experimental feature flag |
| `space.storage.unavailable` | warn | `storage_kind`, `error_kind` | a Space starts while its File store is temporarily unreachable |
| `hosting.storage.unavailable` | warn | `storage_kind`, `error_kind` | Hosting starts while the deployment File store is temporarily unreachable |
| `hosting.space.purge_blobs_failed` | warn | `space`, `error_kind` | an expired Space's File store objects could not be purged and its row was retained for retry |
| `http.request` | debug | `request_id`, `method`, `route`, `status`, `duration_ms` | one HTTP request finished |
| `http.failed` | error | `request_id`, `status`, `error_kind` | one HTTP request answered 5xx |
| `ws.connect` | debug | `connection_id` | a client WebSocket connected |
| `ws.disconnect` | debug | `connection_id` | a client WebSocket disconnected |
| `command.start` | debug | `command_id` | one command started |
| `command.fail` | warn | `command_id`, `code`, and `cause` when a command returned an error | one command was refused |
| `run.start` | info | `run_id`, `bot_id`, `chat_id`, `resumed` | a run starts |
| `run.finish` | info | `run_id`, `bot_id`, `chat_id`, `outcome`, `duration_ms`, and the usage fields when reported | a run ends |
| `model.call` | info or warn | `outcome`, `duration_ms`, `error_kind` on failure, and the token fields on success | one Model call ends |
| `mcp.call` | debug or warn | `method`, `transport`, `outcome`, `error_kind` on failure | one MCP call ends |
| `mcp_app.call` | info or warn | `server`, `confirmed`, `outcome`, `duration_ms` | one relayed MCP App tool call ends or awaits confirmation |
| `mcp_app.resource` | info or warn | `server`, `outcome`, `duration_ms` | one relayed MCP App `ui://` resource read ends |
| `computer.connected` | debug | `computer_id` | a Computer channel opened |
| `computer.disconnected` | debug | `computer_id` | a Computer channel closed |
| `computer.screen.opened`, `computer.screen.closed` | info | `viewers`, `controlled` | a Local viewer bridge opens or ends |
| `computer.control.changed` | info | `viewers`, `controlled` | the Local daemon updates a remote input route |
| `screen.viewer.refused` | warn | `bot_id`, `computer_id`, `is_local`, `code`, `elapsed_ms` | a viewer watch was refused (`code` is the stable client refusal code, including Hosted Compute drain and billing codes) |
| `screen.viewer.live` | info | `bot_id`, `computer_id`, `is_local`, `elapsed_ms` | a viewer watch received its first non-empty picture bytes |
| `screen.viewer.not_started` | warn | `bot_id`, `computer_id`, `is_local`, `elapsed_ms` | a viewer watch ended before the screen started |
| `screen.viewer.failed` | warn | `bot_id`, `computer_id`, `is_local`, `error_message`, `elapsed_ms` | a viewer watch ended because the Computer reported a failure (already scrubbed by `scrub_error`) |
| `computer.action` | debug | `bot_id`, `phase`, and `status` when it finished | a Computer Action starts, finishes, or is cancelled |
| `worker.operation` | debug or warn | `computer_id`, `operation`, `outcome` | one Supervisor request ends |
| `worker.demand.wake` | debug | `computer_id`, `run_id`, `reason`, `outcome`, `wait_ms` | the first lazy Computer bind of a Run settles, including a hot channel that binds at `wait_ms = 0` |
| `worker.demand.queue_rejected` | info | `computer_id`, `run_id`, `reason`, `error_message` | a lazy Computer bind ends because the Hosted Worker queue refused the start |
| `worker.capacity.poll_failed` | debug | `error_message` | a Hosted Worker capacity poll failed and kept the previous pressure |
| `push.delivery` | debug | `endpoint_host`, `status`, `outcome`, and `retry_ms` during backoff | one push delivery ends or is skipped during its in-memory cooldown |
| `security.reject` | warn | `reason` | the Host/Origin guard refused a request |
| `security.rate_limited` | warn | `operation`, `ip` | sign-in attempts were limited |
| `security.login_failed` | warn | `ip` | a sign-in credential was wrong |
| `metrics.disabled` | warn | `reason` | `NEHA_METRICS_TOKEN` is too short or has whitespace |
| `store.fail` | error or warn | `operation`, `error_message`, and `run_id` when a run owns it | a record operation fails |
| `blob.fail` | warn | `operation`, `error_kind`, `backend_kind` | a File store operation fails; the correlated `http.failed` carries any HTTP 5xx |
| `catalog.refresh` | warn | `outcome`, `error_kind` | a background refresh fails |
| `run.fail` | error | `run_id`, `error_kind`, `duration_ms`, and `resumed` on a resumed run | a run cannot finish |
| `run.resume.failed` | warn | `run_id`, `error_message`, or `reason` when it is not resumable | a resume cannot be prepared |
| `run.recover.failed` | warn | `run_id`, `error_message` | a recovered run cannot be prepared |
| `computer.reject` | warn | `computer_id`, `version`, `sandbox`, `unsandboxed_allowed`, `reason` | a Computer handshake is refused |
| `computer.pairing.finish.failed` | warn | `computer_id`, `reason`, and `error_message` when identity fails | a pairing claim cannot be finished |
| `computer.pairing.release.failed` | error | `computer_id`, `error_message` | a pairing claim cannot be released |
| `computer.pairing.rollback.failed` | error | `computer_id`, `error_message` | a pairing token cannot be rolled back |
| `computer.pairing.reconcile.failed` | warn | `computer_id`, `reason` | a recorded Computer's claim vanished at start |
| `computer.connect.failed` | warn or error | `error_message`, `retry_ms`, and `reason`/`error_kind` when classified | a Local Computer loses its channel, or a Worker channel panic exits for the Supervisor |
| `computer.stop` | info or warn | `reason`, or `error_message` when the signal cannot be watched | the Computer process stops |
| `computer.ticket.cleanup.failed` | warn | `error_message` | a used pairing ticket cannot be removed |
| `computer.unsandboxed` | warn | `platform`, `reason` | a Windows build runs without an OS sandbox |
| `worker.disabled` | error or warn | `reason`, `error_kind` | the worker Supervisor cannot be built |
| `worker.fail` | warn | `computer_id`, `operation`, `error_message` | a worker operation fails |
| `worker.image.pull_failed` | warn | `computer_id`, `error_message` | a waiting viewer ends because the Worker image pull failed (already scrubbed by `scrub_error`) |
| `worker.ready.wake_failed` | warn | `computer_id`, `bot_id`, `error_message` | a Hosted Computer came online for a background Chat wake but the wake Run could not be recorded (already scrubbed by `scrub_error`) |
| `supervisor.start` | info | `mode`, `supervisor`, and `bridge` in Local mode | the Docker Supervisor serves |
| `supervisor.stop` | info | `mode`, `reason` | a stop signal arrives |
| `supervisor.start.failed` | error | `error_kind` | the Supervisor refuses its settings or cannot start |
| `supervisor.docker` | info | `mode`, `docker`, `api_version`, `client_api`, `engine_version` | the Docker daemon answered at startup |
| `supervisor.admission` | info | `mode`, `max_active` (0 means unlimited), `max_queue`, `max_active_source` (`configured`, `estimated`, or `unlimited`) | the Hosted Worker admission limits are effective |
| `supervisor.workers.reconcile_failed` | warn | `error_message` | the Docker Supervisor could not reconcile its active Worker set and kept the previous one |
| `supervisor.workers.reconcile_skipped` | debug | — | a Worker start or stop changed the active set while Docker was being listed, so that listing was not applied |
| `supervisor.space.registered` | info | — | a Local Space registers its bridge origin |
| `supervisor.epoch` | debug | `epoch` | the Space sends a fencing epoch |
| `supervisor.image.pull` | info | `image` | the Worker image is missing and a pull starts |
| `supervisor.image.pulled` | info | `image`, `image_id` | the pull made the image available |
| `supervisor.image.pulling` | debug | `image`, `elapsed_ms` | a pull for the image is already in flight |
| `supervisor.image.pull_failed` | warn | `image`, `reason` | a background pull failed (bounded classification; never the raw registry message) |
| `supervisor.worker.reset` | info | `computer_id`, `generation` | a Worker Workspace reset finished |
| `supervisor.space.workers.deleted` | info | `space_id`, `keep_data` | a Space-wide Worker cleanup finished |
| `supervisor.network.created` | info | `network`, `gateway` | the Linux Worker bridge network was created |
| `supervisor.network.removed` | info | `network` | the Supervisor removed the network it created |
| `supervisor.network.remove_failed` | warn | `network`, `error_message` | that network could not be removed |
| `supervisor.bridge.refused` | warn | `reason` | the bridge refused a route or a non-WebSocket upgrade |
| `supervisor.bridge.unreachable` | warn | `error_kind` | the bridge could not reach the Space |
| `supervisor.internal` | error | `error_message` | the Supervisor answered 500 |
| `supervisor.server.failed` | error | `error_message` | the control API stopped unexpectedly |
| `supervisor.bridge.failed` | error | `error_message` | the bridge stopped unexpectedly |
| `push.disabled` | warn | `reason`, `error_kind` | Web Push is off for this start |
| `push.disabled_batch` | warn | `reason`, `error_kind` | a notification batch is not sent because its projection read failed |
| `push.fail` | warn | `endpoint_host`, `error_kind`, `status`, and `hint` for `dns_non_public` | a push delivery fails |
| `run.stale` | warn | `run_id`, `bot_id`, and `budget_deadline` when recorded | the expiry cycle closes a Running Run whose pump is gone and whose last event is older than the inactivity threshold |

This page never lists an event the code does not emit; a capability adds its
events and fields here in the change that emits them.

## Correlation

Every HTTP response carries `x-request-id` and a W3C `traceparent`. A caller's
`x-request-id` is kept when it is 1-64 characters of `[A-Za-z0-9._-]`; any
other value is replaced. The `http.request` span takes its parent from an
inbound `traceparent`; the response repeats the current span context.
`traceparent` is lower-case hex and never carries content.

`route` is the router's template (`/api/chats/{chat}/files`) and `unmatched`
when no route matched; the raw path is client-controlled and never logged. An
unusual HTTP method becomes `OTHER`. Exactly one `http.failed` error is
recorded for a 5xx response, inside the request span, with the request id and
the failing component's `error_kind`.

`http.request` is the root of a server span tree. A WebSocket connection, one
command, a run, one Model call, one MCP call, and a worker operation are child
spans of the work that caused them. A run cross-process boundary carries
`traceparent` in the Computer action frame; an MCP HTTP call carries the same
value in the `traceparent` header and in JSON-RPC `params._meta.traceparent`;
an MCP stdio call carries the `_meta` field only. Only `traceparent` crosses a
boundary; a vendor `tracestate` is not forwarded. The receiver starts its span
with that parent, so one trace id spans the Space, its Computer, and the MCP
server. Events that belong to a span are emitted inside it, so their JSON lines
name the same trace and span id as the boundary.

Only boundary spans are created: one per request, connection, command, run,
Model call, action, worker operation, MCP call, or push delivery, never inside
a loop. Access `http.request` is debug; failures are one `http.failed` error
per 5xx response, with the span's ids attached by the JSON formatter.

## Diagnostics report

`GET /api/diagnostics` is an Admin-only read (`403` for anyone else) that
returns `application/json`. It is a support snapshot, not an event stream: the
fields are the build (`version`, `schema_version`, `protocol_version`, `os`,
`arch`), runtime (`uptime_seconds`, `address` as `loopback|public`, `storage`
as `local|s3`, `workers`, `catalog_refresh_hours`), counts of accounts, Bots,
Chats, Computers (online/offline), runs (queued/running/waiting), pending
approvals, the last ten runs (`run`, `bot`, `status`, `queued_seq`,
`started_seq`, `usage`), and `configuration` (`log`, `log_format`,
`metrics_enabled`). Message text, display names, paths, prompts, tool
arguments, credentials, and raw errors are never part of it. The report names
full identifiers so it can be correlated with the logs.

## Metrics

`GET /metrics` serves Prometheus text (`text/plain; version=0.0.4`), never
cached. Without `NEHA_METRICS_TOKEN` it answers 404. With a token it requires
`Authorization: Bearer <token>`; a missing or wrong value answers 401 and a
non-GET answers 405. A token shorter than 32 characters or containing
whitespace disables the endpoint and records `metrics.disabled` at start.

Instruments use OpenTelemetry counters, gauges, and histograms and the official
`opentelemetry-prometheus` exporter into one registry; a scrape renders the
registry directly, with no listener. Gauges that describe the moment
(`neha_runs_queued`, `neha_runs_running`, `neha_runs_waiting`,
`neha_ws_clients`, `neha_computers_connected`, `neha_record_seq`,
`neha_record_bytes`) are recorded at scrape time. The three Run gauges read
`runs` status counts; WebSocket and Computer gauges read the live runtime,
and the record gauges read the Store. The rest are recorded where the event
happens.

Labels are fixed enums: `route` (the matched template or `unmatched`),
`method` (or `OTHER`), `status_class`, `protocol`, `outcome`, `status`,
`operation`, `component`, `error_kind`, `code`, `kind`, and `tool`. The
`neha_tool_failures_total{tool,status}` counter uses only a fixed built-in tool
name, `mcp`, or `other`; `status` is `failed`, `timed_out`, or `unknown`. A run,
bot, account, computer, message, file, arbitrary MCP tool name, URL, or raw
error is never a label.

Histogram boundaries are fixed in code: HTTP, Model, run, and action/MCP
buckets (including `neha_mcp_call_duration_seconds{method,outcome}` with
bounded `method` values `initialize`, `tools/list`, `tools/call`,
`resources/read`, or `other`). Counter names end in `_total`, time uses
`_seconds`, and bytes use `_bytes`.

`GET /readyz` is public: 200 `{"status":"ready"}` before `Running::shutdown`
starts, then 503 `{"status":"shutting_down"}`. It reports whether the Space
accepts new work, not the health of a dependency.

## Panics

The panic hook replaces the default hook so the payload is never printed. It
records `diag.panic` with the source location and the thread name, then writes
one human line that names the location without copying the payload.
`NEHA_LOG_BACKTRACE=1` adds at most five frames as symbol names and source file
basenames with line numbers; the raw backtrace, absolute paths, frame addresses,
arguments, and memory contents are never printed. The legacy `RUST_BACKTRACE`
setting enables the same sanitized frames when `NEHA_LOG_BACKTRACE` is unset.
A thread-local guard stops the hook from recursing when formatting itself
panics.

## Startup report

A `neha serve` that fails before it serves writes one private report under
`<NEHA_HOME>/logs`:

- the directory is created with mode 0700 and the file with mode 0600 on Unix;
- the name is `startup-<unix-ms>-<pid>.log`;
- the body is JSON with the build, the schema and protocol version, the
  startup phase, `error_kind`, a typed `error` summary, and a warning that raw
  diagnostics may contain configuration or credential values;
- the summary names the failed step, never the original display text: a
  configuration or remote error can quote a value, a path, or a response;
- stderr carries the same `space.start.failed` event with the file path, or a
  `write_error` when the report cannot be written.

The command keeps the original error for its own exit message. That plain
message is product output, not a diagnostic line, and can name configuration
values; the JSON lines and the report are the allowlisted form.

`report_start_failure` in the CLI is the only writer. The user guide states
where to find the report.

## Privacy allowlist

A diagnostic field never carries:

- a message, reply, prompt, model output, tool argument or result, or file
  name or content;
- a display name, password, invitation secret, bearer token, cookie, header,
  provider key, or sealed secret;
- the content of an MCP stdio server's stderr; the Space records only the
  number of discarded bytes;
- an absolute path outside the diagnostic's own file, except the startup
  report path the user must find;
- a client IP address, outside the authentication and rate-limit events in
  the catalog above;
- an audit trail of sign-ins or approvals; the record is the User-visible
  history, and diagnostics are not a compliance audit.

## Tests

A test for a diagnostic asserts the parsed event name, level, and fields, not
the whole line. The default test set covers:

- an accepted and a refused `NEHA_LOG`, `NEHA_LOG_FORMAT`, and `NEHA_ENV`;
- the event names and fields the tests exercise;
- `scrub_error` against a credential, a quoted credential, a cookie, a URL
  with user information and a path, a line break, a control character, and an
  over-long message;
- `sanitize_value` against a line break and an over-long value;
- a real `neha serve` that prints `space.start` and, on Unix, `space.stop` after
  SIGTERM, including a stop sent as soon as the address appears;
- an authenticated CLI exchange at `trace` that writes no dependency record and
  never prints the saved bearer token;
- a refused start that leaves a private report;
- stderr that never contains a password or an invitation secret.

A test that starts a process is bounded and reuses one fixture where it can;
[Test architecture](testing.md#cost) states the gate's cost rule.
