//! The Browser Connect ceremony: a signed-in computer approves a phone's
//! browser sign-in with one short code.
//!
//! The browser never creates a Session token. A phone asks the Control Plane
//! for a code, a signed-in computer approves that code through the same
//! endpoint the command line uses, and only then does the server mint the
//! token, store its hash, and deliver it in an `HttpOnly` cookie. The pending
//! request lives in [`AuthStateBackend`], so the ceremony needs no database
//! schema change in either backend.
//!
//! [AuthStateBackend]: neha_space::auth_state::AuthStateBackend

use std::net::IpAddr;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

use super::{
    ControlPlane, DeviceApproval, DeviceLoginPreview, DevicePreviewSpace, HostAccount, HostError,
    HostSession, HostingError, store,
};
use neha_space::auth_state::{self, RateLimitPermit};
use neha_space::identity;

/// How long a computer's pairing nonce stays usable, in seconds.
pub(crate) const PAIR_TTL_SECS: i64 = 300;
/// How many pairing nonces one Account may hold at once.
const MAX_PAIRS_PER_ACCOUNT: usize = 5;

/// The transient-state kind of one desktop pairing nonce.
const PAIR_KIND: &str = "hosting-connect-pair";
/// The transient-state kind of one pending browser sign-in.
const DEVICE_KIND: &str = "hosting-connect-device";
/// The transient-state kind that maps a code digest to its pending sign-in.
const CODE_KIND: &str = "hosting-connect-code";
/// The transient-state kind that holds the per-source pending reservation.
const SOURCE_KIND: &str = "hosting-connect-source";
/// The transient-state kind that holds the deployment-wide pending budget.
const GLOBAL_PENDING_KIND: &str = "hosting-connect-pending-global";

/// One test-only pause of a browser-connect operation.
#[cfg(any(test, feature = "test-support"))]
type ConnectPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

/// The test-only pauses of browser-connect starts, keyed by pairing nonce.
#[cfg(any(test, feature = "test-support"))]
static CONNECT_BIND_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<String, ConnectPause>>,
> = std::sync::Mutex::new(None);

/// The test-only pauses of desktop pairing reads, keyed by pairing nonce.
#[cfg(any(test, feature = "test-support"))]
static CONNECT_STATUS_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<String, ConnectPause>>,
> = std::sync::Mutex::new(None);

/// Pauses one browser-connect start once its pairing nonce is bound.
///
/// The first notification is reached; the second releases the start. The
/// nonce scopes the pause so concurrent tests never capture each other's
/// start.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn pause_connect_bind_for_test(nonce: &str) -> ConnectPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    CONNECT_BIND_PAUSES
        .lock()
        .expect("the connect pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(nonce.to_owned(), pause.clone());
    pause
}

/// Pauses a starting browser connect whose pairing nonce names this pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_connect_bind(nonce: &str) {
    let pause = CONNECT_BIND_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(nonce)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Pauses one desktop pairing read after the nonce is read but before the
/// phone's request is read.
///
/// The first notification is reached; the second releases the read. The nonce
/// scopes the pause so concurrent tests never capture each other's read.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn pause_connect_status_for_test(nonce: &str) -> ConnectPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    CONNECT_STATUS_PAUSES
        .lock()
        .expect("the connect pause lock")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(nonce.to_owned(), pause.clone());
    pause
}

/// Pauses a pairing read whose nonce names this pause.
#[cfg(any(test, feature = "test-support"))]
async fn pause_connect_status(nonce: &str) {
    let pause = CONNECT_STATUS_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(nonce)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// One failure a test injected into an in-flight browser-connect request.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ConnectFailure {
    /// The deployment-wide pending reservation fails.
    GlobalReservation,
    /// Writing one transient-state kind fails.
    Write(String),
    /// Writing the pairing decision fails.
    PairDecision,
    /// Reading the approving Account fails.
    AccountLookup,
    /// Writing the browser Session fails.
    SessionCreate,
}

/// The injected failures, keyed by pairing nonce or device identifier.
#[cfg(any(test, feature = "test-support"))]
static CONNECT_FAILURES: std::sync::Mutex<
    Option<std::collections::HashSet<(String, ConnectFailure)>>,
> = std::sync::Mutex::new(None);

/// Injects one failure for one in-flight browser-connect request.
#[cfg(any(test, feature = "test-support"))]
fn inject_connect_failure(key: &str, failure: ConnectFailure) {
    CONNECT_FAILURES
        .lock()
        .expect("the connect failure lock")
        .get_or_insert_with(std::collections::HashSet::new)
        .insert((key.to_owned(), failure));
}

/// Takes one injected failure, if it targets this key.
#[cfg(any(test, feature = "test-support"))]
fn take_connect_failure(key: &str, failure: &ConnectFailure) -> bool {
    let Ok(mut failures) = CONNECT_FAILURES.lock() else {
        return false;
    };
    let Some(failures) = failures.as_mut() else {
        return false;
    };
    failures.remove(&(key.to_owned(), failure.clone()))
}

/// Fails the next deployment-wide pending reservation for one pairing nonce.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn fail_next_connect_global_reservation_for_test(nonce: &str) {
    inject_connect_failure(nonce, ConnectFailure::GlobalReservation);
}

/// Fails the next write of one transient-state kind for one pairing nonce.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn fail_next_connect_write_for_test(nonce: &str, kind: &str) {
    inject_connect_failure(nonce, ConnectFailure::Write(kind.to_owned()));
}

/// Fails the next pairing-decision write for one pairing nonce.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn fail_next_connect_pair_decision_for_test(nonce: &str) {
    inject_connect_failure(nonce, ConnectFailure::PairDecision);
}

/// Fails the next approving-Account lookup for one device.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn fail_next_connect_account_lookup_for_test(device: &str) {
    inject_connect_failure(device, ConnectFailure::AccountLookup);
}

/// Fails the next browser-Session write for one device.
#[cfg(any(test, feature = "test-support"))]
#[allow(dead_code)]
pub(crate) fn fail_next_connect_session_create_for_test(device: &str) {
    inject_connect_failure(device, ConnectFailure::SessionCreate);
}

/// Returns whether `value` matches the 128-bit base64url shape of a pairing nonce.
fn valid_connect_nonce(value: &str) -> bool {
    value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
}

/// Answers the pairing status a recorded decision names.
fn decided_pair_status(decision: &str) -> ConnectPairStatus {
    ConnectPairStatus {
        state: if decision == "approved" {
            "approved"
        } else {
            "denied"
        },
        code: None,
        client: None,
        expires_in: 0,
    }
}

/// The one desktop-created pairing nonce.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PairState {
    /// The Account that opened the dialog.
    account_id: String,
    /// When the nonce was created, in Unix microseconds.
    created_at: i64,
    /// The phone request that claimed the nonce, once one has.
    device_id: Option<String>,
    /// The normalized code the phone is showing, once one has.
    code: Option<String>,
    /// The phone's derived client name, once one has.
    client: Option<String>,
    /// The decision the dialog reports after the request is settled: the
    /// pending record is consumed by the phone's exchange, so the dialog
    /// reads its outcome here.
    #[serde(default)]
    decision: Option<String>,
}

/// What the phone's browser has asked for.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ConnectState {
    /// No signed-in computer has decided yet.
    Pending,
    /// A signed-in computer approved it for one Account.
    Approved { account_id: String },
    /// A signed-in computer declined it.
    Denied,
}

/// One pending browser sign-in.
#[derive(Clone, Serialize, Deserialize)]
struct ConnectDevice {
    /// The base64url SHA-256 digest of the normalized code.
    code_digest: String,
    /// The base64url SHA-256 digest of the binding secret.
    poll_digest: String,
    /// The client name derived from the phone's User-Agent.
    client_name: String,
    /// The pairing nonce that carried the phone here, when one did.
    pair_nonce: Option<String>,
    /// The Space invitation this request joins with, when it carried one.
    ///
    /// The token is a way in, so it never appears in a `Debug` line.
    #[serde(default)]
    space_invite: Option<String>,
    /// The client kind that started the request, when it named one.
    #[serde(default)]
    client_kind: Option<String>,
    /// The current decision.
    state: ConnectState,
    /// When the request was created, in Unix microseconds.
    created_at: i64,
    /// The deadline, in Unix microseconds.
    expires_at: i64,
}

impl std::fmt::Debug for ConnectDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectDevice")
            .field("code_digest", &self.code_digest)
            .field("poll_digest", &self.poll_digest)
            .field("client_name", &self.client_name)
            .field("client_kind", &self.client_kind)
            .field("pair_nonce", &self.pair_nonce)
            .field(
                "space_invite",
                &self.space_invite.as_ref().map(|_| "<redacted>"),
            )
            .field("state", &self.state)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// The pairing nonce and QR link a desktop dialog opens with.
pub(crate) struct ConnectPair {
    /// The one-time nonce riding in the QR link.
    pub nonce: String,
    /// The URL the phone opens.
    pub connect_url: String,
    /// The nonce's remaining lifetime.
    pub expires_in: u64,
}

/// What the desktop dialog sees for its pairing nonce.
pub(crate) struct ConnectPairStatus {
    /// `idle`, `waiting`, `approved`, `denied`, or `expired`.
    pub state: &'static str,
    /// The phone's displayed code, when one waits.
    pub code: Option<String>,
    /// The phone's derived client name, when one waits.
    pub client: Option<String>,
    /// The request's remaining lifetime, when one waits.
    pub expires_in: u64,
}

/// The code and binding material a phone receives when it starts.
pub(crate) struct ConnectStart {
    /// The poll identifier (not a credential by itself).
    pub device: String,
    /// The secret the `HttpOnly` binding cookie carries.
    pub secret: String,
    /// The normalized code the phone displays.
    pub code: String,
    /// The request's remaining lifetime.
    pub expires_in: u64,
}

/// The phone's poll answer.
pub(crate) enum ConnectPoll {
    /// Still waiting for a decision.
    Pending,
    /// Approved for one Account; the caller sets the delivered Session.
    Approved {
        /// The Account that approved.
        account: HostAccount,
        /// The freshly minted plaintext Session token. The caller puts it in
        /// the `HttpOnly` cookie and drops it; it is never stored or logged.
        token: String,
    },
    /// Declined.
    Denied,
}

/// The uniform answer when transient connect state cannot be read or written.
fn state_unavailable() -> HostingError {
    HostingError::Unavailable("the connect state is unavailable".to_owned())
}

impl ControlPlane {
    /// Opens one pairing nonce for the signed-in computer.
    pub(crate) async fn create_connect_pair(
        &self,
        account: Id,
        connect_base: &str,
    ) -> Result<ConnectPair, HostingError> {
        let now = auth_state::unix_micros_now();
        // At most five live nonces per Account. The reservation is atomic, so
        // two concurrent dialogs cannot both pass a count check; a sixth
        // request is limited until an older nonce leaves the window.
        let allowed = self
            .auth_state
            .reserve_rate(
                "hosting-connect-pair",
                &account.to_string(),
                PAIR_TTL_SECS,
                u32::try_from(MAX_PAIRS_PER_ACCOUNT).unwrap_or(5),
                10_000,
                now,
            )
            .await
            .map_err(|_| state_unavailable())?;
        if !allowed.allowed {
            return Err(HostingError::RateLimited);
        }
        let nonce = identity::random_base64(16);
        let state = PairState {
            account_id: account.to_string(),
            created_at: now,
            device_id: None,
            code: None,
            client: None,
            decision: None,
        };
        let value = serde_json::to_vec(&state).map_err(|_| state_unavailable())?;
        self.auth_state
            .put(PAIR_KIND, &nonce, value, now + PAIR_TTL_SECS * 1_000_000)
            .await
            .map_err(|_| state_unavailable())?;
        Ok(ConnectPair {
            connect_url: format!(
                "{}/connect?pair={nonce}",
                connect_base.trim_end_matches('/')
            ),
            nonce,
            expires_in: u64::try_from(PAIR_TTL_SECS).unwrap_or(300),
        })
    }

    /// Returns what the desktop dialog should show for its nonce.
    pub(crate) async fn connect_pair_status(
        &self,
        account: Id,
        nonce: &str,
    ) -> Result<ConnectPairStatus, HostingError> {
        if !valid_connect_nonce(nonce) {
            return Err(HostingError::NotFound("no such pairing"));
        }
        let Some(stored) = self
            .auth_state
            .get(PAIR_KIND, nonce)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Err(HostingError::NotFound("no such pairing"));
        };
        let pair = serde_json::from_slice::<PairState>(&stored)
            .map_err(|_| HostingError::NotFound("no such pairing"))?;
        // A nonce belongs to the Account that opened it; another Account's
        // dialog learns nothing about it.
        if pair.account_id != account.to_string() {
            return Err(HostingError::NotFound("no such pairing"));
        }
        if let Some(decision) = pair.decision.as_deref() {
            return Ok(decided_pair_status(decision));
        }
        let Some(device_id) = pair.device_id.as_deref() else {
            return Ok(ConnectPairStatus {
                state: "idle",
                code: None,
                client: None,
                expires_in: 0,
            });
        };
        // A test can hold this read between the nonce and the phone's request
        // to interleave a complete exchange.
        #[cfg(any(test, feature = "test-support"))]
        pause_connect_status(nonce).await;
        let now = auth_state::unix_micros_now();
        let Some((_, device)) = self.load_connect_device(device_id).await? else {
            // The exchange records its decision on the nonce before it
            // removes the request. A read that loaded the nonce just before
            // that must re-read the nonce instead of reporting a settled
            // pairing as expired.
            if let Some(decision) = self
                .connect_pair_decision(nonce, device_id, &pair.account_id)
                .await?
            {
                return Ok(decided_pair_status(&decision));
            }
            return Ok(ConnectPairStatus {
                state: "expired",
                code: None,
                client: None,
                expires_in: 0,
            });
        };
        let expires_in = u64::try_from((device.expires_at - now) / 1_000_000).unwrap_or(0);
        let state = match device.state {
            ConnectState::Pending => "waiting",
            ConnectState::Approved { .. } => "approved",
            ConnectState::Denied => "denied",
        };
        Ok(ConnectPairStatus {
            state,
            code: (device.state == ConnectState::Pending)
                .then(|| pair.code.clone())
                .flatten(),
            client: (device.state == ConnectState::Pending)
                .then(|| pair.client.clone())
                .flatten(),
            expires_in,
        })
    }

    /// Accepts one phone's start, optionally attached to a desktop nonce.
    ///
    /// A missing or spent nonce is not an error: the phone still receives a
    /// code, and a signed-in client may approve it by typing the code.
    #[cfg(test)]
    pub(crate) async fn start_browser_connect(
        &self,
        source: IpAddr,
        client_name: &str,
        pair_nonce: Option<&str>,
    ) -> Result<ConnectStart, HostingError> {
        self.start_browser_connect_with(source, client_name, pair_nonce, None, None)
            .await
    }

    /// Accepts one client's start, optionally carrying a Space invitation.
    ///
    /// The invitation rides in this request body, never in a URL: an
    /// invitation is a way in, and the approval page can then show the Space
    /// and the person inviting before anyone decides anything.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_browser_connect_with(
        &self,
        source: IpAddr,
        client_name: &str,
        pair_nonce: Option<&str>,
        space_invite: Option<&str>,
        client_kind: Option<&str>,
    ) -> Result<ConnectStart, HostingError> {
        // Drop malformed or oversized nonces before persisting anything into
        // transient storage; the phone still gets a manual approval code.
        let pair_nonce = pair_nonce.filter(|nonce| valid_connect_nonce(nonce));
        let space_invite = match space_invite {
            Some(token) if store::canonical_invitation_token(token) => Some(token.to_owned()),
            Some(_) => {
                return Err(HostingError::Host(HostError::Invitation(
                    "the invitation is not valid or has expired",
                )));
            }
            None => None,
        };
        // Only a Desktop may name its own kind; every other client keeps the
        // coarse User-Agent answer so a request cannot relabel another one.
        let client_kind = client_kind
            .filter(|kind| *kind == "desktop")
            .map(str::to_owned);
        let source_key = source.to_string();
        let now = auth_state::unix_micros_now();
        let _attempt = self
            .reserve_connect_attempt("hosting-connect-start", &source_key)
            .await?;
        let pending = self.reserve_connect_pending(&source_key).await?;
        // The deployment-wide pending budget bounds anonymous ceremony work.
        // It is one atomic reservation, so concurrent starts (including across
        // Cluster replicas) cannot both pass a count check.
        let global = match self.reserve_connect_global(now, pair_nonce).await {
            Ok(global) => global,
            Err(error) => {
                // A failed reservation took no deployment-wide slot, but the
                // per-source slot was already taken.
                let _ = self
                    .auth_state
                    .refund_rate("hosting-connect-pending", &source_key, pending.window_start)
                    .await;
                return Err(error);
            }
        };
        if !global.allowed {
            let _ = self
                .auth_state
                .refund_rate("hosting-connect-pending", &source_key, pending.window_start)
                .await;
            return Err(HostingError::RateLimited);
        }
        let device = identity::random_base64(16);
        let secret = store::random_token();
        let code = identity::random_code();
        let code_digest =
            URL_SAFE_NO_PAD.encode(store::hash_token(&identity::normalize_code(&code)));
        let poll_digest = URL_SAFE_NO_PAD.encode(store::hash_token(&secret));
        let expires_at = now + neha_space::identity::PAIRING_TTL_SECS * 1_000_000;
        let state = ConnectState::Pending;
        let stored = ConnectDevice {
            code_digest: code_digest.clone(),
            poll_digest,
            client_name: client_name.to_owned(),
            pair_nonce: pair_nonce.map(str::to_owned),
            space_invite,
            client_kind,
            state: state.clone(),
            created_at: now,
            expires_at,
        };
        let value = serde_json::to_vec(&stored).map_err(|_| state_unavailable())?;
        let binding = serde_json::to_vec(&(&source_key, pending.window_start, global.window_start))
            .map_err(|_| state_unavailable())?;
        // Each write rolls back what it announced: a request that never
        // reached its poll must leave neither a discoverable record nor a
        // spent budget behind.
        if self
            .put_connect_state(DEVICE_KIND, &device, value, expires_at, pair_nonce)
            .await
            .is_err()
        {
            self.refund_connect_pending(&source_key, &pending, &global)
                .await;
            return Err(state_unavailable());
        }
        if self
            .put_connect_state(
                CODE_KIND,
                &code_digest,
                device.as_bytes().to_vec(),
                expires_at,
                pair_nonce,
            )
            .await
            .is_err()
        {
            let _ = self.auth_state.remove(DEVICE_KIND, &device).await;
            self.refund_connect_pending(&source_key, &pending, &global)
                .await;
            return Err(state_unavailable());
        }
        if self
            .put_connect_state(SOURCE_KIND, &code_digest, binding, expires_at, pair_nonce)
            .await
            .is_err()
        {
            let _ = self.auth_state.remove(DEVICE_KIND, &device).await;
            let _ = self.auth_state.remove(CODE_KIND, &code_digest).await;
            self.refund_connect_pending(&source_key, &pending, &global)
                .await;
            return Err(state_unavailable());
        }
        // Only the first phone to present a live nonce becomes that dialog's
        // request. A later phone keeps its own code for manual approval and
        // must never settle the first phone's status.
        if let Some(nonce) = pair_nonce
            && self
                .bind_connect_pair(nonce, &device, &code, client_name)
                .await
        {
            // The pair is visible from here on; a desktop decision may already
            // have happened. The device row has named its nonce since it was
            // written, so every later decision settles the pair.
            #[cfg(any(test, feature = "test-support"))]
            pause_connect_bind(nonce).await;
        }
        Ok(ConnectStart {
            device,
            secret,
            code,
            expires_in: u64::try_from(neha_space::identity::PAIRING_TTL_SECS).unwrap_or(900),
        })
    }

    /// Binds one starting request to a live desktop nonce.
    ///
    /// The update compares the previous bytes, so two phones that scan the
    /// same link cannot both claim it: the first binding wins and the second
    /// keeps its own code for manual approval.
    async fn bind_connect_pair(
        &self,
        nonce: &str,
        device: &str,
        code: &str,
        client_name: &str,
    ) -> bool {
        let Ok(Some(stored)) = self.auth_state.get(PAIR_KIND, nonce).await else {
            return false;
        };
        let Ok(mut pair) = serde_json::from_slice::<PairState>(&stored) else {
            return false;
        };
        if pair.device_id.is_some() || pair.decision.is_some() {
            return false;
        }
        pair.device_id = Some(device.to_owned());
        pair.code = Some(identity::display_code(code));
        pair.client = Some(client_name.to_owned());
        let Ok(value) = serde_json::to_vec(&pair) else {
            return false;
        };
        // The nonce keeps its own five-minute lifetime; the request it names
        // lives fifteen.
        let expires_at = pair.created_at + PAIR_TTL_SECS * 1_000_000;
        self.auth_state
            .update(PAIR_KIND, nonce, &stored, value, expires_at)
            .await
            .unwrap_or(false)
    }

    /// Records the decision on the desktop nonce that carried the request.
    ///
    /// Answers whether the decision landed. A missing, spent, corrupt, already
    /// decided, or another phone's nonce is a no-op (`Ok(false)`), while a
    /// backing-store failure is an error: a caller about to consume the
    /// request must surface it so the phone retries instead of losing the
    /// decision.
    async fn finish_connect_pair(
        &self,
        nonce: &str,
        device: &str,
        decision: &str,
    ) -> Result<bool, HostingError> {
        let Some(stored) = self
            .auth_state
            .get(PAIR_KIND, nonce)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Ok(false);
        };
        let Ok(mut pair) = serde_json::from_slice::<PairState>(&stored) else {
            return Ok(false);
        };
        if pair.decision.is_some() || pair.device_id.as_deref() != Some(device) {
            return Ok(false);
        }
        let expires_at = pair.created_at + PAIR_TTL_SECS * 1_000_000;
        pair.decision = Some(decision.to_owned());
        let Ok(value) = serde_json::to_vec(&pair) else {
            return Ok(false);
        };
        #[cfg(any(test, feature = "test-support"))]
        if take_connect_failure(nonce, &ConnectFailure::PairDecision) {
            return Err(state_unavailable());
        }
        self.auth_state
            .update(PAIR_KIND, nonce, &stored, value, expires_at)
            .await
            .map_err(|_| state_unavailable())
    }

    /// Re-reads one pairing nonce for a decision recorded while a request was
    /// being exchanged.
    async fn connect_pair_decision(
        &self,
        nonce: &str,
        device: &str,
        account: &str,
    ) -> Result<Option<String>, HostingError> {
        let Some(stored) = self
            .auth_state
            .get(PAIR_KIND, nonce)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Ok(None);
        };
        let Ok(pair) = serde_json::from_slice::<PairState>(&stored) else {
            return Ok(None);
        };
        if pair.account_id != account || pair.device_id.as_deref() != Some(device) {
            return Ok(None);
        }
        Ok(pair.decision)
    }

    /// Polls one pending browser sign-in.
    pub(crate) async fn poll_browser_connect(
        &self,
        source: IpAddr,
        device: &str,
        secret: &str,
    ) -> Result<ConnectPoll, HostingError> {
        // A phone polls every two seconds for its whole fifteen-minute wait,
        // so the polling budget is the command line device poll's, not the
        // creation budget.
        let _attempt = self.reserve_connect_poll(&source.to_string()).await?;
        let Some((_, request)) = self.load_connect_device(device).await? else {
            return Err(HostingError::NotFound("no such connect request"));
        };
        let candidate = URL_SAFE_NO_PAD.encode(store::hash_token(secret));
        if candidate
            .as_bytes()
            .ct_eq(request.poll_digest.as_bytes())
            .unwrap_u8()
            != 1
        {
            return Err(HostingError::NotFound("no such connect request"));
        }
        match request.state {
            ConnectState::Pending => Ok(ConnectPoll::Pending),
            ConnectState::Denied => {
                if let Some(nonce) = request.pair_nonce.as_deref() {
                    self.finish_connect_pair(nonce, device, "denied").await?;
                }
                self.finish_connect_request(device, &request).await;
                Ok(ConnectPoll::Denied)
            }
            ConnectState::Approved { ref account_id } => {
                // The approving Account is resolved before any mutation: a
                // disabled or missing Account is a terminal decision, while a
                // transient lookup failure leaves the request for the next
                // poll instead of burning it.
                #[cfg(any(test, feature = "test-support"))]
                if take_connect_failure(device, &ConnectFailure::AccountLookup) {
                    return Err(state_unavailable());
                }
                let account_id: Id = account_id
                    .parse()
                    .map_err(|_| HostingError::NotFound("no such connect request"))?;
                let Some(account) = self.store.account(account_id).await? else {
                    self.finish_connect_request(device, &request).await;
                    return Err(HostingError::NotFound("the approving Account is gone"));
                };
                // A disabled Account cannot receive a new Session.
                if account.status != "active" {
                    self.finish_connect_request(device, &request).await;
                    return Err(HostingError::Forbidden("the Account cannot sign in"));
                }
                // Record the decision on the pairing nonce first: a desktop
                // read after this point observes the outcome even once the
                // request row has left the table.
                if let Some(nonce) = request.pair_nonce.as_deref() {
                    self.finish_connect_pair(nonce, device, "approved").await?;
                }
                // Consumption is the one-use minting boundary: two concurrent
                // polls can both read the approval, but only one exchange
                // wins.
                let Some(stored) = self
                    .auth_state
                    .consume(DEVICE_KIND, device)
                    .await
                    .map_err(|_| state_unavailable())?
                else {
                    return Err(HostingError::NotFound("no such connect request"));
                };
                let request = serde_json::from_slice::<ConnectDevice>(&stored)
                    .map_err(|_| HostingError::NotFound("no such connect request"))?;
                // The server mints the one credential the browser receives.
                // Only its digest reaches the store; the plaintext leaves in
                // the response header and is never written down.
                let token = store::random_token();
                let token_hash = store::hash_token(&token);
                #[cfg(any(test, feature = "test-support"))]
                let session_failed = take_connect_failure(device, &ConnectFailure::SessionCreate);
                #[cfg(not(any(test, feature = "test-support")))]
                let session_failed = false;
                let session = if session_failed {
                    Err("a test requested the Session write to fail".to_owned())
                } else {
                    self.store
                        .create_session(account.id, "browser", &request.client_name, &token_hash)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                };
                if let Err(error) = session {
                    // The request was consumed, so it can never be polled
                    // again: clean up its code index and reservation, and
                    // answer 404 (terminal) so the phone drops the binding.
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.connect.session_failed",
                        error = %error,
                        "the browser connect Session could not be created"
                    );
                    self.finish_connect_request(device, &request).await;
                    return Err(HostingError::NotFound(
                        "the browser Session could not be created",
                    ));
                }
                self.finish_connect_request(device, &request).await;
                Ok(ConnectPoll::Approved { account, token })
            }
        }
    }

    /// Removes a decided request's code index and per-source reservation.
    async fn finish_connect_request(&self, device: &str, request: &ConnectDevice) {
        let _ = self.auth_state.remove(DEVICE_KIND, device).await;
        let _ = self
            .auth_state
            .remove(CODE_KIND, &request.code_digest)
            .await;
        let _ = self.release_connect_source(&request.code_digest).await;
    }

    /// Previews the client and invitation behind one pending browser code.
    ///
    /// The approving Account is the viewer: an invitation it already consumed
    /// still names the Space it joined, so a new Account that registered from
    /// the invitation page can finish the same approval.
    pub(crate) async fn preview_browser_connect(
        &self,
        viewer: Id,
        code: &str,
    ) -> Option<DeviceLoginPreview> {
        let request = self.browser_connect_by_code(code).await.ok()??;
        if request.state != ConnectState::Pending {
            return None;
        }
        let invitation = request.space_invite.is_some();
        let space = self
            .invitation_preview(request.space_invite.as_deref(), viewer)
            .await;
        Some(DeviceLoginPreview {
            client: request.client_name,
            expires_in: u64::try_from(
                (request.expires_at - auth_state::unix_micros_now()) / 1_000_000,
            )
            .unwrap_or(0),
            client_kind: request.client_kind,
            invitation,
            space,
        })
    }

    /// The Space facts an invitation-carrying request shows before approval.
    ///
    /// A token that is expired, revoked, or spent reveals nothing, so the page
    /// learns only that the request carried an invitation and the approval
    /// reports the refusal.
    async fn invitation_preview(
        &self,
        token: Option<&str>,
        viewer: Id,
    ) -> Option<DevicePreviewSpace> {
        let token = token?;
        let info = self
            .lookup_space_invitation(token, Some(viewer))
            .await
            .ok()?;
        Some(DevicePreviewSpace {
            space_name: info.space_name,
            inviter: info.inviter,
            role: info.role,
        })
    }

    /// Approves one pending browser code for an Account.
    pub(crate) async fn approve_browser_connect(
        self: &Arc<Self>,
        account: &HostAccount,
        session: &HostSession,
        code: &str,
    ) -> Result<Option<DeviceApproval>, HostingError> {
        let Some(device) = self.connect_device_of_code(code).await? else {
            return Ok(None);
        };
        let Some((stored_bytes, stored)) = self.load_connect_device(&device).await? else {
            return Ok(None);
        };
        match &stored.state {
            // A repeated approval by the same Account answers idempotently so
            // the desktop's retry after a dropped response is safe.
            ConnectState::Approved { account_id } if *account_id == account.id.to_string() => {
                let approved_account = self
                    .store
                    .account(account.id)
                    .await?
                    .ok_or(HostingError::NotFound("no such Account"))?;
                // A prior approval may have recorded the device decision while
                // the nonce write failed; retrying settles the dialog.
                if let Some(nonce) = stored.pair_nonce.as_deref() {
                    self.finish_connect_pair(nonce, &device, "approved").await?;
                }
                return Ok(Some(DeviceApproval {
                    account: approved_account,
                    already_bound: true,
                }));
            }
            // A denied request is settled; a later approval must not revive
            // it, and another Account's approval reads the same refusal. The
            // answer is not an error: a decided code must spend its
            // rate-limit slot like any other wrong guess.
            ConnectState::Approved { .. } | ConnectState::Denied => {
                return Ok(None);
            }
            ConnectState::Pending => {}
        }
        let Some(account_row) = self.store.account(account.id).await? else {
            return Err(HostingError::NotFound("no such Account"));
        };
        if account_row.status != "active" {
            return Err(HostingError::Forbidden("the Account cannot sign in"));
        }
        // A request that carried an invitation joins the approving Account
        // before its decision lands: one approval both joins and signs in. A
        // refusal leaves the request pending, so the page explains the
        // invitation and the person can retry with another Account.
        if let Some(token) = stored.space_invite.as_deref() {
            self.accept_space_invitation(account, session, token, None)
                .await?;
        }
        let approved = ConnectDevice {
            state: ConnectState::Approved {
                account_id: account.id.to_string(),
            },
            ..stored.clone()
        };
        let value = serde_json::to_vec(&approved).map_err(|_| state_unavailable())?;
        if !self
            .auth_state
            .update(
                DEVICE_KIND,
                &device,
                &stored_bytes,
                value,
                stored.expires_at,
            )
            .await
            .map_err(|_| state_unavailable())?
        {
            return Ok(None);
        }
        self.release_connect_source(&stored.code_digest).await?;
        if let Some(nonce) = stored.pair_nonce.as_deref() {
            self.finish_connect_pair(nonce, &device, "approved").await?;
        }
        Ok(Some(DeviceApproval {
            account: account_row,
            already_bound: false,
        }))
    }

    /// Declines one pending browser code.
    pub(crate) async fn deny_browser_connect(&self, code: &str) -> Result<bool, HostingError> {
        let Some(device) = self.connect_device_of_code(code).await? else {
            return Ok(false);
        };
        let Some((stored_bytes, stored)) = self.load_connect_device(&device).await? else {
            return Ok(false);
        };
        if stored.state != ConnectState::Pending {
            // Retry a decision write that failed after the device was
            // already settled as denied.
            if stored.state == ConnectState::Denied
                && let Some(nonce) = stored.pair_nonce.as_deref()
            {
                self.finish_connect_pair(nonce, &device, "denied").await?;
            }
            return Ok(false);
        }
        let denied = ConnectDevice {
            state: ConnectState::Denied,
            ..stored.clone()
        };
        let value = serde_json::to_vec(&denied).map_err(|_| state_unavailable())?;
        let changed = self
            .auth_state
            .update(
                DEVICE_KIND,
                &device,
                &stored_bytes,
                value,
                stored.expires_at,
            )
            .await
            .map_err(|_| state_unavailable())?;
        if changed {
            self.release_connect_source(&stored.code_digest).await?;
            if let Some(nonce) = stored.pair_nonce.as_deref() {
                self.finish_connect_pair(nonce, &device, "denied").await?;
            }
        }
        Ok(changed)
    }

    /// Resolves one normalized code to its pending device.
    async fn connect_device_of_code(&self, code: &str) -> Result<Option<String>, HostingError> {
        let digest = URL_SAFE_NO_PAD.encode(store::hash_token(&identity::normalize_code(code)));
        let Some(device) = self
            .auth_state
            .get(CODE_KIND, &digest)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Ok(None);
        };
        Ok(String::from_utf8(device).ok())
    }

    /// Reads one pending request and the exact bytes that held it.
    ///
    /// The bytes are the compare-and-set expectation for a decision: a
    /// re-serialized copy can differ across releases, so only the bytes that
    /// were read can prove the same value is still stored.
    async fn load_connect_device(
        &self,
        device: &str,
    ) -> Result<Option<(Vec<u8>, ConnectDevice)>, HostingError> {
        let Some(stored) = self
            .auth_state
            .get(DEVICE_KIND, device)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_slice::<ConnectDevice>(&stored) else {
            return Ok(None);
        };
        Ok(Some((stored, parsed)))
    }

    /// Resolves one normalized code to its pending request.
    async fn browser_connect_by_code(
        &self,
        code: &str,
    ) -> Result<Option<ConnectDevice>, HostingError> {
        let Some(device) = self.connect_device_of_code(code).await? else {
            return Ok(None);
        };
        Ok(self
            .load_connect_device(&device)
            .await?
            .map(|(_, request)| request))
    }

    /// Returns the per-source and deployment-wide pending reservations.
    async fn refund_connect_pending(
        &self,
        source_key: &str,
        pending: &RateLimitPermit,
        global: &RateLimitPermit,
    ) {
        let _ = self
            .auth_state
            .refund_rate("hosting-connect-pending", source_key, pending.window_start)
            .await;
        let _ = self
            .auth_state
            .refund_rate(GLOBAL_PENDING_KIND, "pending", global.window_start)
            .await;
    }

    /// Reserves the deployment-wide pending budget for one start.
    async fn reserve_connect_global(
        &self,
        now: i64,
        pair_nonce: Option<&str>,
    ) -> Result<RateLimitPermit, HostingError> {
        #[cfg(any(test, feature = "test-support"))]
        if pair_nonce
            .is_some_and(|nonce| take_connect_failure(nonce, &ConnectFailure::GlobalReservation))
        {
            return Err(state_unavailable());
        }
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = pair_nonce;
        self.auth_state
            .reserve_rate(
                GLOBAL_PENDING_KIND,
                "pending",
                neha_space::identity::PAIRING_TTL_SECS,
                u32::try_from(neha_space::identity::MAX_PENDING_PAIRINGS).unwrap_or(16),
                1,
                now,
            )
            .await
            .map_err(|_| state_unavailable())
    }

    /// Writes one transient-state record for one start.
    async fn put_connect_state(
        &self,
        kind: &str,
        key: &str,
        value: Vec<u8>,
        expires_at: i64,
        pair_nonce: Option<&str>,
    ) -> Result<(), ()> {
        #[cfg(any(test, feature = "test-support"))]
        if pair_nonce.is_some_and(|nonce| {
            take_connect_failure(nonce, &ConnectFailure::Write(kind.to_owned()))
        }) {
            return Err(());
        }
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = pair_nonce;
        self.auth_state
            .put(kind, key, value, expires_at)
            .await
            .map_err(|_| ())
    }

    /// Reserves one phone poll under the polling budget.
    async fn reserve_connect_poll(
        &self,
        source_key: &str,
    ) -> Result<RateLimitPermit, HostingError> {
        let allowed = self
            .auth_state
            .reserve_rate(
                "hosting-connect-poll",
                source_key,
                60,
                120,
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|_| state_unavailable())?;
        if allowed.allowed {
            Ok(allowed)
        } else {
            Err(HostingError::RateLimited)
        }
    }

    /// Reserves one bounded creation attempt.
    async fn reserve_connect_attempt(
        &self,
        kind: &str,
        source_key: &str,
    ) -> Result<RateLimitPermit, HostingError> {
        let allowed = self
            .auth_state
            .reserve_rate(
                kind,
                source_key,
                60,
                u32::try_from(neha_space::ticket::MAX_PAIR_ATTEMPTS).unwrap_or(10),
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|_| state_unavailable())?;
        if allowed.allowed {
            Ok(allowed)
        } else {
            Err(HostingError::RateLimited)
        }
    }

    /// Reserves one per-source pending slot for a whole ceremony lifetime.
    async fn reserve_connect_pending(
        &self,
        source_key: &str,
    ) -> Result<RateLimitPermit, HostingError> {
        let pending = self
            .auth_state
            .reserve_rate(
                "hosting-connect-pending",
                source_key,
                neha_space::identity::PAIRING_TTL_SECS,
                u32::try_from(neha_space::identity::MAX_PENDING_PER_SOURCE).unwrap_or(2),
                10_000,
                auth_state::unix_micros_now(),
            )
            .await
            .map_err(|_| state_unavailable())?;
        if pending.allowed {
            Ok(pending)
        } else {
            Err(HostingError::RateLimited)
        }
    }

    /// Returns the per-source pending reservation of one decided code.
    async fn release_connect_source(&self, code_digest: &str) -> Result<(), HostingError> {
        let Some(binding) = self
            .auth_state
            .consume(SOURCE_KIND, code_digest)
            .await
            .map_err(|_| state_unavailable())?
        else {
            return Ok(());
        };
        let Ok((source, window_start, global_start)) =
            serde_json::from_slice::<(String, i64, i64)>(&binding)
        else {
            return Ok(());
        };
        self.auth_state
            .refund_rate(GLOBAL_PENDING_KIND, "pending", global_start)
            .await
            .map_err(|_| state_unavailable())?;
        self.auth_state
            .refund_rate("hosting-connect-pending", &source, window_start)
            .await
            .map_err(|_| state_unavailable())
    }
}

/// Returns whether one client name is safe to store and display.
pub(crate) fn valid_client_name(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

/// Derives the client name shown to the approving computer from a User-Agent.
///
/// The answer is deliberately coarse: it names the platform and browser a
/// person recognizes, never the full User-Agent, and an unknown agent reads as
/// one generic browser.
pub(crate) fn client_name_from_user_agent(user_agent: Option<&str>) -> String {
    let Some(user_agent) = user_agent else {
        return "Browser".to_owned();
    };
    let lower = user_agent.to_ascii_lowercase();
    let platform = if lower.contains("iphone") {
        Some("iPhone")
    } else if lower.contains("ipad") {
        Some("iPad")
    } else if lower.contains("android") {
        Some("Android")
    } else if lower.contains("macintosh") || lower.contains("mac os") {
        Some("Mac")
    } else if lower.contains("windows") {
        Some("Windows")
    } else if lower.contains("linux") {
        Some("Linux")
    } else {
        None
    };
    let browser = if lower.contains("edg/") || lower.contains("edgios/") {
        Some("Edge")
    } else if lower.contains("crios/") {
        Some("Chrome")
    } else if lower.contains("fxios/") {
        Some("Firefox")
    } else if lower.contains("chrome/") {
        Some("Chrome")
    } else if lower.contains("firefox/") {
        Some("Firefox")
    } else if lower.contains("safari/") {
        Some("Safari")
    } else {
        None
    };
    match (platform, browser) {
        (Some(platform), Some(browser)) => format!("{platform} {browser}"),
        (Some(platform), None) => platform.to_owned(),
        (None, Some(browser)) => browser.to_owned(),
        (None, None) => "Browser".to_owned(),
    }
}
