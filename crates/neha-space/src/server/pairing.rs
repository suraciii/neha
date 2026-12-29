//! Computer pairing and local tickets.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Extension;
use axum::extract::{ConnectInfo, Json, OriginalUri, Path as PathParams, State};
use axum::http::{HeaderMap, Method, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::identity::PairingState;
use crate::identity::ticket::{self, TicketError};
use neha::diagnostics::scrub_error;
use neha_record_sql::store::AppendRequest;

use super::proxy::local_ticket_only;
use super::{ApiError, Authed, SpaceServer, identity_error};

/// How many anonymous pairing requests may wait on the record at once.
///
/// Starts are rare and polls are cheap; the bound protects the record's
/// connections from an unauthenticated queue while allowing normal polling.
pub(super) const ANONYMOUS_PAIR_PERMITS: usize = 8;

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
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PairStartRequest>,
) -> Result<Json<Value>, ApiError> {
    // The start is unauthenticated, so its per-source bound must count the
    // browser or machine a trusted proxy forwards for, not the proxy.
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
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
    // Windows canonicalizes a directory with a verbatim `\\?\` prefix; the
    // machine and the record use the drive-letter spelling of the same path.
    let workspace = request.workspace.as_str();
    let workspace = workspace.strip_prefix(r"\\?\").unwrap_or(workspace);
    if !is_pairing_text(workspace) {
        return Err(ApiError::invalid_argument(
            "the working directory is not usable: it must be an absolute path of at most 256 bytes with no control characters",
        ));
    }
    let workspace = crate::commands::computers::normalize_pairing_workspace(workspace)?;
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
            &workspace,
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
#[cfg(test)]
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
pub(super) fn is_pairing_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PAIRING_FIELD_BYTES
        && !value.chars().any(char::is_control)
}

/// Returns whether a value is a 32-byte URL-safe base64 secret.
pub(super) fn is_pairing_secret(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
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
    method: Method,
    OriginalUri(uri): OriginalUri,
    PathParams(device): PathParams<String>,
    Json(request): Json<PairPollRequest>,
) -> Result<Json<PairingReply>, ApiError> {
    // An unauthenticated poll reaches the database only when both values have
    // the shape this Space issued; a cheap refusal keeps junk from taking a
    // connection or a read.
    if !is_pairing_device(&device) || !is_pairing_secret(&request.secret) {
        return Err(ApiError::not_found("no such pairing"));
    }
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    if !server
        .pair_polls
        .lock()
        .expect("pair polls lock")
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
    transport: Option<Extension<neha_net::peer::PeerTransport>>,
    headers: HeaderMap,
    Authed { account, .. }: Authed,
) -> Result<Json<LocalTicketBody>, ApiError> {
    if transport.is_some() {
        return Err(ApiError::forbidden(
            "the local Computer ticket is available only on the Space's machine",
        ));
    }
    local_ticket_only(&server, peer, &headers)?;
    let ticket = ticket::issue(&server.identity, account.id)
        .await
        .map_err(ticket_error)?;

    Ok(Json(LocalTicketBody { ticket }))
}

#[derive(Deserialize)]
pub(super) struct PairTicketRequest {
    ticket: String,
    /// The working directory the machine uses for this Space.
    ///
    /// The CLI names the directory it resolved (the saved one, an explicit
    /// `--working-dir`, or the platform default), so the record holds the real
    /// root instead of an empty placeholder. A request written before the
    /// field existed omits it and the record keeps its placeholder.
    #[serde(default)]
    workspace: Option<String>,
    /// The machine's own name, when it sent one. Older CLIs send none and the
    /// Computer keeps the default name.
    #[serde(default)]
    name: Option<String>,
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
    transport: Option<Extension<neha_net::peer::PeerTransport>>,
    headers: HeaderMap,
    Json(request): Json<PairTicketRequest>,
) -> Result<Json<PairedComputerBody>, ApiError> {
    if transport.is_some() {
        return Err(ApiError::forbidden(
            "the local Computer ticket is available only on the Space's machine",
        ));
    }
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
    let requested_name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(name) = requested_name
        && !is_pairing_text(name)
    {
        return Err(ApiError::invalid_argument(
            "the machine name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    // The ticket is single-use, so an unusable workspace is refused before the
    // claim: the machine keeps its ticket for the corrected request.
    let workspace = match request.workspace.as_deref() {
        Some(text) if !text.trim().is_empty() => Some(
            crate::commands::computers::normalize_pairing_workspace(text)?,
        ),
        _ => None,
    };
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

    // Pairing writes a Computer and its credential, so it crosses the same
    // write gate as the command surface: an inactive owner refuses the ticket
    // before anything is recorded.
    let context = server.command_context();
    crate::commands::admit_write_gate(&context, owner, true).await?;

    let account = server
        .identity
        .account_by_id(owner)
        .await
        .map_err(identity_error)?;
    // The initial-Bot offer reads the same default and writes a Computer under
    // the assignment lock. Holding both in the global order makes the two
    // orderings safe: a pairing that lands first is the Computer the offer
    // adopts, and an offer that lands first is the Computer this pairing
    // adopts. The revocation lock is taken first so replacing an already
    // connected machine's credential closes its old channel under the same
    // gate a revoke uses.
    let revoking = context.links().lock_revocations().await;
    let assignment = context.locks().computer_assignments().await;
    // A default Local Computer may already be recorded: a Local Space whose
    // Owner has no Hosted sandbox records this machine as their default so
    // Neha's Chat can start before any daemon pairs. The ticket attaches the
    // daemon to that same Computer, keeping its Bots, instead of minting a
    // second one that would leave them behind.
    let default_local = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("the Space state is locked"))?;
        state
            .computers
            .values()
            .find(|view| view.owner == owner && view.space && view.kind == "local")
            .map(|view| (view.id, view.working_dir.clone(), view.sharing))
    };
    let (computer, is_default) = match &default_local {
        Some((computer, _, _)) => (*computer, false),
        None => {
            // The first local ticket on a Local Deployment's machine becomes
            // the User's default Local Computer, so a later ticket resumes it
            // instead of leaving the Bots on an old record.
            let has_default = {
                let state = server
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("the Space state is locked"))?;
                state
                    .computers
                    .values()
                    .any(|view| view.owner == owner && view.space)
            };
            (
                Id::new(),
                !has_default
                    && context.deployment() == crate::config::DeploymentMode::Local
                    && account.as_ref().is_some_and(|account| account.role.owns())
                    // A Hosted Computer is the default whenever this Space can
                    // make one; a local ticket only becomes the default when
                    // it cannot.
                    && !context.hosted().can_create(context.local_hosted()),
            )
        }
    };
    let credential = ticket::secret();
    if default_local.is_some() {
        server
            .identity
            .replace_computer_token(computer, &credential)
            .await
            .map_err(identity_error)?;
    } else {
        // The credential is recorded before the Computer, so a machine never
        // gets a working token for a Computer the record refuses. A failed
        // append rolls the token back before the answer.
        server
            .identity
            .record_computer_token(computer, &credential)
            .await
            .map_err(identity_error)?;
        let mut record = serde_json::json!({
            "computer": computer,
            "owner": owner,
            "kind": "local",
            "workspace": workspace.clone().unwrap_or_default(),
        });
        // The default record keeps its generic name and Space flag; any other
        // pairing records the machine name it sent when it has one.
        if is_default {
            record["name"] = serde_json::json!("This computer");
            record["space"] = serde_json::json!(true);
        } else if let Some(name) = requested_name {
            record["name"] = serde_json::json!(name);
        }
        let draft = EventDraft::new(EventKind::ComputerCreated, Author::User(owner), record);
        match server
            .store
            .append(AppendRequest::new(
                Id::new(),
                format!("computer.pair:{computer}"),
                vec![draft],
            ))
            .await
        {
            Ok(_) => {}
            Err(error) => {
                if !error.is_fatal()
                    && let Err(cleanup) = server.identity.forget_computer_token(&credential).await
                {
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
                return Err(crate::commands::store_error(error));
            }
        }
    }
    // A default Local Computer recorded before the machine paired carries an
    // empty or older root. The pairing request now knows the real one: record
    // it so the machine and the Space agree before the daemon connects, and
    // keep a re-pair that names the same root quiet. This backfill applies to
    // the default Computer the pairing adopted, not only to a new record.
    if let Some((_, recorded_workspace, sharing)) = &default_local
        && let Some(workspace) = &workspace
        && workspace != recorded_workspace
    {
        let draft = EventDraft::new(
            EventKind::ComputerUpdated,
            Author::User(owner),
            serde_json::json!({
                "computer": computer,
                "sharing": sharing,
                "workspace": workspace,
            }),
        )
        .at_version(2);
        if let Err(error) = server
            .store
            .append(AppendRequest::new(
                Id::new(),
                format!("computer.pair.workspace:{computer}"),
                vec![draft],
            ))
            .await
        {
            return Err(crate::commands::store_error(error));
        }
    }
    // The Computer and its credential are committed; an offer that starts now
    // sees them. Release the assignment lock before waiting for a replaced
    // daemon's writer to stop.
    drop(assignment);
    // A replaced credential must not leave the old daemon authorized: close
    // its channel while the revocation gate still orders a racing handshake.
    if !context.links().forget(computer).await {
        return Err(ApiError::internal(
            "the Computer's channel did not stop; try pairing again",
        ));
    }
    drop(revoking);

    // A Local Space offers Neha on its default Local Computer before any daemon
    // pairs; when that offer could not run then, this pairing retries it so
    // live clients switch straight into Neha's Chat.
    if let Some(account) = &account
        && let Err(error) =
            crate::commands::ensure_primary_bot(&context.workspace_env(), account).await
    {
        tracing::warn!(
            target: "neha::computer",
            event = "primary_bot.offer_failed",
            "the initial Bot offer failed after local ticket pairing: {error}"
        );
    }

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
        .read()
        .map_err(|_| ApiError::internal("the Space state is locked"))?;

    Ok(state.computers.contains_key(&computer))
}
