//! The process-wide metrics endpoint.
//!
//! Instruments are OpenTelemetry counters, gauges, and histograms collected by
//! `opentelemetry-prometheus` into one [`prometheus::Registry`]. The
//! instruments are process-wide: a Space process serves one Space, so the
//! registry a scrape reads is that Space's. Labels are fixed enums; an
//! identifier, a path, or an error string is never a label. The tool-failure
//! counter labels a caller-classified built-in tool name, `mcp` for an MCP
//! server tool, or `other`.
//!
//! `NEHA_METRICS_TOKEN` disables the endpoint when unset and must name a
//! 32-character-or-longer value without whitespace when set; a malformed value
//! disables it and the start logs `metrics.disabled`.
//!
//! The `schema_version` label of [`Metrics::scrape`] comes from the callback
//! registered with [`set_schema_version`]; a process that registers none
//! reports `unknown`.

use std::sync::OnceLock;
use std::time::Instant;

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Counter, Gauge, Histogram, MeterProvider as _};
use opentelemetry_sdk::metrics::SdkMeterProvider;
use prometheus::{Encoder as _, TextEncoder};

/// The HTTP histogram's fixed boundaries, in seconds.
const HTTP_BUCKETS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
/// The Model histogram's fixed boundaries, in seconds.
const MODEL_BUCKETS: &[f64] = &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0];
/// The run histogram's fixed boundaries, in seconds.
const RUN_BUCKETS: &[f64] = &[0.1, 0.5, 1.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 900.0];
/// The action/MCP histogram's fixed boundaries, in seconds.
const ACTION_BUCKETS: &[f64] = &[
    0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];
/// The Worker wake histogram's fixed boundaries, in seconds.
const WAKE_BUCKETS: &[f64] = &[
    0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
];
/// The Hosted Worker queue wait histogram's fixed boundaries, in seconds.
const QUEUE_WAIT_BUCKETS: &[f64] = &[0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0];

static METRICS: OnceLock<Metrics> = OnceLock::new();
static PROVIDER: OnceLock<SdkMeterProvider> = OnceLock::new();
static TOKEN: OnceLock<Option<String>> = OnceLock::new();
static TOKEN_PROBLEM: OnceLock<Option<&'static str>> = OnceLock::new();
static STARTED: OnceLock<std::time::Instant> = OnceLock::new();
static SCHEMA_VERSION: OnceLock<fn() -> String> = OnceLock::new();

/// Registers the callback that names the schema version in [`Metrics::scrape`].
///
/// The hosting application owns the schema, so it supplies this label; the
/// first registration wins and later calls are ignored.
pub fn set_schema_version(source: fn() -> String) {
    let _ = SCHEMA_VERSION.set(source);
}

/// Returns how long this process has been up, in seconds.
#[must_use]
pub fn uptime_seconds() -> u64 {
    STARTED
        .get()
        .map_or(0, |started| started.elapsed().as_secs())
}

/// The token the endpoint requires, when it is enabled.
pub fn token() -> Option<String> {
    TOKEN
        .get_or_init(|| {
            let value = std::env::var("NEHA_METRICS_TOKEN").ok()?;
            let problem = if value.len() < 32 {
                Some("short")
            } else if value.chars().any(char::is_whitespace) {
                Some("whitespace")
            } else {
                None
            };
            let _ = TOKEN_PROBLEM.set(problem);
            if problem.is_some() { None } else { Some(value) }
        })
        .clone()
}

/// Why a configured token disabled the endpoint, when it did.
pub fn token_problem() -> Option<&'static str> {
    let _ = token();
    TOKEN_PROBLEM.get().and_then(|problem| *problem)
}

/// Installs the meter provider on first use and returns the instruments.
pub fn install() -> &'static Metrics {
    METRICS.get_or_init(|| {
        let registry = prometheus::Registry::new();
        let exporter = opentelemetry_prometheus::exporter()
            .with_registry(registry.clone())
            .without_target_info()
            .scope_info_enabled(false)
            .without_counter_suffixes()
            .build()
            .expect("the Prometheus registry accepts the collector");
        let provider = SdkMeterProvider::builder().with_reader(exporter).build();
        let meter = provider.meter("neha");
        let _ = PROVIDER.set(provider);
        let _ = STARTED.set(std::time::Instant::now());

        Metrics {
            registry,
            http_requests: meter
                .u64_counter("neha_http_requests_total")
                .with_description("HTTP requests")
                .build(),
            http_duration: meter
                .f64_histogram("neha_http_request_duration_seconds")
                .with_description("HTTP request duration")
                .with_boundaries(HTTP_BUCKETS.to_vec())
                .build(),
            ws_clients: meter
                .u64_gauge("neha_ws_clients")
                .with_description("Connected WebSocket clients")
                .build(),
            ws_command_errors: meter
                .u64_counter("neha_ws_command_errors_total")
                .with_description("Refused WebSocket commands")
                .build(),
            ws_events_lagged: meter
                .u64_counter("neha_ws_events_lagged_total")
                .with_description("Event-stream lagged readers")
                .build(),
            computers_connected: meter
                .u64_gauge("neha_computers_connected")
                .with_description("Connected Computers")
                .build(),
            runs_queued: meter
                .u64_gauge("neha_runs_queued")
                .with_description("Queued runs")
                .build(),
            runs_running: meter
                .u64_gauge("neha_runs_running")
                .with_description("Running runs")
                .build(),
            runs_waiting: meter
                .u64_gauge("neha_runs_waiting")
                .with_description("Runs waiting for an answer")
                .build(),
            runs_finished: meter
                .u64_counter("neha_runs_finished_total")
                .with_description("Finished runs")
                .build(),
            run_duration: meter
                .f64_histogram("neha_run_duration_seconds")
                .with_description("Run duration")
                .with_boundaries(RUN_BUCKETS.to_vec())
                .build(),
            model_calls: meter
                .u64_counter("neha_model_calls_total")
                .with_description("Model calls")
                .build(),
            model_duration: meter
                .f64_histogram("neha_model_call_duration_seconds")
                .with_description("Model call duration")
                .with_boundaries(MODEL_BUCKETS.to_vec())
                .build(),
            model_retries: meter
                .u64_counter("neha_model_retries_total")
                .with_description("Model retries")
                .build(),
            model_failures: meter
                .u64_counter("neha_model_failures_total")
                .with_description("Failed Model calls")
                .build(),
            tokens: meter
                .u64_counter("neha_tokens_total")
                .with_description("Tokens reported by Providers")
                .build(),
            mcp_calls: meter
                .u64_counter("neha_mcp_calls_total")
                .with_description("MCP calls")
                .build(),
            mcp_call_duration: meter
                .f64_histogram("neha_mcp_call_duration_seconds")
                .with_description("MCP call duration")
                .with_boundaries(ACTION_BUCKETS.to_vec())
                .build(),
            mcp_discovery_failures: meter
                .u64_counter("neha_mcp_discovery_failures_total")
                .with_description("MCP discovery failures")
                .build(),
            workers_running: meter
                .u64_gauge("neha_workers_running")
                .with_description("Running workers")
                .build(),
            push_deliveries: meter
                .u64_counter("neha_push_deliveries_total")
                .with_description("Push deliveries")
                .build(),
            push_relay_active_streams: meter
                .u64_gauge("neha_push_relay_active_streams")
                .with_description("Open Push Relay SSE streams on this Host")
                .build(),
            push_relay_queued_messages: meter
                .u64_gauge("neha_push_relay_queued_messages")
                .with_description("Queued unexpired Push Relay ciphertexts")
                .build(),
            worker_operations: meter
                .u64_counter("neha_worker_operations_total")
                .with_description("Worker Supervisor operations")
                .build(),
            worker_wake_duration: meter
                .f64_histogram("neha_worker_wake_duration_seconds")
                .with_description("Worker wake duration")
                .with_boundaries(WAKE_BUCKETS.to_vec())
                .build(),
            worker_wake_failures: meter
                .u64_counter("neha_worker_wake_failures_total")
                .with_description("Failed Worker wakes")
                .build(),
            worker_provisions: meter
                .u64_counter("neha_worker_provision_total")
                .with_description("Worker provision requests")
                .build(),
            workspace_archive_bytes: meter
                .u64_counter("neha_workspace_archive_bytes_total")
                .with_description("Workspace archive bytes verified")
                .build(),
            store_errors: meter
                .u64_counter("neha_store_errors_total")
                .with_description("Record errors")
                .build(),
            blob_errors: meter
                .u64_counter("neha_blob_errors_total")
                .with_description("File store errors")
                .build(),
            catalog_refresh: meter
                .u64_counter("neha_catalog_refresh_total")
                .with_description("Catalog refreshes")
                .build(),
            internal_errors: meter
                .u64_counter("neha_internal_errors_total")
                .with_description("Internal errors")
                .build(),
            actions: meter
                .u64_counter("neha_actions_total")
                .with_description("Actions")
                .build(),
            action_duration: meter
                .f64_histogram("neha_action_duration_seconds")
                .with_description("Action duration")
                .with_boundaries(ACTION_BUCKETS.to_vec())
                .build(),
            tool_failures: meter
                .u64_counter("neha_tool_failures_total")
                .with_description("Failed Computer actions")
                .build(),
            build_info: meter
                .u64_gauge("neha_build_info")
                .with_description("Build identity")
                .build(),
            uptime: meter
                .u64_gauge("neha_uptime_seconds")
                .with_description("Process uptime")
                .build(),
            record_seq: meter
                .u64_gauge("neha_record_seq")
                .with_description("Last recorded sequence")
                .build(),
            record_bytes: meter
                .u64_gauge("neha_record_bytes")
                .with_description("Record database size")
                .build(),
            cluster_heartbeat_failures: meter
                .u64_counter("neha_cluster_heartbeat_failures_total")
                .with_description("Failed Cluster Pod heartbeats")
                .build(),
            cluster_watchdog_fences: meter
                .u64_counter("neha_cluster_watchdog_fences_total")
                .with_description("Watchdog self-fencing events")
                .build(),
            cluster_lease_acquires: meter
                .u64_counter("neha_cluster_lease_acquires_total")
                .with_description("Space lease acquisitions")
                .build(),
            cluster_lease_releases: meter
                .u64_counter("neha_cluster_lease_releases_total")
                .with_description("Space lease releases")
                .build(),
            cluster_lease_fences: meter
                .u64_counter("neha_cluster_lease_fences_total")
                .with_description("Space leases rejected by database fencing")
                .build(),
            supervisor_workers_active: meter
                .u64_gauge("neha_supervisor_workers_active")
                .with_description("Active Hosted Workers observed by the Supervisor")
                .build(),
            supervisor_workers_limit: meter
                .u64_gauge("neha_supervisor_workers_limit")
                .with_description("Configured Hosted Worker active limit; zero means unlimited")
                .build(),
            supervisor_queue_depth: meter
                .u64_gauge("neha_supervisor_queue_depth")
                .with_description("Hosted Workers waiting for a slot, by priority")
                .build(),
            supervisor_queue_wait: meter
                .f64_histogram("neha_supervisor_queue_wait_seconds")
                .with_description("Time a queued Hosted Worker waited for a slot")
                .with_boundaries(QUEUE_WAIT_BUCKETS.to_vec())
                .build(),
            supervisor_queue_rejections: meter
                .u64_counter("neha_supervisor_queue_rejections_total")
                .with_description("Hosted Worker starts refused by a full queue")
                .build(),
            worker_pressure_evictions: meter
                .u64_counter("neha_space_worker_pressure_evictions_total")
                .with_description("Hot-idle Hosted Workers stopped under capacity pressure")
                .build(),
        }
    })
}

/// One scrape's instruments.
pub struct Metrics {
    registry: prometheus::Registry,
    /// HTTP requests by route, method, and status class.
    pub http_requests: Counter<u64>,
    /// HTTP request duration.
    pub http_duration: Histogram<f64>,
    /// Connected WebSocket clients.
    pub ws_clients: Gauge<u64>,
    /// Commands refused with a protocol error code.
    pub ws_command_errors: Counter<u64>,
    /// Event readers that lagged behind the broadcast.
    pub ws_events_lagged: Counter<u64>,
    /// Connected Computers.
    pub computers_connected: Gauge<u64>,
    /// Runs waiting for their Bot.
    pub runs_queued: Gauge<u64>,
    /// Runs working.
    pub runs_running: Gauge<u64>,
    /// Runs waiting for an answer.
    pub runs_waiting: Gauge<u64>,
    /// Runs that ended, by persisted status.
    pub runs_finished: Counter<u64>,
    /// Run duration, by persisted status.
    pub run_duration: Histogram<f64>,
    /// Model calls, by protocol and outcome.
    pub model_calls: Counter<u64>,
    /// Model call duration, by protocol.
    pub model_duration: Histogram<f64>,
    /// Model retries.
    pub model_retries: Counter<u64>,
    /// Model failures.
    pub model_failures: Counter<u64>,
    /// Tokens, by kind.
    pub tokens: Counter<u64>,
    /// MCP calls, by outcome.
    pub mcp_calls: Counter<u64>,
    /// MCP call duration, by bounded method and outcome.
    pub mcp_call_duration: Histogram<f64>,
    /// MCP discovery failures, by transport.
    pub mcp_discovery_failures: Counter<u64>,
    /// Running worker containers.
    pub workers_running: Gauge<u64>,
    /// Push deliveries, by outcome.
    pub push_deliveries: Counter<u64>,
    /// Open Push Relay SSE streams on this Host.
    pub push_relay_active_streams: Gauge<u64>,
    /// Queued unexpired Push Relay ciphertexts.
    pub push_relay_queued_messages: Gauge<u64>,
    /// Supervisor operations, by operation and outcome.
    pub worker_operations: Counter<u64>,
    /// Worker wake duration, by hot, cold, or restore.
    pub worker_wake_duration: Histogram<f64>,
    /// Failed Worker wakes, by kind and bounded outcome.
    pub worker_wake_failures: Counter<u64>,
    /// Worker provisions, by outcome.
    pub worker_provisions: Counter<u64>,
    /// Verified Workspace archive bytes.
    pub workspace_archive_bytes: Counter<u64>,
    /// Record errors, by operation.
    pub store_errors: Counter<u64>,
    /// File store errors, by operation.
    pub blob_errors: Counter<u64>,
    /// Catalog refreshes, by outcome.
    pub catalog_refresh: Counter<u64>,
    /// Internal errors, by component.
    pub internal_errors: Counter<u64>,
    /// Actions, by outcome.
    pub actions: Counter<u64>,
    /// Action duration, by outcome.
    pub action_duration: Histogram<f64>,
    /// Failed Computer actions, by bounded tool name and status.
    pub tool_failures: Counter<u64>,
    /// Build identity.
    pub build_info: Gauge<u64>,
    /// Process uptime.
    pub uptime: Gauge<u64>,
    /// Last recorded sequence.
    pub record_seq: Gauge<u64>,
    /// Record database size.
    pub record_bytes: Gauge<u64>,
    /// Failed Pod heartbeats.
    pub cluster_heartbeat_failures: Counter<u64>,
    /// Watchdog self-fencing events.
    pub cluster_watchdog_fences: Counter<u64>,
    /// Space lease acquisitions.
    pub cluster_lease_acquires: Counter<u64>,
    /// Space lease releases.
    pub cluster_lease_releases: Counter<u64>,
    /// Lease writes rejected by fencing.
    pub cluster_lease_fences: Counter<u64>,
    /// Active Hosted Workers observed by the Supervisor.
    pub supervisor_workers_active: Gauge<u64>,
    /// The configured Hosted Worker active limit; zero means unlimited.
    pub supervisor_workers_limit: Gauge<u64>,
    /// Hosted Workers waiting for a slot, by priority.
    pub supervisor_queue_depth: Gauge<u64>,
    /// Time a queued Hosted Worker waited for a slot.
    pub supervisor_queue_wait: Histogram<f64>,
    /// Hosted Worker starts refused by a full queue.
    pub supervisor_queue_rejections: Counter<u64>,
    /// Hot-idle Hosted Workers stopped under capacity pressure.
    pub worker_pressure_evictions: Counter<u64>,
}

/// The only statuses the tool-failure counter accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolFailureStatus {
    Failed,
    TimedOut,
    Unknown,
}

impl ToolFailureStatus {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::TimedOut => "timed_out",
            Self::Unknown => "unknown",
        }
    }
}

impl Metrics {
    /// Records one HTTP request.
    pub fn http_request(&self, route: &str, method: &str, status: u16, seconds: f64) {
        let status = match status {
            100..=199 => "1xx",
            200..=299 => "2xx",
            300..=399 => "3xx",
            400..=499 => "4xx",
            500..=599 => "5xx",
            _ => "other",
        };
        let labels = [
            KeyValue::new("route", route.to_owned()),
            KeyValue::new("method", method.to_owned()),
            KeyValue::new("status_class", status),
        ];
        self.http_requests.add(1, &labels);
        self.http_duration.record(seconds, &labels[..2]);
    }

    /// Records one internal error.
    pub fn internal_error(&self, component: &str) {
        self.internal_errors
            .add(1, &[KeyValue::new("component", component.to_owned())]);
    }

    /// Records one refused command.
    pub fn ws_command_error(&self, code: &str) {
        self.ws_command_errors
            .add(1, &[KeyValue::new("code", code.to_owned())]);
    }

    /// Records one finished run.
    pub fn run_finished(&self, status: &str, seconds: f64) {
        let labels = [KeyValue::new("status", status.to_owned())];
        self.runs_finished.add(1, &labels);
        self.run_duration.record(seconds, &labels);
    }

    /// Records a finished run whose start this process did not observe.
    ///
    /// After a restart the start time is gone; inventing a zero would bias the
    /// duration histogram, so only the counter moves.
    pub fn run_finished_without_duration(&self, status: &str) {
        self.runs_finished
            .add(1, &[KeyValue::new("status", status.to_owned())]);
    }

    /// Records one Model call end.
    pub fn model_call(&self, protocol: &str, outcome: &str, seconds: f64) {
        let labels = [
            KeyValue::new("protocol", protocol.to_owned()),
            KeyValue::new("outcome", outcome.to_owned()),
        ];
        self.model_calls.add(1, &labels);
        self.model_duration
            .record(seconds, &[KeyValue::new("protocol", protocol.to_owned())]);
    }

    /// Records one Model retry.
    pub fn model_retry(&self, protocol: &str, error_kind: &str) {
        self.model_retries.add(
            1,
            &[
                KeyValue::new("protocol", protocol.to_owned()),
                KeyValue::new("error_kind", error_kind.to_owned()),
            ],
        );
    }

    /// Records one failed Model call.
    pub fn model_failure(&self, error_kind: &str) {
        self.model_failures
            .add(1, &[KeyValue::new("error_kind", error_kind.to_owned())]);
    }

    /// Records reported tokens in one kind.
    pub fn tokens(&self, kind: &str, count: u64) {
        self.tokens
            .add(count, &[KeyValue::new("kind", kind.to_owned())]);
    }

    /// Records one MCP call end.
    pub fn mcp_call(&self, outcome: &str) {
        self.mcp_calls
            .add(1, &[KeyValue::new("outcome", outcome.to_owned())]);
    }

    /// Records one MCP call duration with bounded method and outcome labels.
    pub fn mcp_call_duration(&self, method: &str, outcome: &str, seconds: f64) {
        let method = match method {
            "initialize" => "initialize",
            "tools/list" => "tools/list",
            "tools/call" => "tools/call",
            "resources/read" => "resources/read",
            _ => "other",
        };
        let outcome = if outcome == "ok" { "ok" } else { "failed" };
        self.mcp_call_duration.record(
            seconds,
            &[
                KeyValue::new("method", method),
                KeyValue::new("outcome", outcome),
            ],
        );
    }

    /// Records one MCP discovery failure.
    pub fn mcp_discovery_failure(&self, transport: &str) {
        self.mcp_discovery_failures
            .add(1, &[KeyValue::new("transport", transport.to_owned())]);
    }

    /// Records the number of open Push Relay SSE streams on this Host.
    pub fn push_relay_streams(&self, streams: u64) {
        self.push_relay_active_streams.record(streams, &[]);
    }

    /// Records the number of queued unexpired Push Relay ciphertexts.
    pub fn push_relay_queued(&self, messages: u64) {
        self.push_relay_queued_messages.record(messages, &[]);
    }

    /// Records one push delivery end.
    pub fn push_delivery(&self, outcome: &str) {
        self.push_deliveries
            .add(1, &[KeyValue::new("outcome", outcome.to_owned())]);
    }

    /// Records one worker Supervisor operation end.
    pub fn worker_operation(&self, operation: &str, outcome: &str) {
        self.worker_operations.add(
            1,
            &[
                KeyValue::new("operation", operation.to_owned()),
                KeyValue::new("outcome", outcome.to_owned()),
            ],
        );
    }

    /// Records one successful Worker wake with the kind of wait it took.
    pub fn worker_wake_ready(&self, kind: &str, seconds: f64) {
        let kind = wake_kind(kind);
        self.worker_wake_duration
            .record(seconds, &[KeyValue::new("kind", kind)]);
    }

    /// Records one failed Worker wake with a bounded failure label.
    pub fn worker_wake_failure(&self, kind: &str, reason: &str) {
        let kind = wake_kind(kind);
        let reason = wake_failure_reason(reason);
        self.worker_wake_failures.add(
            1,
            &[
                KeyValue::new("kind", kind),
                KeyValue::new("failure", reason),
            ],
        );
    }

    /// Records one Worker provision attempt outcome.
    pub fn worker_provision(&self, outcome: &str) {
        let outcome = provision_outcome(outcome);
        self.worker_provisions
            .add(1, &[KeyValue::new("outcome", outcome)]);
    }

    /// Records verified archive bytes of one completed Workspace archive.
    pub fn workspace_archive_bytes(&self, bytes: u64) {
        self.workspace_archive_bytes.add(bytes, &[]);
    }

    /// Records the Supervisor's live Hosted Worker capacity.
    pub fn supervisor_capacity(
        &self,
        active: usize,
        limit: Option<usize>,
        interactive: usize,
        unattended: usize,
    ) {
        self.supervisor_workers_active.record(active as u64, &[]);
        self.supervisor_workers_limit
            .record(limit.unwrap_or(0) as u64, &[]);
        self.supervisor_queue_depth.record(
            interactive as u64,
            &[KeyValue::new("priority", "interactive")],
        );
        self.supervisor_queue_depth.record(
            unattended as u64,
            &[KeyValue::new("priority", "unattended")],
        );
    }

    /// Records one Hosted Worker's wait for a slot.
    pub fn supervisor_queue_wait(&self, seconds: f64) {
        self.supervisor_queue_wait.record(seconds, &[]);
    }

    /// Records one Hosted Worker start refused by a full queue.
    pub fn supervisor_queue_rejection(&self) {
        self.supervisor_queue_rejections.add(1, &[]);
    }

    /// Records one hot-idle Hosted Worker stopped under capacity pressure.
    pub fn worker_pressure_eviction(&self) {
        self.worker_pressure_evictions.add(1, &[]);
    }

    /// Records one record error.
    pub fn store_error(&self, operation: &str) {
        self.store_errors
            .add(1, &[KeyValue::new("operation", operation.to_owned())]);
    }

    /// Records one File store error.
    pub fn blob_error(&self, operation: &str) {
        self.blob_errors
            .add(1, &[KeyValue::new("operation", operation.to_owned())]);
    }

    /// Records one catalog refresh end.
    pub fn catalog_refresh(&self, outcome: &str) {
        self.catalog_refresh
            .add(1, &[KeyValue::new("outcome", outcome.to_owned())]);
    }

    /// Records one action end.
    pub fn action(&self, outcome: &str, seconds: f64) {
        let labels = [KeyValue::new("outcome", outcome.to_owned())];
        self.actions.add(1, &labels);
        self.action_duration.record(seconds, &labels);
    }

    /// Records one failed action without making an MCP server's user-controlled
    /// tool name a label.
    ///
    /// `builtin` is the caller's classification of `tool` as a built-in tool
    /// name; only a built-in name becomes the `tool` label.
    pub fn tool_failure(&self, tool: &str, builtin: bool, mcp: bool, status: ToolFailureStatus) {
        let tool = if builtin {
            tool
        } else if mcp {
            "mcp"
        } else {
            "other"
        };
        self.tool_failures.add(
            1,
            &[
                KeyValue::new("tool", tool.to_owned()),
                KeyValue::new("status", status.as_str().to_owned()),
            ],
        );
    }

    /// Records one lagged event reader.
    pub fn ws_events_lagged(&self) {
        self.ws_events_lagged.add(1, &[]);
    }

    /// Records one failed Pod heartbeat.
    pub fn cluster_heartbeat_failed(&self) {
        self.cluster_heartbeat_failures.add(1, &[]);
    }

    /// Records one Watchdog self-fence.
    pub fn cluster_watchdog_fenced(&self) {
        self.cluster_watchdog_fences.add(1, &[]);
    }

    /// Records one Space lease acquisition.
    pub fn cluster_lease_acquired(&self) {
        self.cluster_lease_acquires.add(1, &[]);
    }

    /// Records one Space lease release.
    pub fn cluster_lease_released(&self) {
        self.cluster_lease_releases.add(1, &[]);
    }

    /// Records one write rejected by the current fencing token.
    pub fn cluster_lease_fenced(&self) {
        self.cluster_lease_fences.add(1, &[]);
    }

    /// Records the build identity and uptime for one scrape.
    pub fn scrape(&self) {
        let schema_version = SCHEMA_VERSION
            .get()
            .map_or_else(|| "unknown".to_owned(), |source| source());
        self.build_info.record(
            1,
            &[
                KeyValue::new("version", env!("CARGO_PKG_VERSION")),
                KeyValue::new("schema_version", schema_version),
                KeyValue::new(
                    "protocol_version",
                    neha::surface::PROTOCOL_VERSION.to_string(),
                ),
            ],
        );
        if let Some(started) = STARTED.get() {
            self.uptime.record(started.elapsed().as_secs(), &[]);
        }
    }

    /// Renders the current registry as Prometheus text.
    pub fn render(&self) -> Result<Vec<u8>, prometheus::Error> {
        let families = self.registry.gather();
        let mut body = Vec::new();
        TextEncoder::new().encode(&families, &mut body)?;
        Ok(body)
    }
}

/// Maximum in-flight runs tracked for duration metrics before evicting the
/// oldest entries (protects against passivated, crashed, or cross-Pod runs).
const MAX_TRACKED_RUN_STARTS: usize = 16_384;

/// Maximum age of an observed `RunStarted` timestamp before pruning.
const RUN_START_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

struct RunStarts {
    entries: std::collections::HashMap<neha::id::Id, Instant>,
    max_entries: usize,
    ttl: std::time::Duration,
}

impl RunStarts {
    fn new(max_entries: usize, ttl: std::time::Duration) -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            max_entries: max_entries.max(1),
            ttl,
        }
    }

    fn record_start(&mut self, run: neha::id::Id, now: Instant) {
        if self.entries.len() >= self.max_entries && !self.entries.contains_key(&run) {
            self.prune_stale(now);
            if self.entries.len() >= self.max_entries {
                self.evict_oldest();
            }
        }
        self.entries.insert(run, now);
    }

    fn take_start(&mut self, run: neha::id::Id) -> Option<Instant> {
        self.entries.remove(&run)
    }

    fn prune_stale(&mut self, now: Instant) {
        let ttl = self.ttl;
        self.entries
            .retain(|_, started| now.saturating_duration_since(*started) < ttl);
    }

    fn evict_oldest(&mut self) {
        let target_evict = (self.max_entries / 8).max(1);
        let overflow = self
            .entries
            .len()
            .saturating_sub(self.max_entries.saturating_sub(target_evict));
        if overflow == 0 {
            return;
        }
        let mut by_age: Vec<(neha::id::Id, Instant)> =
            self.entries.iter().map(|(&id, &at)| (id, at)).collect();
        by_age.sort_unstable_by_key(|&(_, at)| at);
        for (id, _) in by_age.into_iter().take(overflow) {
            self.entries.remove(&id);
        }
    }
}

/// Records run-duration and completion metrics as events commit.
///
/// The start time comes from the observed `RunStarted`, so a run that waited
/// for an approval keeps the whole duration.
#[doc(hidden)]
pub fn observe_recorded_events(events: &[neha::record::Event]) {
    use std::sync::Mutex;

    static STARTS: OnceLock<Mutex<RunStarts>> = OnceLock::new();
    let starts =
        STARTS.get_or_init(|| Mutex::new(RunStarts::new(MAX_TRACKED_RUN_STARTS, RUN_START_TTL)));

    for event in events {
        let Some(run) = event
            .data
            .get("run")
            .and_then(|run| serde_json::from_value::<neha::id::Id>(run.clone()).ok())
        else {
            continue;
        };
        match event.kind {
            neha::record::EventKind::RunStarted => {
                starts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_start(run, Instant::now());
            }
            neha::record::EventKind::RunFinished => {
                let status = event.data.get("status").and_then(|status| {
                    serde_json::from_value::<neha::record::RunStatus>(status.clone()).ok()
                });
                let Some(status) = status.and_then(terminal_run_status) else {
                    continue;
                };
                let started = starts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take_start(run);
                match started {
                    Some(started) => {
                        install().run_finished(status, started.elapsed().as_secs_f64())
                    }
                    None => install().run_finished_without_duration(status),
                }
            }
            _ => {}
        }
    }
}

/// The metric label for a persisted terminal run status.
///
/// A queued, running, or waiting run is not finished: counting it here would
/// count a run twice after it resumes and skew the failure rate.
#[doc(hidden)]
pub fn terminal_run_status(status: neha::record::RunStatus) -> Option<&'static str> {
    if !status.is_terminal() {
        return None;
    }
    match status {
        neha::record::RunStatus::Succeeded => Some("succeeded"),
        neha::record::RunStatus::Failed => Some("failed"),
        neha::record::RunStatus::Cancelled => Some("cancelled"),
        _ => None,
    }
}

/// The bounded label for one Worker wake kind.
fn wake_kind(kind: &str) -> &'static str {
    match kind {
        "hot" => "hot",
        "restore" => "restore",
        _ => "cold",
    }
}

/// The bounded label for one Worker wake failure.
fn wake_failure_reason(reason: &str) -> &'static str {
    match reason {
        "timeout" => "timeout",
        "start_failed" => "start_failed",
        "pull_failed" => "pull_failed",
        "billing_refused" => "billing_refused",
        "cancelled" => "cancelled",
        "draining" => "draining",
        "pod_draining" => "pod_draining",
        "stopped" => "stopped",
        "no_worker" => "no_worker",
        "queue_rejected" => "queue_rejected",
        "queue_timeout" => "queue_timeout",
        _ => "other",
    }
}

/// The bounded label for one Worker provision outcome.
fn provision_outcome(outcome: &str) -> &'static str {
    match outcome {
        "ok" => "ok",
        "failed" => "failed",
        "pulling" => "pulling",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolFailureStatus, install, set_schema_version};

    #[test]
    fn worker_and_archive_metrics_render_with_bounded_labels() {
        let metrics = install();
        metrics.worker_operation("archive", "ok");
        metrics.worker_wake_ready("hot", 0.01);
        metrics.worker_wake_ready("cold", 3.5);
        metrics.worker_wake_ready("restore", 42.0);
        metrics.worker_wake_failure("restore", "timeout");
        metrics.worker_wake_failure("cold", "user-controlled-reason");
        metrics.worker_provision("ok");
        metrics.worker_provision("failed");
        metrics.workspace_archive_bytes(4096);
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        for expected in [
            "neha_worker_wake_duration_seconds",
            "neha_worker_wake_failures_total{failure=\"timeout\",kind=\"restore\"}",
            "neha_worker_wake_failures_total{failure=\"other\",kind=\"cold\"}",
            "neha_worker_provision_total{outcome=\"ok\"}",
            "neha_workspace_archive_bytes_total",
            "neha_worker_operations_total{operation=\"archive\",outcome=\"ok\"}",
        ] {
            assert!(output.contains(expected), "missing {expected} in {output}");
        }
        assert!(!output.contains("user-controlled-reason"));
    }

    #[test]
    fn tool_failures_render_with_bounded_labels() {
        let metrics = install();
        metrics.tool_failure("shell", true, false, ToolFailureStatus::Failed);
        metrics.tool_failure(
            "server-chosen-name",
            false,
            true,
            ToolFailureStatus::Unknown,
        );
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        assert!(
            output.contains("neha_tool_failures_total{status=\"failed\",tool=\"shell\"}"),
            "{output}"
        );
        assert!(
            output.contains("neha_tool_failures_total{status=\"unknown\",tool=\"mcp\"}"),
            "{output}"
        );
        assert!(!output.contains("server-chosen-name"));
        assert!(!output.contains("reason="));
    }

    #[test]
    fn mcp_call_duration_renders_with_bounded_labels() {
        let metrics = install();
        metrics.mcp_call_duration("tools/call", "ok", 0.12);
        metrics.mcp_call_duration("untrusted/custom_method", "weird", 0.34);
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        assert!(
            output.contains(
                "neha_mcp_call_duration_seconds_count{method=\"tools/call\",outcome=\"ok\"}"
            ),
            "{output}"
        );
        assert!(
            output.contains(
                "neha_mcp_call_duration_seconds_count{method=\"other\",outcome=\"failed\"}"
            ),
            "{output}"
        );
        assert!(!output.contains("untrusted/custom_method"));
    }

    #[test]
    fn supervisor_capacity_and_pressure_metrics_render() {
        let metrics = install();
        metrics.supervisor_capacity(3, Some(4), 1, 2);
        metrics.supervisor_queue_wait(12.5);
        metrics.supervisor_queue_rejection();
        metrics.worker_pressure_eviction();
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        for expected in [
            "neha_supervisor_workers_active 3",
            "neha_supervisor_workers_limit 4",
            "neha_supervisor_queue_depth{priority=\"interactive\"} 1",
            "neha_supervisor_queue_depth{priority=\"unattended\"} 2",
            "neha_supervisor_queue_wait_seconds",
            "neha_supervisor_queue_rejections_total",
            "neha_space_worker_pressure_evictions_total",
        ] {
            assert!(output.contains(expected), "missing {expected} in {output}");
        }
    }

    #[test]
    fn push_relay_stream_and_queue_metrics_render() {
        let metrics = install();
        metrics.push_relay_streams(3);
        metrics.push_relay_queued(17);
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        assert!(
            output.contains("neha_push_relay_active_streams 3"),
            "{output}"
        );
        assert!(
            output.contains("neha_push_relay_queued_messages 17"),
            "{output}"
        );
    }

    #[test]
    fn a_scrape_names_the_schema_version_from_the_registered_source() {
        set_schema_version(|| "test-schema".to_owned());
        let metrics = install();
        metrics.scrape();
        let output = String::from_utf8(metrics.render().expect("the metrics registry")).unwrap();
        assert!(
            output.contains("schema_version=\"test-schema\""),
            "{output}"
        );
    }

    #[test]
    fn run_start_tracker_evicts_stale_and_overflow_entries_and_recovers_from_poison() {
        use std::sync::Mutex;
        use std::time::{Duration, Instant};

        let base = Instant::now();
        let ttl = Duration::from_secs(60);
        let mut tracker = super::RunStarts::new(4, ttl);

        // Stale entries past TTL are pruned before fresh entries when capacity is hit.
        let stale_a = neha::id::Id::new();
        let stale_b = neha::id::Id::new();
        let fresh_a = neha::id::Id::new();
        let fresh_b = neha::id::Id::new();
        let trigger = neha::id::Id::new();

        tracker.record_start(stale_a, base);
        tracker.record_start(stale_b, base + Duration::from_secs(10));
        tracker.record_start(fresh_a, base + Duration::from_secs(40));
        tracker.record_start(fresh_b, base + Duration::from_secs(50));
        tracker.record_start(trigger, base + Duration::from_secs(75));

        assert!(tracker.take_start(stale_a).is_none());
        assert!(tracker.take_start(stale_b).is_none());
        assert!(tracker.take_start(fresh_a).is_some());
        assert!(tracker.take_start(fresh_b).is_some());
        assert!(tracker.take_start(trigger).is_some());

        // Overflow with all-fresh entries bounds size and evicts the oldest first.
        let mut bounded = super::RunStarts::new(3, ttl);
        let ids: Vec<neha::id::Id> = (0..5).map(|_| neha::id::Id::new()).collect();
        for (i, &id) in ids.iter().enumerate() {
            bounded.record_start(id, base + Duration::from_secs(i as u64));
            assert!(bounded.entries.len() <= 3);
        }
        assert!(bounded.take_start(ids[0]).is_none());
        assert!(bounded.take_start(ids[1]).is_none());
        assert!(bounded.take_start(ids[4]).is_some());

        // Poisoned mutex recovers cleanly without panicking.
        let mutex = Mutex::new(super::RunStarts::new(4, ttl));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = mutex.lock().unwrap();
            guard.record_start(ids[0], base);
            panic!("simulated panic while holding run start map");
        }));
        assert!(mutex.is_poisoned());
        let recovered = mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_start(ids[0]);
        assert_eq!(recovered, Some(base));
    }
}
