//! Wire limits, error shape, and handshake configuration for the DSH CUA
//! helper used by Local application control.

use serde_json::{Value, json};

/// The pinned DSH Computer Use helper version installed under
/// `<computer_home>/dsh-cua/<version>/`.
pub(crate) const VERSION: &str = "0.3.0-rc.3";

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
    /// The platform's pinned defaults, matching DSH rc.3's provider defaults.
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
                connect_timeout_ms: 600_000,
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

/// Parses one handshake `ready` frame, refusing a malformed or mismatched
/// identity.
pub(crate) fn parse_ready(
    value: &Value,
    expected_runtime_key: &str,
    expected_instance: Option<&str>,
) -> Result<ReadyFrame, NativeError> {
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
    if let Some(expected) = expected_instance
        && instance_id != expected
    {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the native pipe belongs to another helper instance",
        ));
    }
    let launcher_id = value
        .get("launcherId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let endpoint = value
        .get("endpoint")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if expected_instance.is_some() && (instance_id.is_empty() || endpoint.is_none()) {
        return Err(NativeError::fatal(
            "NATIVE_PROTOCOL",
            "the Windows helper readiness frame carries no endpoint or instance identity",
        ));
    }
    Ok(ReadyFrame {
        runtime_key: runtime_key.to_owned(),
        instance_id: instance_id.to_owned(),
        pid: value.get("pid").and_then(Value::as_u64),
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
