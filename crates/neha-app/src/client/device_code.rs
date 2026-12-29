//! Device-login and remote-pairing protocols and their shared time budget.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha_host_api::endpoints as host_api;
use neha_space_api::endpoints as space_api;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{SPACE_UNREACHABLE, accepted_pairing, text_field};
use crate::host::HostAccount;

/// One approval code's deadline and retry schedule.
///
/// The two approval flows have different questions and warnings, but they
/// give every request and sleep the same lifetime: one request may take at
/// most thirty seconds, a pending answer waits the server's interval, and a
/// transient failure backs off from one second to thirty. The caller keeps
/// the answer that ends its own flow.
pub(crate) struct PollBudget {
    deadline: Instant,
    interval: Duration,
    retry: Duration,
}

impl PollBudget {
    /// Starts a budget, or returns `None` when the lifetime cannot be represented.
    pub(crate) fn new(expires_in: u64, interval: u64) -> Option<Self> {
        let deadline = Instant::now().checked_add(Duration::from_secs(expires_in))?;
        Some(Self {
            deadline,
            interval: Duration::from_secs(interval),
            retry: Duration::from_secs(1),
        })
    }

    /// How long a pending answer asks the caller to wait.
    pub(crate) fn interval(&self) -> Duration {
        self.interval
    }

    /// How much of the code's lifetime is still left.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// The next request's timeout, or `None` once the code has expired.
    pub(crate) fn request_timeout(&self) -> Option<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        (!remaining.is_zero()).then_some(remaining.min(Duration::from_secs(30)))
    }

    /// The wait after a failed request, and the backoff for the next failure.
    pub(crate) fn retry_delay(&mut self) -> Duration {
        let wait = self.retry;
        self.retry = (self.retry * 2).min(Duration::from_secs(30));
        wait
    }

    /// A sleep clipped to the lifetime, or `None` when no time remains.
    pub(crate) fn pause(&self, wait: Duration) -> Option<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        (!remaining.is_zero()).then_some(wait.min(remaining))
    }
}

/// The device login a Space gives a CLI without a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedDeviceLogin {
    /// The device identifier the CLI polls with.
    pub device: String,
    /// The code a signed-in User enters.
    pub code: String,
    /// How long the code stays valid.
    pub expires_in: u64,
    /// How often the CLI should poll.
    pub interval: u64,
    /// The Control Plane page where a signed-in User approves the terminal.
    pub verification_url: String,
}

/// What a device-login poll answers.
#[derive(Clone, Debug)]
pub enum DeviceLoginPoll {
    /// No User approved the CLI yet.
    Pending,
    /// A User approved the CLI; its own token is now a session.
    Approved {
        /// The account that approved the terminal.
        account: HostAccount,
    },
    /// The Space no longer knows the login: it expired or was replaced.
    Gone,
    /// A User declined it, so waiting any longer answers nothing.
    Denied,
}

/// A pairing a Space started for a machine that printed a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartedPairing {
    /// The identifier the machine polls with.
    pub device: String,
    /// The code a signed-in User enters.
    pub code: String,
    /// How long the Space keeps the code alive.
    pub expires_in: u64,
    /// How often the machine should poll, in seconds.
    pub interval: u64,
}

/// What a machine learns when it polls a remote pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingPoll {
    /// No User has approved the machine yet.
    Pending,
    /// A User approved the machine and the Space recorded its Computer.
    Approved {
        /// The Computer the machine now controls.
        computer: String,
    },
    /// The Space no longer knows this pairing: it expired or was replaced.
    Gone,
}

/// The HTTP client for a Space reached over the network.
///
/// The start and poll bodies carry secrets; a redirect would hand them to
/// whatever origin the answer names. The system's certificate store is the
/// only trust anchor, so a self-signed Space is refused.
fn remote_pairing_client(space_url: &str) -> Result<reqwest::Client> {
    crate::direct::with_gate_cookie(super::no_redirect_http_builder(space_url), space_url)
        .build()
        .context("cannot build the pairing HTTP client")
}

/// Whether a pairing exchange may use the environment's proxy.
///
/// A loopback Space is on this machine; the start and poll bodies carry the
/// machine's new token and its poll secret, as do the one-time pairing token
/// exchanges, so a system proxy must not see them. A Space reached over the
/// network keeps the environment's policy.
fn pairing_uses_proxy(space_url: &str) -> bool {
    !crate::computer::is_loopback_space_url(space_url)
}

/// The HTTP client for a pairing exchange that carries secrets.
pub(super) fn pairing_client(space_url: &str) -> Result<reqwest::Client> {
    let builder =
        crate::direct::with_gate_cookie(super::no_redirect_http_builder(space_url), space_url);
    let builder = if pairing_uses_proxy(space_url) {
        builder
    } else {
        builder.no_proxy()
    };

    builder
        .build()
        .context("cannot build the pairing HTTP client")
}

/// Starts a remote pairing and returns the code to show the User.
pub async fn start_pairing(
    space_url: &str,
    machine: &str,
    workspace: &str,
    token: &str,
    poll_secret: &str,
) -> Result<StartedPairing> {
    let response = pairing_client(space_url)?
        .post(format!(
            "{}{}",
            space_url.trim_end_matches('/'),
            space_api::COMPUTERS_PAIR
        ))
        .json(&serde_json::json!({
            "machine": machine,
            "workspace": workspace,
            "token": token,
            "poll_secret": poll_secret,
        }))
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    let body: Value = accepted_pairing(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    // A Space is not trusted to send a device id, a short code, or timing
    // values the machine then prints and waits on; each field has the shape
    // this Space issues, or the answer is refused.
    let expires_in = body["expires_in"].as_u64().unwrap_or(900).clamp(1, 3600);
    let interval = body["interval"].as_u64().unwrap_or(2).clamp(1, 60);

    Ok(StartedPairing {
        device: pairing_device(&text_field(&body, "device")?)?,
        code: pairing_code(&text_field(&body, "code")?)?,
        expires_in,
        interval,
    })
}

/// Polls one remote pairing. A 404 means the Space forgot the pairing.
pub async fn poll_pairing(space_url: &str, device: &str, poll_secret: &str) -> Result<PairingPoll> {
    let response = pairing_client(space_url)?
        .post(format!(
            "{}{}",
            space_url.trim_end_matches('/'),
            space_api::computers_pair_by_device(device)
        ))
        .json(&serde_json::json!({"secret": poll_secret}))
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(PairingPoll::Gone);
    }
    let body: Value = accepted_pairing(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    match body["state"].as_str() {
        Some("pending") => Ok(PairingPoll::Pending),
        Some("approved") => Ok(PairingPoll::Approved {
            computer: pairing_computer(&text_field(&body, "computer")?)?,
        }),
        Some(_) | None => bail!("the Space answered a pairing poll in an unknown state"),
    }
}

/// Starts a CLI device login and returns the code to show the User.
pub async fn start_device_login(
    space_url: &str,
    client: &str,
    token: &str,
    poll_secret: &str,
) -> Result<StartedDeviceLogin> {
    let response = remote_pairing_client(space_url)?
        .post(format!(
            "{}{}",
            space_url.trim_end_matches('/'),
            host_api::DEVICES_LOGIN
        ))
        .json(&serde_json::json!({
            "client": client,
            "token_hash": secret_hash(token),
            "poll_hash": secret_hash(poll_secret),
        }))
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    let body: Value = accepted_pairing(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    let expires_in = body["expires_in"].as_u64().unwrap_or(900).clamp(1, 3600);
    let interval = body["interval"].as_u64().unwrap_or(2).clamp(1, 60);

    Ok(StartedDeviceLogin {
        device: pairing_device(&text_field(&body, "device")?)?,
        code: pairing_code(&text_field(&body, "code")?)?,
        verification_url: text_field(&body, "verification_url")?,
        expires_in,
        interval,
    })
}

/// Polls one CLI device login. A 404 means the login expired or was replaced.
pub async fn poll_device_login(
    space_url: &str,
    device: &str,
    poll_secret: &str,
) -> Result<DeviceLoginPoll> {
    let response = remote_pairing_client(space_url)?
        .post(format!(
            "{}{}",
            space_url.trim_end_matches('/'),
            host_api::devices_login_by_device(device)
        ))
        .json(&serde_json::json!({"secret": poll_secret}))
        .send()
        .await
        .context(SPACE_UNREACHABLE)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(DeviceLoginPoll::Gone);
    }
    let body: Value = accepted_pairing(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    match body["state"].as_str() {
        Some("pending") => Ok(DeviceLoginPoll::Pending),
        Some("denied") => Ok(DeviceLoginPoll::Denied),
        Some("approved") => Ok(DeviceLoginPoll::Approved {
            account: serde_json::from_value(body["account"].clone())
                .context("the approved account does not fit")?,
        }),
        Some(_) | None => bail!("the Space answered a device-login poll in an unknown state"),
    }
}

/// Returns the base64url SHA-256 digest of a secret sent at device-login start.
fn secret_hash(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()))
}

/// Returns a device identifier this Space could have issued.
fn pairing_device(value: &str) -> Result<String> {
    if value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
    {
        return Ok(value.to_owned());
    }

    bail!("the Space answered with an unusable pairing device")
}

/// The characters a pairing code may contain.
///
/// This is the Space's alphabet: base32 without `I`, `O`, `0`, and `1`; it
/// keeps `8` and `9`. Validation must accept every code the Space issues, or
/// a valid pairing would be discarded before it is shown.
const PAIRING_CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Returns an eight-letter pairing code this Space could have issued.
pub(super) fn pairing_code(value: &str) -> Result<String> {
    if value.len() == 8
        && value
            .bytes()
            .all(|byte| PAIRING_CODE_ALPHABET.contains(&byte))
    {
        return Ok(value.to_owned());
    }

    bail!("the Space answered with an unusable pairing code")
}

/// Returns the Computer identifier the Space recorded for this machine.
pub(super) fn pairing_computer(value: &str) -> Result<String> {
    value
        .parse::<Id>()
        .map(|_| value.to_owned())
        .context("the Space answered with an unusable Computer identifier")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_device_login_start_sends_digests_not_the_secrets() {
        use std::sync::{Arc, Mutex};

        use axum::extract::Json as AxumJson;
        use axum::routing::post;
        use base64::Engine as _;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;

        let captured = Arc::new(Mutex::new(None::<serde_json::Value>));
        let handler = {
            let captured = Arc::clone(&captured);
            move |AxumJson(body): AxumJson<serde_json::Value>| {
                *captured.lock().expect("the captured body") = Some(body);
                async {
                    AxumJson(serde_json::json!({
                        "device": URL_SAFE_NO_PAD.encode([1_u8; 16]),
                        "code": "ABCD2345",
                        "expires_in": 900,
                        "interval": 2,
                        "verification_url": "http://localhost/device?code=ABCD2345",
                    }))
                }
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/api/host/devices/login", post(handler)),
            )
            .await
            .unwrap();
        });

        let started = start_device_login(
            &format!("http://{address}"),
            "laptop",
            "cli-token",
            "poll-secret",
        )
        .await
        .unwrap();
        server.abort();

        assert_eq!(started.code, "ABCD2345");
        let body = captured
            .lock()
            .expect("the captured body")
            .clone()
            .expect("the start body");
        assert_eq!(body["token_hash"], secret_hash("cli-token"));
        assert_eq!(body["poll_hash"], secret_hash("poll-secret"));
        assert!(
            body.get("token").is_none(),
            "the bearer never leaves the terminal"
        );
        assert!(body.get("poll_secret").is_none());
        assert_ne!(body["token_hash"], "cli-token");
    }

    #[tokio::test]
    async fn a_device_login_poll_reports_a_declined_sign_in() {
        use axum::extract::Json as AxumJson;
        use axum::routing::post;

        let handler = || async {
            AxumJson(serde_json::json!({
                "state": "denied",
            }))
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                axum::Router::new().route("/api/host/devices/login/{device}", post(handler)),
            )
            .await
            .unwrap();
        });

        let polled = poll_device_login(&format!("http://{address}"), "device", "poll-secret")
            .await
            .unwrap();
        server.abort();

        assert!(
            matches!(polled, DeviceLoginPoll::Denied),
            "a declined SignIn stops the wait: {polled:?}"
        );
    }

    #[test]
    fn a_loopback_pairing_code_exchange_ignores_the_system_proxy() {
        // The start and poll carry the machine's token and poll secret, and a
        // Space on this machine is reached directly, never through a proxy.
        for local in [
            "http://127.0.0.1:7337",
            "http://[::1]:7337",
            "https://localhost:7337",
            "http://neha-0123456789abcdef.localhost:7337",
        ] {
            assert!(
                !pairing_uses_proxy(local),
                "{local} must bypass the system proxy"
            );
        }
        // A Space on another machine keeps the environment's proxy policy.
        for remote in ["https://neha.example.com", "https://space.example.com:8443"] {
            assert!(
                pairing_uses_proxy(remote),
                "{remote} keeps the configured proxy"
            );
        }
    }
}
