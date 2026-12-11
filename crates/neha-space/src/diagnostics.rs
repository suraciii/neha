//! Rules shared by every diagnostic signal.
//!
//! Errors are scrubbed by [`neha::diagnostics::scrub_error`], which the shared
//! kernel owns so the Computer daemon and the Worker can apply it without the
//! Space; a value a caller supplies may enter an event only through
//! [`sanitize_value`]. The rules keep credentials and content out of logs even
//! when an error message or header is hostile.
//!
//! `eng/diagnostics.md` states the field allowlist and the event catalog; this
//! module is the Space's part of the implementation: its trace context and the
//! user-value bound.

struct SpaceMcpTelemetry;

impl neha_mcp::telemetry::Telemetry for SpaceMcpTelemetry {
    fn inject_headers(&self, headers: &mut reqwest::header::HeaderMap) {
        inject_headers(headers);
    }

    fn inject_json_meta(&self, params: &mut serde_json::Value) {
        inject_json_meta(params);
    }

    fn record_mcp_call(&self, outcome: &'static str) {
        crate::metrics::install().mcp_call(outcome);
    }
}

/// Installs the Space's OpenTelemetry and Prometheus hooks into [`neha_mcp`].
pub fn install_mcp_telemetry() {
    static HOOK: SpaceMcpTelemetry = SpaceMcpTelemetry;
    neha_mcp::telemetry::install_telemetry(&HOOK);
}

/// Installs the W3C trace-context propagator.
///
/// It is a process-wide setting, so a library start and the binary's
/// diagnostics initialization both call it; the last call wins with the same
/// value.
pub fn install_propagator() {
    opentelemetry::global::set_text_map_propagator(
        opentelemetry_sdk::propagation::TraceContextPropagator::new(),
    );
    install_mcp_telemetry();
}

/// Returns a fresh request identifier.
#[must_use]
pub fn request_id() -> String {
    neha::id::Id::new().to_string()
}

/// Extracts the W3C trace context an inbound request carries.
#[must_use]
pub fn inbound_parent(headers: &axum::http::HeaderMap) -> opentelemetry::Context {
    use opentelemetry::propagation::Extractor;

    struct Headers<'a>(&'a axum::http::HeaderMap);
    impl Extractor for Headers<'_> {
        fn get(&self, key: &str) -> Option<&str> {
            self.0.get(key).and_then(|value| value.to_str().ok())
        }
        fn keys(&self) -> Vec<&str> {
            self.0.keys().map(axum::http::HeaderName::as_str).collect()
        }
    }

    opentelemetry::global::get_text_map_propagator(|propagator| {
        propagator.extract(&Headers(headers))
    })
}

/// Makes the current tracing span a child of `parent`.
pub fn set_parent(span: &tracing::Span, parent: opentelemetry::Context) {
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;
    let _ = span.set_parent(parent);
}

/// Injects the current span's W3C context into outbound headers.
pub fn inject_headers(headers: &mut reqwest::header::HeaderMap) {
    // Only the agreed field crosses the boundary: a vendor `tracestate` is
    // not forwarded.
    let Some(traceparent) = current_traceparent() else {
        return;
    };
    if let Ok(value) = reqwest::header::HeaderValue::from_str(&traceparent) {
        headers.insert(
            reqwest::header::HeaderName::from_static("traceparent"),
            value,
        );
    }
}

/// Adds the current W3C context to JSON-RPC `params._meta`.
pub fn inject_json_meta(params: &mut serde_json::Value) {
    let Some(traceparent) = current_traceparent() else {
        return;
    };
    let Some(object) = params.as_object_mut() else {
        return;
    };
    let meta = object
        .entry("_meta")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(meta) = meta.as_object_mut() {
        meta.insert("traceparent".to_owned(), serde_json::json!(traceparent));
    }
}

/// Returns the W3C `traceparent` an outbound frame carries, when the current
/// span has a valid trace.
#[must_use]
pub fn current_traceparent() -> Option<String> {
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    format_traceparent(tracing::Span::current().context().span().span_context())
}

/// Formats one span context as a W3C `traceparent` header value.
#[must_use]
pub fn traceparent(span: &tracing::Span) -> Option<String> {
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    format_traceparent(span.context().span().span_context())
}

/// Returns a W3C `traceparent` for a response even when no subscriber is
/// installed: the inbound trace id is kept, and otherwise a new trace starts.
#[must_use]
pub fn response_traceparent(span: &tracing::Span, inbound: &opentelemetry::Context) -> String {
    use opentelemetry::trace::TraceContextExt as _;
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;

    if let Some(traceparent) = format_traceparent(span.context().span().span_context()) {
        return traceparent;
    }
    let inbound = inbound.span().span_context().clone();
    if inbound.is_valid() {
        return format!(
            "00-{:032x}-{:016x}-{:02x}",
            inbound.trace_id(),
            new_span_id(),
            u8::from(inbound.trace_flags().is_sampled())
        );
    }
    format!(
        "00-{:032x}-{:016x}-01",
        rand::random::<u128>(),
        new_span_id()
    )
}

fn new_span_id() -> u64 {
    // A span id is eight bytes and must not be zero.
    loop {
        let id = rand::random::<u64>();
        if id != 0 {
            return id;
        }
    }
}

fn format_traceparent(context: &opentelemetry::trace::SpanContext) -> Option<String> {
    if !context.is_valid() {
        return None;
    }
    let trace = context.trace_id();
    let span = context.span_id();
    let flags = u8::from(context.trace_flags().is_sampled());
    Some(format!("00-{trace:032x}-{span:016x}-{flags:02x}"))
}

/// The longest value a user-controlled field may carry, in characters.
pub const MAX_FIELD_CHARS: usize = 256;

/// Makes a user-controlled value safe to put in an event field.
///
/// It removes control characters, collapses surrounding whitespace, and
/// bounds the length. A request identifier, host header, and similar value
/// stays readable while it cannot inject a line or an unbounded field.
#[must_use]
pub fn sanitize_value(value: &str) -> String {
    let mut sanitized = String::with_capacity(value.len());
    for character in value.chars() {
        if character.is_control() {
            sanitized.push(' ');
        } else {
            sanitized.push(character);
        }
    }

    let value = sanitized.trim();
    if value.chars().count() <= MAX_FIELD_CHARS {
        return value.to_owned();
    }
    let mut truncated = value.chars().take(MAX_FIELD_CHARS - 1).collect::<String>();
    truncated.push('…');
    truncated
}

/// Names the kind of storage a Space uses, for logs and support reports.
#[must_use]
pub fn storage_kind(storage: &crate::config::Storage) -> &'static str {
    match storage {
        crate::config::Storage::Local => "local",
        crate::config::Storage::S3(_) => "s3",
    }
}

#[cfg(test)]
mod tests {
    use super::sanitize_value;

    #[test]
    fn a_response_keeps_an_inbound_trace_or_starts_one() {
        super::install_propagator();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
                .parse()
                .unwrap(),
        );
        let inbound = super::inbound_parent(&headers);
        let echoed = super::response_traceparent(&tracing::Span::none(), &inbound);
        assert!(echoed.starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-"));
        assert_eq!(echoed.rsplit('-').next(), Some("01"));

        let root =
            super::response_traceparent(&tracing::Span::none(), &opentelemetry::Context::new());
        let parts: Vec<&str> = root.split('-').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[1].len(), 32);
        assert_eq!(parts[2].len(), 16);
    }

    #[test]
    fn a_user_value_is_trimmed_and_bounded() {
        assert_eq!(sanitize_value("  abc\n\ndef  "), "abc  def");
        let long = "b".repeat(400);
        assert_eq!(sanitize_value(&long).chars().count(), 256);
    }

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
