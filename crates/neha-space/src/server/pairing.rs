//! Computer pairing, device-login polling, local tickets, and attempt budgets.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Json, Path as PathParams, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diagnostics::scrub_error;
use crate::identity::PairingState;
use crate::store::{AppendRequest, Projection};
use crate::ticket::{self, TicketError};

use super::proxy::local_ticket_only;
use super::{ApiError, Authed, SpaceServer, broadcast, identity_error, proxy_config};

/// How many anonymous pairing requests may wait on the record at once.
///
/// Starts are rare and polls are cheap; the bound protects the record's
/// connections from an unauthenticated queue while allowing normal polling.
pub(super) const ANONYMOUS_PAIR_PERMITS: usize = 8;

const PAIRING_ATTEMPTS: usize = 10;
/// The window pairing attempts are counted over.
const PAIRING_WINDOW: Duration = Duration::from_secs(60);
/// The longest machine name or workspace a pairing start accepts, in bytes.
pub(crate) const MAX_PAIRING_FIELD_BYTES: usize = 256;

#[derive(Deserialize)]
pub(super) struct PairStartRequest {
    machine: String,
    workspace: String,
    token: String,
    poll_secret: String,
}

/// Starts pairing a real Computer.
///
/// The machine generated its token and polling secret and keeps them; the
/// Space stores only their digests and answers with the device identifier it
/// polls by and the code a User enters.
pub(super) async fn computer_pair_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PairStartRequest>,
) -> Result<Json<Value>, ApiError> {
    // The start is unauthenticated, so its per-source bound must count the
    // browser or machine a trusted proxy forwards for, not the proxy.
    let source = proxy_config::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    // A Space with only a loopback listener has no origin another machine can
    // reach; a local caller may still exercise the flow, but a peer beyond the
    // machine is refused. A listener beyond the machine already needs a public
    // origin, so this refusal states the rule rather than closing a reachable
    // path.
    if server.public_url.is_none() && !source.is_loopback() {
        return Err(ApiError::forbidden(
            "pairing another machine needs a public origin on this Space",
        ));
    }
    let machine = request.machine.trim();
    if !is_pairing_text(machine) {
        return Err(ApiError::invalid_argument(
            "the machine name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    let workspace = request.workspace.trim();
    if !is_absolute_path(workspace) || !is_pairing_text(workspace) {
        return Err(ApiError::invalid_argument(
            "the workspace is not usable: it must be an absolute path of at most 256 bytes with no control characters",
        ));
    }
    if !is_pairing_secret(&request.token) || !is_pairing_secret(&request.poll_secret) {
        return Err(ApiError::invalid_argument(
            "the token and poll_secret must be 32 bytes of URL-safe base64",
        ));
    }
    // The admission check runs before a database connection is taken.
    if !server.pairs.lock().expect("pair lock").allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing starts; wait a minute",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    let start = server
        .identity
        .begin_pairing_from(
            &source.to_string(),
            machine,
            workspace,
            &request.token,
            &request.poll_secret,
        )
        .await
        .map_err(identity_error)?;

    Ok(Json(serde_json::json!({
        "device": start.device,
        "code": start.code,
        "expires_in": crate::identity::PAIRING_TTL_SECS,
        "interval": crate::identity::PAIRING_POLL_SECS,
    })))
}

/// Returns whether a path is absolute on the machine that sent it.
///
/// The Space checks a path from a machine whose platform may differ from its
/// own: a Linux Space pairs a Windows Computer, whose Workspace starts with a
/// drive letter or a UNC share.
pub(super) fn is_absolute_path(value: &str) -> bool {
    if value.starts_with('/') || value.starts_with(r"\\") {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

/// Returns whether a pairing field is usable: bounded, non-empty, no controls.
///
/// Pairing is the only unauthenticated write, and both values reach a terminal
/// and the record: a newline or an ANSI escape could forge either. The refusal
/// never echoes the value back.
fn is_pairing_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PAIRING_FIELD_BYTES
        && !value.chars().any(char::is_control)
}

/// Returns whether a value is a 32-byte URL-safe base64 secret.
fn is_pairing_secret(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Decodes one base64url SHA-256 digest a CLI sent at device-login start.
fn pairing_hash(value: &str) -> Option<Vec<u8>> {
    if !is_pairing_secret(value) {
        return None;
    }
    URL_SAFE_NO_PAD.decode(value).ok()
}

/// Returns whether a value has the shape of a device identifier this Space
/// issues: 16 random bytes in URL-safe base64.
fn is_pairing_device(value: &str) -> bool {
    value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
}

#[derive(Deserialize)]
pub(super) struct PairPollRequest {
    secret: String,
}

/// What a machine learns when it polls its pairing.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum PairingReply {
    /// No User approved the machine yet.
    Pending,
    /// A User approved the machine and the Space made its Computer.
    Approved {
        /// The Computer the machine now controls.
        computer: Id,
    },
}

/// Answers a machine's pairing poll.
///
/// The poll is a POST: the polling secret is a secret, and a request line ends
/// up in proxy logs and browser history. A poll never changes the pairing.
pub(super) async fn computer_pair_poll(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    PathParams(device): PathParams<String>,
    Json(request): Json<PairPollRequest>,
) -> Result<Json<PairingReply>, ApiError> {
    // An unauthenticated poll reaches the database only when both values have
    // the shape this Space issued; a cheap refusal keeps junk from taking a
    // connection or a read.
    if !is_pairing_device(&device) || !is_pairing_secret(&request.secret) {
        return Err(ApiError::not_found("no such pairing"));
    }
    let source = proxy_config::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .device_polls
        .lock()
        .expect("device polls lock")
        .allows_poll(source)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing polls; slow down",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    match server
        .identity
        .pairing(&device, &request.secret)
        .await
        .map_err(identity_error)?
    {
        Some(PairingState::Pending) => Ok(Json(PairingReply::Pending)),
        Some(PairingState::Approved { computer }) => {
            // The token may be final while the record is not: the command that
            // claims the code finishes the token first and appends the Computer
            // second, so a crash in between rolls the token back. The machine
            // must keep polling until the record holds its Computer, or it
            // would save a pairing that the next start revokes.
            if !computer_is_recorded(&server, computer)? {
                return Ok(Json(PairingReply::Pending));
            }
            Ok(Json(PairingReply::Approved { computer }))
        }
        None => Err(ApiError::not_found("no such pairing")),
    }
}

#[derive(Deserialize)]
pub(super) struct DeviceLoginStartRequest {
    client: String,
    /// The CLI token's SHA-256 digest, base64url encoded.
    token_hash: String,
    /// The polling secret's SHA-256 digest, base64url encoded.
    poll_hash: String,
}

/// Starts a CLI device login.
///
/// The CLI generated its token and polling secret and keeps them; the Space
/// stores only their digests and answers with the device identifier it polls
/// by and the code a signed-in User enters.
pub(super) async fn device_login_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<DeviceLoginStartRequest>,
) -> Result<Json<Value>, ApiError> {
    let source = proxy_config::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    let client = request.client.trim();
    if !is_pairing_text(client) {
        return Err(ApiError::invalid_argument(
            "the client name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    let Some(token_hash) = pairing_hash(&request.token_hash) else {
        return Err(ApiError::invalid_argument(
            "token_hash must be the base64url SHA-256 digest of the CLI token",
        ));
    };
    let Some(poll_hash) = pairing_hash(&request.poll_hash) else {
        return Err(ApiError::invalid_argument(
            "poll_hash must be the base64url SHA-256 digest of the polling secret",
        ));
    };
    if !server.pairs.lock().expect("pair lock").allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing starts; wait a minute",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    let start = server
        .identity
        .begin_device_login(&source.to_string(), client, &token_hash, &poll_hash)
        .await
        .map_err(identity_error)?;

    Ok(Json(serde_json::json!({
        "device": start.device,
        "code": start.code,
        "expires_in": crate::identity::PAIRING_TTL_SECS,
        "interval": crate::identity::PAIRING_POLL_SECS,
    })))
}

#[derive(Deserialize)]
pub(super) struct DeviceLoginPollRequest {
    secret: String,
}

/// What a CLI learns when it polls its device login.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum DeviceLoginReply {
    /// No User approved this CLI yet.
    Pending,
    /// A User approved it; the CLI's own token is now a session.
    Approved {
        /// The account that approved the terminal.
        account: crate::identity::Account,
    },
}

/// Answers a CLI's device-login poll.
///
/// The poll is a POST: the polling secret is a secret, and a request line ends
/// up in proxy logs and browser history. A poll never changes the login.
pub(super) async fn device_login_poll(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    PathParams(device): PathParams<String>,
    Json(request): Json<DeviceLoginPollRequest>,
) -> Result<Json<DeviceLoginReply>, ApiError> {
    if !is_pairing_device(&device) || !is_pairing_secret(&request.secret) {
        return Err(ApiError::not_found("no such device login"));
    }
    let source = proxy_config::client_ip(source.ip(), &headers, server.trusted_proxies.as_ref());
    if !server
        .device_polls
        .lock()
        .expect("device polls lock")
        .allows_poll(source)
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many device-login polls; slow down",
        ));
    }
    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;
    match server
        .identity
        .device_login(&device, &request.secret)
        .await
        .map_err(identity_error)?
    {
        Some(crate::identity::DeviceLoginState::Pending) => Ok(Json(DeviceLoginReply::Pending)),
        Some(crate::identity::DeviceLoginState::Approved { account }) => {
            Ok(Json(DeviceLoginReply::Approved { account }))
        }
        None => Err(ApiError::not_found("no such device login")),
    }
}

#[derive(Serialize)]
pub(super) struct LocalTicketBody {
    ticket: String,
}

/// Issues a local ticket to a signed-in User.
///
/// This is the CLI-credential fallback for `neha computer pair`: the ticket
/// stays in the response and is never written to the Space's home.
pub(super) async fn computer_ticket(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Authed { account, .. }: Authed,
) -> Result<Json<LocalTicketBody>, ApiError> {
    local_ticket_only(&server, peer, &headers)?;
    let ticket = ticket::issue(&server.identity, account.id)
        .await
        .map_err(ticket_error)?;

    Ok(Json(LocalTicketBody { ticket }))
}

#[derive(Deserialize)]
pub(super) struct PairTicketRequest {
    ticket: String,
}

#[derive(Serialize)]
pub(super) struct PairedComputerBody {
    computer: Id,
    credential: String,
}

/// Exchanges a local ticket for a Computer and its credential.
///
/// The endpoint needs no login: the ticket is the credential, it works once,
/// and it belongs to one start of the Space. Attempts are counted per source
/// address so an unauthenticated caller cannot churn tickets or Computers.
pub(super) async fn computer_pair(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PairTicketRequest>,
) -> Result<Json<PairedComputerBody>, ApiError> {
    // The ticket belongs to the Space's own machine: this route counts its
    // attempts by the direct TCP peer and never reads a forwarded header.
    local_ticket_only(&server, source, &headers)?;
    if !server.pairs.lock().expect("pair lock").allows(source.ip()) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing attempts",
        ));
    }
    let start_ticket = server
        .start_ticket
        .lock()
        .expect("start ticket lock")
        .clone();
    let owner = ticket::claim(&server.identity, start_ticket.as_ref(), &request.ticket)
        .await
        .map_err(ticket_error)?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the ticket is not valid",
            )
        })?;

    // The credential is recorded before the Computer, so a machine never gets
    // a working token for a Computer the record refuses. A failed append rolls
    // the token back before the answer.
    let computer = Id::new();
    let credential = ticket::secret();
    server
        .identity
        .record_computer_token(computer, &credential)
        .await
        .map_err(identity_error)?;
    let draft = EventDraft::new(
        EventKind::ComputerCreated,
        Author::User(owner),
        serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": "local",
            "workspace": "",
        }),
    );
    let appended = match server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("computer.pair:{computer}"),
            vec![draft],
        ))
        .await
    {
        Ok(appended) => appended,
        Err(error) => {
            if let Err(cleanup) = server.identity.forget_computer_token(&credential).await {
                // The start-up reconciliation removes the orphan; report it
                // now so a failure to roll back is visible.
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.pairing.rollback.failed",
                    computer_id = %computer,
                    error_message = scrub_error(&cleanup.to_string()).as_str(),
                    "cannot roll back a pairing token"
                );
            }
            return Err(ApiError::internal(error.to_string()));
        }
    };
    {
        let mut state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("the Space state is locked"))?;
        for event in &appended.events {
            state
                .apply(event)
                .map_err(|error| ApiError::internal(error.to_string()))?;
        }
    }
    broadcast(&server, &appended.events);

    Ok(Json(PairedComputerBody {
        computer,
        credential,
    }))
}

/// Maps a ticket failure to an API error.
fn ticket_error(error: TicketError) -> ApiError {
    match error {
        TicketError::Identity(error) => identity_error(error),
        TicketError::Io(_) | TicketError::Corrupt(_) => ApiError::internal(error.to_string()),
    }
}

/// Whether the record holds this Computer.
///
/// The pairing poll and the channel handshake both need the answer: the token
/// is finished before `ComputerCreated` is appended, so anything that trusts
/// the token alone could hand a machine a pairing the next start's
/// reconciliation rolls back.
pub(super) fn computer_is_recorded(server: &SpaceServer, computer: Id) -> Result<bool, ApiError> {
    let state = server
        .state
        .lock()
        .map_err(|_| ApiError::internal("the Space state is locked"))?;

    Ok(state.computers.contains_key(&computer))
}

/// The Space's memory of pairing attempts that are running or failed.
///
/// A pairing code is cheap to guess at if a caller may fire attempts in
/// parallel: two connections could both read a count below the limit and both
/// proceed. An attempt therefore takes its place before any asynchronous work
/// starts, and releases it once the attempt ends. Only failed attempts stay
/// counted for the window; a success frees its place at once.
///
/// The book lives in memory, so it resets when the Space restarts. Each
/// account has its own count; unrelated accounts never block one another.
#[derive(Default)]
pub struct PairingAttempts {
    /// Attempts that started and have not settle()d yet, by account.
    running: HashMap<Id, Vec<Instant>>,
    /// Failed attempts by account, inside the window.
    failures: HashMap<Id, Vec<Instant>>,
}

impl PairingAttempts {
    /// Takes one attempt place for an account before its lookup runs.
    ///
    /// Returns `false` when the account already has a full window of attempts
    /// or failed ones. The caller must call [`settle`](Self::settle) whatever
    /// the attempt's outcome, or its place stays taken until the window moves.
    pub(crate) fn reserve(&mut self, account: Id) -> bool {
        self.prune();
        let attempts = self.failures.get(&account).map_or(0, Vec::len)
            + self.running.get(&account).map_or(0, Vec::len);
        if attempts >= PAIRING_ATTEMPTS {
            return false;
        }
        self.running
            .entry(account)
            .or_default()
            .push(Instant::now());

        true
    }

    /// Releases the place [`reserve`](Self::reserve) took.
    ///
    /// A failed attempt stays counted for the window; a successful one or one
    /// whose lookup failed for a reason the User did not cause frees the place.
    pub(crate) fn settle(&mut self, account: Id, failed: bool) {
        if let Some(running) = self.running.get_mut(&account) {
            running.pop();
            if running.is_empty() {
                self.running.remove(&account);
            }
        }
        if failed {
            self.failures
                .entry(account)
                .or_default()
                .push(Instant::now());
        }
    }

    /// Drops attempts and failures that aged out of their window.
    fn prune(&mut self) {
        let now = Instant::now();
        self.running.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
        self.failures.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
    }
}
