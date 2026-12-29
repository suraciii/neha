//! One-way, single-use Computer pairing tokens.
//!
//! A signed-in User mints a short-lived token for another machine; the token
//! is shown once and only its digest is kept, in memory, for ten minutes. The
//! machine that holds the token exchanges it for a Local Computer and a
//! credential it generated itself. The Space records that credential's digest
//! beside the Computer, so a retry after a lost answer finds the Computer it
//! already made instead of making a second one.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::{ConnectInfo, Json, OriginalUri, State};
use axum::http::{HeaderMap, Method, StatusCode};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha_record_sql::store::AppendRequest;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;

use crate::identity::{IdentityError, digest, ticket};
use crate::server::pairing::{is_pairing_secret, is_pairing_text};
use crate::server::{ApiError, Authed, SpaceServer, identity_error};

/// How long a pairing token works, in seconds.
pub(crate) const PAIR_TOKEN_TTL_SECS: u64 = 600;

/// The most pairing tokens one Space remembers at once.
const MAX_PAIR_TOKENS: usize = 64;

/// The most pairing tokens one User may hold at once.
const MAX_PAIR_TOKENS_PER_OWNER: usize = 8;

/// One token's state inside the Space's memory.
#[derive(Clone)]
enum PairTokenState {
    /// No machine has exchanged the token yet.
    Ready,
    /// One machine is exchanging the token. A matching retry may read its
    /// result; any other caller is refused.
    Claimed {
        /// The idempotency key the machine sent with the token.
        request_id: String,
        /// The digest of the credential the machine generated.
        credential_hash: [u8; 32],
        /// The Local Computer the exchange recorded, once it landed.
        computer: Option<Id>,
    },
}

/// One live pairing token, stored by digest only.
#[derive(Clone)]
struct PairTokenEntry {
    /// SHA-256 of the token a User copies.
    digest: [u8; 32],
    /// The User who minted the token.
    owner: Id,
    /// The Computer name the minting User chose, when they named one.
    name: Option<String>,
    /// The wall-clock instant, in microseconds, the token stops working.
    expires_at: i64,
    /// Creation order, for bounded eviction.
    sequence: u64,
    /// Whether a machine has exchanged the token.
    state: PairTokenState,
}

/// The Space's live pairing tokens.
///
/// The book lives in memory, so a restart forgets tokens that have not been
/// exchanged yet; the ten-minute life is shorter than a ticket's, and the
/// User can mint another. A Computer that already exists is still found by
/// its credential's digest in the identity store, so a retry after a lost
/// answer does not depend on this book surviving.
pub(crate) struct PairTokens {
    inner: Mutex<PairTokenInner>,
}

#[derive(Default)]
struct PairTokenInner {
    entries: Vec<PairTokenEntry>,
    next_sequence: u64,
}

/// What minting a pairing token returns to its caller.
pub(crate) struct IssuedPairToken {
    /// The token the machine pastes. Shown once, never stored.
    pub token: String,
}

/// What looking a token up found.
enum ClaimOutcome {
    /// The token is valid and now belongs to the caller's exchange.
    Claimed {
        /// The User who minted the token.
        owner: Id,
        /// The preset Computer name, when one was given.
        name: Option<String>,
    },
    /// The same machine already exchanged this token; replay its Computer.
    AlreadyRedeemed(Id),
    /// Unknown, expired, or claimed by another exchange.
    Invalid,
}

impl Default for PairTokens {
    fn default() -> Self {
        Self {
            inner: Mutex::new(PairTokenInner::default()),
        }
    }
}

impl PairTokens {
    /// Mints one token for `owner` at `now`.
    ///
    /// A token a machine already claimed stays live until it expires: a job
    /// waiting for the Computer it recorded reads it from here. When the live
    /// set is full of claimed tokens, minting fails instead of dropping one.
    pub(crate) fn issue(
        &self,
        owner: Id,
        name: Option<String>,
        now: i64,
    ) -> Result<IssuedPairToken, ApiError> {
        let token = ticket::secret();
        let digest = digest(&token);
        let expires_at = now.saturating_add(
            i64::try_from(PAIR_TOKEN_TTL_SECS.saturating_mul(1_000_000)).unwrap_or(i64::MAX),
        );
        let mut inner = self.inner.lock().expect("pair token lock");
        inner.prune(now);
        // A User may hold a bounded set of live tokens (ready and claimed).
        // A full set replaces its oldest unclaimed token; a claimed token is
        // never evicted, so a set made only of claimed tokens refuses a new
        // mint instead of dropping one a job is waiting on.
        while inner
            .entries
            .iter()
            .filter(|entry| entry.owner == owner)
            .count()
            >= MAX_PAIR_TOKENS_PER_OWNER
        {
            let Some(oldest) = inner
                .entries
                .iter()
                .filter(|entry| {
                    entry.owner == owner && matches!(entry.state, PairTokenState::Ready)
                })
                .min_by_key(|entry| entry.sequence)
                .map(|entry| entry.sequence)
            else {
                return Err(too_many_tokens());
            };
            inner.entries.retain(|entry| entry.sequence != oldest);
        }
        // Claimed tokens also count against the Space's bound; a Space full of
        // claimed tokens refuses a new mint until one expires.
        while inner.entries.len() >= MAX_PAIR_TOKENS {
            let Some(oldest) = inner
                .entries
                .iter()
                .filter(|entry| matches!(entry.state, PairTokenState::Ready))
                .min_by_key(|entry| entry.sequence)
                .map(|entry| entry.sequence)
            else {
                return Err(too_many_tokens());
            };
            inner.entries.retain(|entry| entry.sequence != oldest);
        }
        inner.next_sequence = inner.next_sequence.wrapping_add(1);
        let sequence = inner.next_sequence;
        inner.entries.push(PairTokenEntry {
            digest,
            owner,
            name,
            expires_at,
            sequence,
            state: PairTokenState::Ready,
        });

        Ok(IssuedPairToken { token })
    }

    /// Claims the token with `digest` for one exchange.
    ///
    /// The lookup compares every live digest in constant time, so it does not
    /// reveal which token, if any, matched. A matching retry reads the result
    /// the first exchange recorded; a different exchange is refused.
    fn claim(
        &self,
        digest: &[u8; 32],
        request_id: &str,
        credential_hash: &[u8; 32],
        now: i64,
    ) -> ClaimOutcome {
        let mut inner = self.inner.lock().expect("pair token lock");
        inner.prune(now);
        let mut matched = None;
        for (index, entry) in inner.entries.iter().enumerate() {
            if bool::from(entry.digest.ct_eq(digest)) {
                matched = Some(index);
            }
        }
        let Some(index) = matched else {
            return ClaimOutcome::Invalid;
        };
        let entry = &inner.entries[index];
        if now >= entry.expires_at {
            inner.entries.remove(index);
            return ClaimOutcome::Invalid;
        }
        match &entry.state {
            PairTokenState::Ready => {
                let owner = entry.owner;
                let name = entry.name.clone();
                inner.entries[index].state = PairTokenState::Claimed {
                    request_id: request_id.to_owned(),
                    credential_hash: *credential_hash,
                    computer: None,
                };
                ClaimOutcome::Claimed { owner, name }
            }
            PairTokenState::Claimed {
                request_id: existing_request,
                credential_hash: existing_credential,
                computer,
            } => {
                if existing_request == request_id
                    && bool::from(existing_credential.ct_eq(credential_hash))
                    && let Some(computer) = computer
                {
                    ClaimOutcome::AlreadyRedeemed(*computer)
                } else {
                    ClaimOutcome::Invalid
                }
            }
        }
    }

    /// Puts a claimed token back so the machine may retry after a failure.
    fn release(&self, digest: &[u8; 32]) {
        let mut inner = self.inner.lock().expect("pair token lock");
        let Some(matched) = inner
            .entries
            .iter_mut()
            .find(|entry| bool::from(entry.digest.ct_eq(digest)))
        else {
            return;
        };
        if matches!(
            matched.state,
            PairTokenState::Claimed { computer: None, .. }
        ) {
            matched.state = PairTokenState::Ready;
        }
    }

    /// Records the Computer one exchange created.
    fn complete(&self, digest: &[u8; 32], computer: Id) {
        let mut inner = self.inner.lock().expect("pair token lock");
        let Some(entry) = inner
            .entries
            .iter_mut()
            .find(|entry| bool::from(entry.digest.ct_eq(digest)))
        else {
            return;
        };
        if let PairTokenState::Claimed { computer: slot, .. } = &mut entry.state {
            *slot = Some(computer);
        }
    }

    /// Returns the Computer the token with this plaintext created, when one
    /// exchange already recorded it.
    pub(crate) fn redeemed_computer(&self, token: &str) -> Option<Id> {
        let digest = digest(token);
        let inner = self.inner.lock().expect("pair token lock");
        let mut matched = None;
        for entry in &inner.entries {
            if bool::from(entry.digest.ct_eq(&digest)) {
                matched = Some(entry);
            }
        }
        match matched.map(|entry| &entry.state) {
            Some(PairTokenState::Claimed {
                computer: Some(computer),
                ..
            }) => Some(*computer),
            _ => None,
        }
    }
}

impl PairTokenInner {
    /// Removes every token whose life is over.
    fn prune(&mut self, now: i64) {
        self.entries.retain(|entry| entry.expires_at > now);
    }
}

/// Restores a claimed token when an exchange fails or is dropped.
struct ClaimGuard<'a> {
    tokens: &'a PairTokens,
    digest: [u8; 32],
    committed: bool,
}

impl ClaimGuard<'_> {
    /// Keeps the claim: a Computer was recorded.
    fn commit(&mut self, computer: Id) {
        self.tokens.complete(&self.digest, computer);
        self.committed = true;
    }
}

impl Drop for ClaimGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.tokens.release(&self.digest);
        }
    }
}

#[derive(Deserialize)]
pub(super) struct PairTokenCreateRequest {
    /// The Computer name the minting User wants; the token carries it to the
    /// machine that redeems it.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Serialize)]
pub(super) struct PairTokenCreatedBody {
    token: String,
    expires_in: u64,
}

/// Mints a one-way pairing token for a signed-in User.
pub(super) async fn computer_pair_token_create(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    Json(request): Json<PairTokenCreateRequest>,
) -> Result<Json<PairTokenCreatedBody>, ApiError> {
    let name = request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if let Some(name) = name
        && !is_pairing_text(name)
    {
        return Err(ApiError::invalid_argument(
            "the machine name is not usable: it must be at most 256 bytes and carry no control characters",
        ));
    }
    let now = server.expiry.clock().now().as_microseconds();
    let issued = server
        .pair_tokens
        .issue(account.id, name.map(str::to_owned), now)?;

    Ok(Json(PairTokenCreatedBody {
        token: issued.token,
        expires_in: PAIR_TOKEN_TTL_SECS,
    }))
}

#[derive(Deserialize)]
pub(super) struct PairTokenRedeemRequest {
    token: String,
    request_id: String,
    credential: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    workspace: Option<String>,
}

#[derive(Serialize)]
pub(super) struct PairTokenRedeemedBody {
    computer: Id,
}

/// Exchanges a one-way pairing token for a Local Computer.
///
/// The endpoint needs no login: the token is the credential, it works once,
/// and it names the User who minted it. The machine sends its own new
/// credential so the Space stores only its digest; a retry after a lost answer
/// finds the Computer through that digest instead of minting a second one.
pub(super) async fn computer_pair_token_redeem(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PairTokenRedeemRequest>,
) -> Result<Json<PairTokenRedeemedBody>, ApiError> {
    if !is_pairing_secret(&request.credential) {
        return Err(ApiError::invalid_argument(
            "the credential must be 32 bytes of URL-safe base64",
        ));
    }
    if !is_request_id(&request.request_id) {
        return Err(ApiError::invalid_argument(
            "the request id must be 1 to 128 bytes and carry no control characters",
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
    let workspace = match request.workspace.as_deref() {
        Some(text) if !text.trim().is_empty() => Some(
            crate::commands::computers::normalize_pairing_workspace(text)?,
        ),
        _ => None,
    };
    // A malformed token cannot match any minted token; refusing it before the
    // lookup keeps junk from taking a connection, and the message is the one
    // every refused token gets.
    if !is_pairing_secret(&request.token) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            invalid_token_message(),
        ));
    }
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    if !server.pairs.lock().expect("pair lock").allows(source) {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many pairing attempts; wait a minute and try again",
        ));
    }

    // A machine that already holds a Computer with this credential is
    // replaying a request whose answer it lost. Its secret proves the
    // identity, so the answer is the Computer the Space already recorded.
    if let Some(computer) = recorded_computer(&server, &request.credential).await?
        && crate::server::pairing::computer_is_recorded(&server, computer)?
    {
        return Ok(Json(PairTokenRedeemedBody { computer }));
    }

    // One exchange at a time: two machines holding the same token must not
    // both reach the creation step.
    let _redeem = server.pair_redeem.lock().await;
    if let Some(computer) = recorded_computer(&server, &request.credential).await?
        && crate::server::pairing::computer_is_recorded(&server, computer)?
    {
        return Ok(Json(PairTokenRedeemedBody { computer }));
    }

    let _permit = server
        .pair_work
        .try_acquire()
        .map_err(|_| ApiError::unavailable("the Space is busy with pairing; try again"))?;

    let token_digest = digest(&request.token);
    let credential_hash = digest(&request.credential);
    let now = server.expiry.clock().now().as_microseconds();
    let claimed =
        server
            .pair_tokens
            .claim(&token_digest, &request.request_id, &credential_hash, now);
    let (owner, preset_name) = match claimed {
        ClaimOutcome::Claimed { owner, name } => (owner, name),
        ClaimOutcome::AlreadyRedeemed(computer) => {
            // The claimed entry names the Computer this exchange recorded,
            // but the owner may have revoked or deleted it in the meantime.
            // Replay the answer only while that credential still belongs to
            // the recorded Computer; otherwise the spent token stays refused.
            let still_valid = recorded_computer(&server, &request.credential).await?
                == Some(computer)
                && crate::server::pairing::computer_is_recorded(&server, computer)?;
            if still_valid {
                return Ok(Json(PairTokenRedeemedBody { computer }));
            }
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                invalid_token_message(),
            ));
        }
        ClaimOutcome::Invalid => {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                invalid_token_message(),
            ));
        }
    };
    let mut claim = ClaimGuard {
        tokens: &server.pair_tokens,
        digest: token_digest,
        committed: false,
    };

    let computer = record_paired_computer(
        &server,
        owner,
        &request.credential,
        preset_name.or_else(|| requested_name.map(str::to_owned)),
        workspace,
        Some(&mut claim),
    )
    .await?;

    Ok(Json(PairTokenRedeemedBody { computer }))
}

/// Records one Computer paired by a self-hosted direct code.
///
/// The direct code has already been verified by the P2P listener, so there is
/// no one-time-token claim to commit; the machine credential still makes a
/// retry idempotent through the normal pairing path.
pub(crate) async fn record_direct_computer(
    server: &Arc<SpaceServer>,
    owner: Id,
    credential: &str,
    name: Option<String>,
    workspace: Option<String>,
) -> Result<Id, ApiError> {
    record_paired_computer(server, owner, credential, name, workspace, None).await
}

fn invalid_token_message() -> &'static str {
    "the pairing token is not valid or has expired"
}

/// The refusal when the live token set is full of claimed tokens.
fn too_many_tokens() -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
        "too many pairing tokens are waiting; use one or wait for it to expire",
    )
}

/// Returns whether a value has the shape of a client-chosen request id.
fn is_request_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

/// Returns the Computer a final credential already belongs to.
async fn recorded_computer(server: &SpaceServer, credential: &str) -> Result<Option<Id>, ApiError> {
    server
        .identity
        .authenticate_computer(credential)
        .await
        .map_err(identity_error)
}

/// Records a new Local Computer for the User who minted the token.
async fn record_paired_computer(
    server: &Arc<SpaceServer>,
    owner: Id,
    credential: &str,
    name: Option<String>,
    workspace: Option<String>,
    claim: Option<&mut ClaimGuard<'_>>,
) -> Result<Id, ApiError> {
    let context = server.command_context();
    // Pairing writes a Computer and its credential, so it crosses the same
    // write gate as the command surface: an inactive owner refuses the token
    // before anything is recorded.
    crate::commands::admit_write_gate(&context, owner, true).await?;
    let account = server
        .identity
        .account_by_id(owner)
        .await
        .map_err(identity_error)?;
    // Hold the revocation gate first, then the assignment lock, in the one
    // order a revoke and the initial-Bot offer take them. A credential this
    // token replaces must not keep a channel open; a racing offer sees the
    // Computer this pairing records.
    let revoking = context.links().lock_revocations().await;
    let assignment = context.locks().computer_assignments().await;
    let computer = Id::new();
    server
        .identity
        .record_computer_token(computer, credential)
        .await
        .map_err(|error| match error {
            IdentityError::TokenTaken => {
                ApiError::invalid_argument("the credential is already in use")
            }
            other => identity_error(other),
        })?;
    let mut record = serde_json::json!({
        "computer": computer,
        "owner": owner,
        "kind": "local",
        "workspace": workspace.unwrap_or_default(),
    });
    if let Some(name) = name {
        record["name"] = serde_json::json!(name);
    }
    let draft = EventDraft::new(EventKind::ComputerCreated, Author::User(owner), record);
    match server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("computer.pair-token:{computer}"),
            vec![draft],
        ))
        .await
    {
        Ok(_) => {}
        Err(error) => {
            if !error.is_fatal()
                && let Err(cleanup) = server.identity.forget_computer_token(credential).await
            {
                tracing::error!(
                    target: "neha::computer",
                    event = "computer.tokens.redeem.rollback.failed",
                    computer_id = %computer,
                    error_message = neha::diagnostics::scrub_error(&cleanup.to_string()).as_str(),
                    "cannot roll back a pairing token"
                );
            }
            return Err(crate::commands::store_error(error));
        }
    }
    // The record now names this Computer, so a retry must find it here even
    // if a later step fails; the token is spent from this point on.
    if let Some(claim) = claim {
        claim.commit(computer);
    }
    drop(assignment);
    if !context.links().forget(computer).await {
        return Err(ApiError::internal(
            "the Computer's channel did not stop; try pairing again",
        ));
    }
    drop(revoking);
    if let Some(account) = &account
        && let Err(error) =
            crate::commands::ensure_primary_bot(&context.workspace_env(), account).await
    {
        tracing::warn!(
            target: "neha::computer",
            event = "primary_bot.offer_failed",
            "the initial Bot offer failed after pairing a Computer: {error}"
        );
    }

    Ok(computer)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    #[test]
    fn a_claimed_token_survives_capacity_churn() {
        let tokens = PairTokens::default();
        let owner = Id::new();
        let first = tokens.issue(owner, None, NOW).unwrap().token;
        assert!(matches!(
            tokens.claim(&digest(&first), "request-1", &[1_u8; 32], NOW),
            ClaimOutcome::Claimed { .. }
        ));
        let computer = Id::new();
        tokens.complete(&digest(&first), computer);

        for offset in 0..10 {
            let issued = tokens
                .issue(owner, None, NOW + offset)
                .expect("a ready token is evicted instead of the claimed one");
            assert_ne!(issued.token, first);
        }

        assert_eq!(tokens.redeemed_computer(&first), Some(computer));
    }

    /// Issues, claims, and completes `count` tokens for one owner.
    fn hold_all(tokens: &PairTokens, owner: Id, offset: usize, count: usize) -> Vec<(String, Id)> {
        let mut held = Vec::new();
        for index in 0..count {
            let issued = tokens.issue(owner, None, NOW).unwrap();
            let request_id = format!("request-{offset}-{index}");
            let hash = [u8::try_from((offset + index) % 251).unwrap_or(1); 32];
            assert!(matches!(
                tokens.claim(&digest(&issued.token), &request_id, &hash, NOW),
                ClaimOutcome::Claimed { .. }
            ));
            let computer = Id::new();
            tokens.complete(&digest(&issued.token), computer);
            held.push((issued.token, computer));
        }
        held
    }

    #[test]
    fn capacity_refuses_new_tokens_instead_of_dropping_claimed_ones() {
        let tokens = PairTokens::default();
        let owner = Id::new();
        let mut held = hold_all(&tokens, owner, 0, MAX_PAIR_TOKENS_PER_OWNER);
        assert!(
            tokens.issue(owner, None, NOW).is_err(),
            "a full per-owner set of claimed tokens refuses a new token instead of dropping one"
        );

        // Fill the global table with claimed tokens from other owners.
        for owner_index in 1..(MAX_PAIR_TOKENS / MAX_PAIR_TOKENS_PER_OWNER) {
            let other = Id::new();
            held.extend(hold_all(
                &tokens,
                other,
                owner_index * MAX_PAIR_TOKENS_PER_OWNER,
                MAX_PAIR_TOKENS_PER_OWNER,
            ));
        }
        assert_eq!(held.len(), MAX_PAIR_TOKENS);
        let fresh = Id::new();
        assert!(
            tokens.issue(fresh, None, NOW).is_err(),
            "a full Space of claimed tokens refuses a new token instead of dropping one"
        );
        for (token, computer) in held {
            assert_eq!(tokens.redeemed_computer(&token), Some(computer));
        }
    }
}
