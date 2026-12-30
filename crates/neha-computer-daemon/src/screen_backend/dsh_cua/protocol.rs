//! Wire limits, error shape, and handshake configuration for the DSH CUA
//! helper used by Local application control.

use serde_json::{Value, json};

/// The pinned DSH Computer Use helper version installed under
/// `<computer_home>/dsh-cua/<version>/`.
pub(crate) const VERSION: &str = "0.4.0-alpha.1";

/// The largest request frame this client sends to the helper.
pub(crate) const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// The largest response frame this client accepts from the helper.
///
/// A screenshot is a PNG encoded as base64 inside one reply; the helper's own
/// default response limit is 32 MiB.
pub(crate) const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// The handshake frame bound both sides apply.
pub(crate) const MAX_HANDSHAKE_BYTES: usize = 8192;

/// The largest PNG a single-window screenshot may decode from.
pub(crate) const MAX_SCREENSHOT_PNG_BYTES: usize = 16 * 1024 * 1024;

/// The largest tree text an observation returns to the Model.
pub(crate) const MAX_OBSERVE_TEXT_BYTES: usize = 48 * 1024;

/// A helper refusal, or a transport/protocol failure that invalidates the
/// connection.
///
/// A helper refusal (`fatal == false`) leaves the connection usable: the
/// helper rejected that one request value and still owns the connection's
/// handles. A transport failure, timeout, or malformed frame (`fatal == true`)
/// means the connection and every handle it issued are gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeError {
    /// The stable machine-readable code, such as `STALE_SNAPSHOT` or
    /// `NATIVE_EOF`.
    pub code: String,
    /// The readable reason, without the code prefix.
    pub message: String,
    /// Whether this failure invalidates the connection.
    pub fatal: bool,
}

impl NativeError {
    /// A helper refusal that leaves the connection usable.
    #[must_use]
    pub fn refused(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            fatal: false,
        }
    }

    /// A transport, protocol, or timeout failure that invalidates the
    /// connection and all handles it issued.
    #[must_use]
    pub fn fatal(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            fatal: true,
        }
    }

    /// Returns the readable failure with its stable code prefix.
    #[must_use]
    pub fn to_message(&self) -> String {
        format!("{}: {}", self.code, self.message)
    }
}

impl std::fmt::Display for NativeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.to_message())
    }
}

impl std::error::Error for NativeError {}

/// One `inputGap` policy from the handshake configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GapPolicy {
    pub quiet_for_ms: u64,
    pub max_wait_ms: u64,
    pub events: &'static str,
}

impl GapPolicy {
    fn json(self) -> Value {
        json!({
            "quietForMs": self.quiet_for_ms,
            "maxWaitMs": self.max_wait_ms,
            "events": self.events,
        })
    }
}

/// The three `inputGap` policies the helper applies before input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputGap {
    /// The `show` policy; `None` serializes as `"off"`.
    pub show: Option<GapPolicy>,
    pub activate: GapPolicy,
    pub use_system_input: GapPolicy,
}

impl InputGap {
    /// macOS defaults: pause before background restoration, activation, and
    /// explicit system input while the User is typing.
    #[cfg(not(windows))]
    #[must_use]
    pub const fn macos() -> Self {
        Self {
            show: Some(GapPolicy {
                quiet_for_ms: 500,
                max_wait_ms: 2000,
                events: "keyboard",
            }),
            activate: GapPolicy {
                quiet_for_ms: 1000,
                max_wait_ms: 4000,
                events: "keyboard",
            },
            use_system_input: GapPolicy {
                quiet_for_ms: 500,
                max_wait_ms: 1000,
                events: "all",
            },
        }
    }

    /// Windows defaults: `show` is off; activation and explicit system input
    /// wait for the User's keyboard to pause.
    #[cfg(windows)]
    #[must_use]
    pub const fn windows() -> Self {
        Self {
            show: None,
            activate: GapPolicy {
                quiet_for_ms: 1000,
                max_wait_ms: 4000,
                events: "keyboard",
            },
            use_system_input: GapPolicy {
                quiet_for_ms: 500,
                max_wait_ms: 1000,
                events: "all",
            },
        }
    }

    fn json(self) -> Value {
        json!({
            "show": match self.show {
                Some(policy) => policy.json(),
                None => Value::String("off".to_owned()),
            },
            "activate": self.activate.json(),
            "useSystemInput": self.use_system_input.json(),
        })
    }
}

/// Which native helper semantics this connection uses.
///
/// The real platform picks this in [`ClientConfig::platform`]; a test may set
/// it explicitly to exercise Windows' window-scoped protocol on any host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Platform {
    MacOs,
    Windows,
}

/// Bounds and defaults carried in the helper handshake.
#[derive(Clone, Debug)]
pub(crate) struct ClientConfig {
    pub platform: Platform,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    pub ax_timeout_ms: u64,
    pub text_event_interval_ms: f64,
    pub max_click_hold_ms: u64,
    pub screenshot_timeout_ms: u64,
    pub timeout_ms: u64,
    pub grace_ms: u64,
    pub connect_timeout_ms: u64,
    pub recent_activity_window_ms: u64,
    pub input_gap: InputGap,
    /// Windows polls application readiness and clipboard release every
    /// `pollIntervalMs`; the field is sent only to a Windows helper.
    pub poll_interval_ms: u64,
    /// The Windows helper's per-read notification cap.
    pub max_diff_notifications: u32,
}

impl ClientConfig {
    /// The platform's pinned defaults, matching the pinned DSH provider defaults.
    #[must_use]
    pub const fn platform() -> Self {
        #[cfg(windows)]
        {
            Self {
                platform: Platform::Windows,
                max_request_bytes: MAX_REQUEST_BYTES,
                max_response_bytes: MAX_RESPONSE_BYTES,
                ax_timeout_ms: 60_000,
                text_event_interval_ms: 0.0,
                max_click_hold_ms: 5000,
                screenshot_timeout_ms: 60_000,
                timeout_ms: 60_000,
                grace_ms: 60_000,
                // Match the macOS connection budget. The old ten-minute
                // default left a dead connector spinning for minutes.
                connect_timeout_ms: 15_000,
                recent_activity_window_ms: 30_000,
                input_gap: InputGap::windows(),
                poll_interval_ms: 25,
                max_diff_notifications: 50,
            }
        }
        #[cfg(not(windows))]
        {
            Self {
                platform: Platform::MacOs,
                max_request_bytes: MAX_REQUEST_BYTES,
                max_response_bytes: MAX_RESPONSE_BYTES,
                ax_timeout_ms: 3_000,
                text_event_interval_ms: 0.25,
                max_click_hold_ms: 5000,
                screenshot_timeout_ms: 5_000,
                timeout_ms: 30_000,
                grace_ms: 3_000,
                connect_timeout_ms: 15_000,
                recent_activity_window_ms: 30_000,
                input_gap: InputGap::macos(),
                poll_interval_ms: 25,
                max_diff_notifications: 50,
            }
        }
    }

    /// The timeout that bounds one request of `method`.
    #[must_use]
    pub fn request_timeout_ms(&self, method: &str) -> u64 {
        if method == "screenshot" {
            self.timeout_ms.min(self.screenshot_timeout_ms)
        } else {
            self.timeout_ms
        }
    }

    /// The `config` object carried by this connection's `hello` frame.
    #[must_use]
    pub fn hello_config(&self) -> Value {
        let mut config = json!({
            "maxRequestBytes": self.max_request_bytes,
            "maxResponseBytes": self.max_response_bytes,
            "axTimeoutMs": self.ax_timeout_ms,
            "textEventIntervalMs": self.text_event_interval_ms,
            "maxClickHoldMs": self.max_click_hold_ms,
            "screenshotTimeoutMs": self.screenshot_timeout_ms,
            "timeoutMs": self.timeout_ms,
            "graceMs": self.grace_ms,
            "recentActivityWindowMs": self.recent_activity_window_ms,
            "inputGap": self.input_gap.json(),
        });
        if self.platform == Platform::Windows
            && let Some(object) = config.as_object_mut()
        {
            object.insert("pollIntervalMs".to_owned(), json!(self.poll_interval_ms));
            object.insert(
                "maxDiffNotifications".to_owned(),
                json!(self.max_diff_notifications),
            );
        }
        config
    }
}

/// The `ready` frame a helper returns after `hello`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReadyFrame {
    pub runtime_key: String,
    pub instance_id: String,
    pub pid: Option<u64>,
    pub endpoint: Option<String>,
    pub launcher_id: Option<String>,
}

fn ready_base(value: &Value, expected_runtime_key: &str) -> Result<(String, String), NativeError> {
    let protocol = value.get("protocol").and_then(Value::as_u64);
    let runtime_key = value
        .get("runtimeKey")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let instance_id = value
        .get("instanceId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if value.get("type").and_then(Value::as_str) != Some("ready")
        || protocol != Some(1)
        || runtime_key != expected_runtime_key
    {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the native helper returned an invalid or foreign handshake",
        ));
    }
    Ok((runtime_key.to_owned(), instance_id.to_owned()))
}

fn ready_tail(value: &Value) -> (Option<u64>, Option<String>, Option<String>) {
    let launcher_id = value
        .get("launcherId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let endpoint = value
        .get("endpoint")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    (
        value.get("pid").and_then(Value::as_u64),
        endpoint,
        launcher_id,
    )
}

/// Parses the `--serve` connector's stdout `ready` frame.
///
/// DSH `SharedRuntime.cs` echoes the caller's `--instance-id` as
/// `launcherId`, reports the shared service's own random `instanceId` and
/// names the named pipe in `endpoint`. The client must match `launcherId`
/// (never the service's random `instanceId`) and keep the returned
/// `instanceId` as the pipe handshake's expected service identity.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_launcher_ready(
    value: &Value,
    expected_runtime_key: &str,
    expected_launcher_id: &str,
) -> Result<ReadyFrame, NativeError> {
    let (runtime_key, instance_id) = ready_base(value, expected_runtime_key)?;
    let (pid, endpoint, launcher_id) = ready_tail(value);
    if launcher_id.as_deref() != Some(expected_launcher_id) {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the Windows helper readiness names another launcher",
        ));
    }
    if instance_id.is_empty() || endpoint.as_deref().is_none_or(str::is_empty) {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the Windows helper readiness frame carries no endpoint or instance identity",
        ));
    }
    Ok(ReadyFrame {
        runtime_key,
        instance_id,
        pid,
        endpoint,
        launcher_id,
    })
}

/// Parses the named-pipe / Unix-socket `hello` → `ready` frame.
///
/// DSH `NativeServer.cs` answers with `type`, `protocol`, `runtimeKey`,
/// `pid`, and `instanceId` only: the pipe `ready` carries no `endpoint`.
/// `expected_service_instance_id` is the service's random `instanceId` that
/// the launcher stdout frame already reported (Windows); `None` keeps the
/// Unix shared-service handshake, which identifies the service by
/// `runtimeKey`.
pub(crate) fn parse_connection_ready(
    value: &Value,
    expected_runtime_key: &str,
    expected_service_instance_id: Option<&str>,
) -> Result<ReadyFrame, NativeError> {
    let (runtime_key, instance_id) = ready_base(value, expected_runtime_key)?;
    if instance_id.is_empty() {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the native helper readiness frame carries no instance identity",
        ));
    }
    if let Some(expected) = expected_service_instance_id
        && instance_id != expected
    {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the native pipe belongs to another helper instance",
        ));
    }
    let (pid, endpoint, launcher_id) = ready_tail(value);
    Ok(ReadyFrame {
        runtime_key,
        instance_id,
        pid,
        endpoint,
        launcher_id,
    })
}

/// Turns a helper `{"type":"error","code","message"}` frame into an error, or
/// returns `None` when the object is another kind of frame.
pub(crate) fn handshake_refusal(value: &Value) -> Option<NativeError> {
    if value.get("type").and_then(Value::as_str) != Some("error") {
        return None;
    }
    Some(NativeError::refused(
        value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("NATIVE_STARTUP"),
        value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the native helper refused the handshake"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_launcher_ready_matches_launcher_id_and_keeps_the_service_instance() {
        // SharedRuntime.cs stdout frame: the server generates instanceId and
        // echoes the caller's --instance-id in launcherId.
        let value = json!({
            "type": "ready",
            "protocol": 1,
            "runtimeKey": "key",
            "pid": 42,
            "instanceId": "service-random-guid",
            "launcherId": "launcher-guid",
            "endpoint": "\\\\.\\pipe\\dsh-cua-scope-key",
        });
        let ready = parse_launcher_ready(&value, "key", "launcher-guid").unwrap();
        assert_eq!(ready.instance_id, "service-random-guid");
        assert_eq!(ready.launcher_id.as_deref(), Some("launcher-guid"));
        assert_eq!(
            ready.endpoint.as_deref(),
            Some("\\\\.\\pipe\\dsh-cua-scope-key")
        );
        assert_eq!(ready.pid, Some(42));
        // Matching the service's random instanceId as the launcher identity
        // is the old broken behavior: it must be refused.
        let error = parse_launcher_ready(&value, "key", "service-random-guid").unwrap_err();
        assert_eq!(error.code, "NATIVE_PROTOCOL");
        // A launcher frame without endpoint or instance identity is invalid.
        let mut missing = value.clone();
        missing.as_object_mut().unwrap().remove("endpoint");
        assert_eq!(
            parse_launcher_ready(&missing, "key", "launcher-guid")
                .unwrap_err()
                .code,
            "NATIVE_PROTOCOL"
        );
        let mut empty = value.clone();
        empty["instanceId"] = json!("");
        assert_eq!(
            parse_launcher_ready(&empty, "key", "launcher-guid")
                .unwrap_err()
                .code,
            "NATIVE_PROTOCOL"
        );
    }

    #[test]
    fn the_pipe_ready_matches_the_service_instance_and_requires_no_endpoint() {
        // NativeServer.cs hello -> ready frame has no endpoint field.
        let value = json!({
            "type": "ready",
            "protocol": 1,
            "runtimeKey": "key",
            "pid": 43,
            "instanceId": "service-random-guid",
        });
        let ready = parse_connection_ready(&value, "key", Some("service-random-guid")).unwrap();
        assert_eq!(ready.instance_id, "service-random-guid");
        assert_eq!(ready.endpoint, None);
        assert_eq!(ready.pid, Some(43));
        let error = parse_connection_ready(&value, "key", Some("another-guid")).unwrap_err();
        assert_eq!(error.code, "NATIVE_PROTOCOL");
        assert!(
            error.message.contains("another helper instance"),
            "{}",
            error.message
        );
        // macOS's shared service handshake has no expected instance, but
        // every ready frame still has to name a non-empty instance identity.
        let ready = parse_connection_ready(&value, "key", None).unwrap();
        assert_eq!(ready.instance_id, "service-random-guid");
        for bad in [
            json!({"type":"ready","protocol":1,"runtimeKey":"key","pid":43,"instanceId":"","launcherId":"launcher-guid"}),
            json!({"type":"ready","protocol":1,"runtimeKey":"key","pid":43,"launcherId":"launcher-guid","endpoint":"/tmp/sock"}),
        ] {
            let error = parse_connection_ready(&bad, "key", None).unwrap_err();
            assert_eq!(error.code, "NATIVE_PROTOCOL");
            assert!(
                error.message.contains("instance identity"),
                "{}",
                error.message
            );
        }
        // A foreign runtime key is refused.
        assert_eq!(
            parse_connection_ready(&value, "other-key", None)
                .unwrap_err()
                .code,
            "NATIVE_PROTOCOL"
        );
    }
}
