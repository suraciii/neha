//! Process-wide telemetry hook for outbound MCP tracing and metrics.
//!
//! Keeping this seam here avoids linking OpenTelemetry or Prometheus into
//! `neha-mcp`, while allowing the hosting Space binary to inject W3C
//! `traceparent` context and count MCP tool outcomes.

use std::sync::OnceLock;

/// Callbacks installed by the enclosing runtime for outbound MCP calls.
pub trait Telemetry: Send + Sync + 'static {
    /// Injects outbound trace headers into an HTTP MCP request.
    fn inject_headers(&self, _headers: &mut reqwest::header::HeaderMap) {}

    /// Injects outbound trace context into JSON-RPC `params._meta`.
    fn inject_json_meta(&self, _params: &mut serde_json::Value) {}

    /// Records the outcome (`"ok"` or `"failed"`) of one MCP tool call.
    fn record_mcp_call(&self, _outcome: &'static str) {}

    /// Records the duration of one MCP JSON-RPC call with bounded labels.
    fn record_mcp_call_duration(
        &self,
        _method: &'static str,
        _outcome: &'static str,
        _seconds: f64,
    ) {
    }
}

static TELEMETRY: OnceLock<&'static dyn Telemetry> = OnceLock::new();

/// Installs the process-wide MCP telemetry hook. Later calls are ignored.
pub fn install_telemetry(hook: &'static dyn Telemetry) {
    let _ = TELEMETRY.set(hook);
}

/// Injects outbound trace headers when a hook is installed.
pub fn inject_headers(headers: &mut reqwest::header::HeaderMap) {
    if let Some(hook) = TELEMETRY.get() {
        hook.inject_headers(headers);
    }
}

/// Injects outbound JSON-RPC `_meta` trace context when a hook is installed.
pub fn inject_json_meta(params: &mut serde_json::Value) {
    if let Some(hook) = TELEMETRY.get() {
        hook.inject_json_meta(params);
    }
}

/// Records one MCP tool call outcome when a hook is installed.
pub fn record_mcp_call(outcome: &'static str) {
    if let Some(hook) = TELEMETRY.get() {
        hook.record_mcp_call(outcome);
    }
}

/// Records one MCP call duration when a hook is installed.
pub fn record_mcp_call_duration(method: &'static str, outcome: &'static str, seconds: f64) {
    if let Some(hook) = TELEMETRY.get() {
        hook.record_mcp_call_duration(method, outcome, seconds);
    }
}
