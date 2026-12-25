//! The Space's metrics endpoint.
//!
//! The instruments and exporter live in [`neha_telemetry::metrics`]; this
//! module keeps the Space's existing paths, installs the Space's MCP telemetry
//! bridge, and binds the schema version a scrape reports in `neha_build_info`.
//!
//! `NEHA_METRICS_TOKEN` disables the endpoint when unset and must name a
//! 32-character-or-longer value without whitespace when set; a malformed value
//! disables it and the start logs `metrics.disabled`.

pub use neha_telemetry::metrics::{
    Metrics, ToolFailureStatus, token, token_problem, uptime_seconds,
};
#[cfg(any(test, feature = "test-support"))]
pub use neha_telemetry::metrics::{
    disable_token_for_test, restore_token_for_test, set_token_for_test,
};
#[doc(hidden)]
pub use neha_telemetry::metrics::{observe_recorded_events, terminal_run_status};

struct SpaceMcpTelemetry;

impl neha_mcp::telemetry::Telemetry for SpaceMcpTelemetry {
    fn inject_headers(&self, headers: &mut reqwest::header::HeaderMap) {
        neha_telemetry::diagnostics::inject_headers(headers);
    }

    fn inject_json_meta(&self, params: &mut serde_json::Value) {
        neha_telemetry::diagnostics::inject_json_meta(params);
    }

    fn record_mcp_call(&self, outcome: &'static str) {
        neha_telemetry::metrics::install().mcp_call(outcome);
    }

    fn record_mcp_call_duration(&self, method: &'static str, outcome: &'static str, seconds: f64) {
        neha_telemetry::metrics::install().mcp_call_duration(method, outcome, seconds);
    }
}

/// Installs the Space's OpenTelemetry and Prometheus hooks into [`neha_mcp`].
pub fn install_mcp_telemetry() {
    static HOOK: SpaceMcpTelemetry = SpaceMcpTelemetry;
    neha_mcp::telemetry::install_telemetry(&HOOK);
}

/// Installs the meter provider on first use and returns the instruments.
pub fn install() -> &'static Metrics {
    install_mcp_telemetry();
    neha_telemetry::metrics::set_schema_version(|| {
        neha_record_sql::schema::build_schema_version().to_string()
    });
    neha_telemetry::metrics::install()
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_mcp_call_carries_one_traceparent_in_header_and_meta() {
        use opentelemetry::trace::TracerProvider as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        super::install_mcp_telemetry();
        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let tracer = provider.tracer("mcp-test");
        let subscriber =
            tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
        let _guard = tracing::subscriber::set_default(subscriber);

        let client = crate::mcp::McpClient::new(
            "http://127.0.0.1:1",
            Some("secret-token"),
            crate::config::SecurityPolicy::default(),
        )
        .unwrap();
        let span = tracing::info_span!("mcp.call");
        span.in_scope(|| {
            // The header and the JSON-RPC field are built from the same
            // current span, so a server sees one parent context.
            let headers = client.request_headers_for_test();
            let mut params = serde_json::json!({});
            neha_mcp::telemetry::inject_json_meta(&mut params);
            let header = headers
                .get("traceparent")
                .and_then(|value| value.to_str().ok())
                .expect("a traceparent header");
            let meta = params["_meta"]["traceparent"]
                .as_str()
                .expect("a traceparent in _meta");
            assert_eq!(header, meta, "one call has one parent context");
            assert!(header.starts_with("00-") && header.len() == 55);
        });
    }
}
