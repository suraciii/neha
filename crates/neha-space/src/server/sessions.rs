//! Browser joins, login, logout, and the attempt budgets that protect them.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Json, OriginalUri, Path as PathParams, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::{TryRng as _, rngs::SysRng};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;
use tokio::sync::broadcast;

use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};

use crate::commands;
use crate::diagnostics::sanitize_value;
use crate::identity::{Account, IdentityError, Login, SessionClient, normalize_passkey_name};
use crate::store::{AppendRequest, Projection};

use super::{
    ApiError, Authed, SpaceServer, browser_request, identity_error, publish, session_client,
};

pub const LOGIN_ATTEMPTS: usize = 5;
const SOURCE_ATTEMPTS: usize = 20;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const LOGIN_NAMES: usize = 1024;

#[derive(Deserialize)]
pub(super) struct JoinRequest {
    secret: String,
    display_name: String,
    password: String,
    /// The kind of client joining; absent names an unknown client.
    #[serde(default)]
    kind: Option<String>,
    /// The name the client gives itself; absent names none.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct LoginRequest {
    display_name: String,
    /// The password; the second step of a sign-in carries a challenge
    /// instead, and the Space ignores the password there.
    #[serde(default)]
    password: Option<String>,
    /// The kind of client signing in; absent names an unknown client.
    #[serde(default)]
    kind: Option<String>,
    /// The name the client gives itself; absent names none.
    #[serde(default)]
    name: Option<String>,
    /// The challenge a password earned for an account with an Authenticator;
    /// with it, `totp` completes the sign-in.
    #[serde(default)]
    challenge: Option<String>,
    /// A code from the account's Authenticator.
    #[serde(default)]
    totp: Option<String>,
}

#[derive(Serialize)]
struct SessionResponse {
    token: String,
    account: Account,
}

/// Whether one revocation broadcast ends a socket's login.
///
/// A socket and a viewer both wait on the same broadcast, and both must answer
/// this the same way: a named revocation ends only that session, while a burst
/// the channel dropped is answered by the record instead of guessed.
pub(super) async fn revocation_ends(
    server: &Arc<SpaceServer>,
    account: Id,
    session: Id,
    revoked: Result<Id, broadcast::error::RecvError>,
) -> bool {
    match revoked {
        Ok(ended) => ended == session,
        Err(broadcast::error::RecvError::Lagged(_)) => !server
            .session_is_live(account, session)
            .await
            .unwrap_or(false),
        Err(broadcast::error::RecvError::Closed) => false,
    }
}

/// The event that admits a new User, and the state it projects.
///
/// The join records who joined before the invitation is finished; a crash
/// after this append is settled by the start-up repair.
pub(super) async fn append_join(server: &SpaceServer, account: &Account) -> Result<(), ApiError> {
    let joined = EventDraft::new(
        EventKind::UserJoined,
        Author::User(account.id),
        serde_json::json!({
            "display_name": account.display_name,
            "is_admin": account.is_admin,
        }),
    );
    let appended = server
        .store
        .append(AppendRequest::new(
            Id::new(),
            format!("join:{}", account.id),
            vec![joined],
        ))
        .await
        .map_err(|error| ApiError::internal(error.to_string()))?;
    // The projection holds the people a row can name by their display name.
    // The join has to reach it now, not only when a later start replays the
    // record.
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
    // A join is a space-level event: open clients must see the new User
    // without a reload, exactly as a command's events reach them.
    publish(server, &appended.events);

    Ok(())
}

pub(super) async fn join(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<JoinRequest>,
) -> Result<Response, ApiError> {
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    let display_name = request.display_name.clone();
    {
        // Count the attempt before the asynchronous work: two starts that both
        // pass the check would otherwise both run before either records.
        let mut joins = server.joins.lock().expect("join lock");
        if !joins.allows(&display_name, source) {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::RateLimited,
                "too many join attempts",
            ));
        }
        joins.record(&display_name, source);
    }
    match join_invited(&server, &headers, request).await {
        Ok(response) => {
            // A successful join is not a failed attempt.
            server
                .joins
                .lock()
                .expect("join lock")
                .release(&display_name, source);
            Ok(response)
        }
        Err(error) => Err(error),
    }
}

/// Creates the account a join admits, as the Owner or as an invited Member.
async fn join_invited(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
    request: JoinRequest,
) -> Result<Response, ApiError> {
    let browser = browser_request(server, headers);
    let client = session_client(
        browser,
        headers,
        request.kind.as_deref(),
        request.name.as_deref(),
    );
    let startup = server
        .invite
        .lock()
        .expect("invite lock")
        .as_ref()
        .is_some_and(|invite| invite.accepts(&request.secret));

    let (account, token) = if startup {
        let (account, token) = server
            .identity
            .create_owner_with(&request.display_name, &request.password, client.clone())
            .await
            .map_err(identity_error)?;
        if let Err(error) = append_join(server, &account).await {
            // The invitation was not consumed and the record took nothing, so
            // the account is rolled back and the link admits the User again.
            let _ = server.identity.forget_account(account.id).await;
            return Err(error);
        }
        server.consume_invite();
        (account, token)
    } else {
        // An invitation admits one User as a Member. The claim names the
        // account before it exists, so two joins that present one secret
        // cannot both take it.
        let id = Id::new();
        let claimed = server
            .identity
            .reserve_invitation(&request.secret, id)
            .await
            .map_err(identity_error)?;
        if !claimed {
            return Err(ApiError::not_found("this invitation is not usable"));
        }
        let created = server
            .identity
            .create_invited_with(id, &request.display_name, &request.password, client)
            .await;
        let (account, token) = match created {
            Ok(created) => created,
            Err(error) => {
                let _ = server.identity.release_invitation(id).await;
                return Err(identity_error(error));
            }
        };
        if let Err(error) = append_join(server, &account).await {
            let _ = server.identity.forget_account(account.id).await;
            let _ = server.identity.release_invitation(account.id).await;
            return Err(error);
        }
        if let Err(error) = server.identity.finalize_invitation(account.id).await {
            // The account and the record agree, so the join succeeded; the
            // pending row still names the account, and the next start drops
            // it. A link that cannot be finished now admits no one else.
            eprintln!("neha: cannot finish a used invitation: {error}");
        }
        (account, token)
    };

    // A Member who joins a Space that can already run a Bot finds a working
    // one instead of its first-run setup. The Owner's first join names no
    // default Model, so it creates nothing. The join is already recorded, so
    // an offer that cannot be written must not undo it: the client falls
    // back to setup.
    match commands::ensure_primary_bot(&server.command_context(), &account).await {
        Ok(Some(outcome)) => publish(server, &outcome.events),
        Ok(None) => {}
        Err(error) => {
            eprintln!(
                "neha: cannot create the first Bot for {}: {error}",
                account.id
            );
        }
    }

    let cookie = browser.then(|| server.session_headers(&token));
    let response = if browser {
        Json(account).into_response()
    } else {
        Json(SessionResponse { token, account }).into_response()
    };
    Ok(match cookie {
        Some(cookie) => (cookie, response).into_response(),
        None => response,
    })
}

pub(super) async fn login(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&request.display_name, source)
    {
        tracing::warn!(
            target: "neha::security",
            event = "security.rate_limited",
            operation = "login",
            ip = sanitize_value(&source.to_string()).as_str(),
            "sign-in attempts were rate-limited"
        );
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many sign-in attempts",
        ));
    }

    let browser = browser_request(&server, &headers);
    let client = session_client(
        browser,
        &headers,
        request.kind.as_deref(),
        request.name.as_deref(),
    );

    // The second step: a password earned this challenge, and the code
    // completes the sign-in. The challenge names the account and the client,
    // so the request needs neither a password nor a client of its own.
    if let Some(challenge) = request.challenge.as_deref() {
        return finish_login(&server, challenge, request.totp.as_deref(), source).await;
    }

    let Some(password) = request
        .password
        .as_deref()
        .filter(|password| !password.is_empty())
    else {
        return Err(missing_password());
    };
    match server
        .identity
        .login_with(&request.display_name, password, client.clone())
        .await
    {
        Ok(Login::Session { account, token }) => {
            Ok(session_answer(&server, account, token, browser).await)
        }
        Ok(Login::CodeRequired {
            account,
            password_hash,
            sealed,
        }) => {
            let challenge = server
                .authenticators
                .issue(account, client, password_hash, sealed)
                .await;
            Ok(Json(json!({ "mfa_required": true, "challenge": challenge })).into_response())
        }
        Err(IdentityError::InvalidCredentials) => {
            Err(sign_in_failed(&server, &request.display_name, source))
        }
        Err(error) => Err(identity_error(error)),
    }
}

/// The Space's passkey ceremonies, or the answer a Space without a public
/// HTTPS origin gives: a browser performs no ceremony on any other origin.
fn passkeys(server: &SpaceServer) -> Result<&crate::passkey::Passkeys, ApiError> {
    server
        .passkeys
        .as_ref()
        .ok_or_else(|| ApiError::not_found("this Space offers no passkey"))
}

/// The client a browser request names, as the session records it.
fn browser_session_client(session: &crate::identity::Session) -> SessionClient {
    SessionClient::new(&session.kind, &session.name)
}

/// Lists the passkeys the caller's account holds.
pub(super) async fn passkey_list(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
) -> Result<Json<Vec<crate::passkey::PasskeyView>>, ApiError> {
    let views = server
        .identity
        .passkey_views(account.id, session.id)
        .await
        .map_err(identity_error)?;

    Ok(Json(views))
}

/// Names one of the caller's passkeys.
#[derive(Deserialize)]
pub(super) struct PasskeyRename {
    name: String,
}

pub(super) async fn passkey_rename(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    PathParams(id): PathParams<String>,
    Json(request): Json<PasskeyRename>,
) -> Result<StatusCode, ApiError> {
    let Ok(credential_id) = URL_SAFE_NO_PAD.decode(&id) else {
        return Err(ApiError::not_found("no such passkey"));
    };
    let renamed = server
        .identity
        .rename_passkey(account.id, session.id, &credential_id, Some(&request.name))
        .await
        .map_err(identity_error)?;
    if !renamed {
        return Err(ApiError::not_found("no such passkey"));
    }

    Ok(StatusCode::NO_CONTENT)
}

/// Removes one of the caller's passkeys.
pub(super) async fn passkey_remove(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(id): PathParams<String>,
) -> Result<StatusCode, ApiError> {
    let Ok(credential_id) = URL_SAFE_NO_PAD.decode(&id) else {
        return Err(ApiError::not_found("no such passkey"));
    };
    let Some(ended) = server
        .identity
        .remove_passkey(account.id, &credential_id)
        .await
        .map_err(identity_error)?
    else {
        return Err(ApiError::not_found("no such passkey"));
    };
    // The devices that signed in with this credential stop acting now, not
    // when they next touch the Space.
    for id in ended {
        let _ = server.revocations.send(id);
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyOptions<T> {
    /// What the browser names this ceremony by when it answers.
    challenge: String,
    /// The options the browser hands to the authenticator.
    options: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyRegisterFinish {
    challenge: String,
    credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
    /// The optional name the User gives the credential. Older clients omit it.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyLoginStart {
    display_name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyLoginFinish {
    // The challenge names the account, so the body carries none: a sign-in
    // costs the same whichever name a client claims.
    challenge: String,
    credential: webauthn_rs::prelude::PublicKeyCredential,
}

/// Starts adding a passkey to the caller's account.
pub(super) async fn passkey_register_start(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::CreationChallengeResponse>>, ApiError> {
    let ceremonies = passkeys(&server)?;
    let rows = server
        .identity
        .passkeys(account.id)
        .await
        .map_err(identity_error)?;
    let existing: Vec<Vec<u8>> = rows.into_iter().map(|(id, _, _)| id).collect();
    let (challenge, options) = ceremonies
        .start_registration(&account, &browser_session_client(&session), &existing)
        .await
        .map_err(passkey_error)?;

    Ok(Json(PasskeyOptions { challenge, options }))
}

/// Stores the credential the authenticator made.
pub(super) async fn passkey_register_finish(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, session }: Authed,
    Json(request): Json<PasskeyRegisterFinish>,
) -> Result<Json<crate::passkey::PasskeyView>, ApiError> {
    let name = normalize_passkey_name(request.name.as_deref()).map_err(identity_error)?;
    let ceremonies = passkeys(&server)?;
    let passkey = ceremonies
        .finish_registration(
            &request.challenge,
            account.id,
            &browser_session_client(&session),
            &request.credential,
        )
        .await
        .map_err(passkey_error)?;
    let credential_id = passkey.cred_id().to_vec();
    let state = serde_json::to_string(&passkey)
        .map_err(|_| ApiError::internal("the passkey cannot be stored"))?;
    // The insert names the session that authorized the request, so a session
    // revoked while the ceremony ran adds nothing, and it answers the
    // timestamp the row holds.
    let created_at = server
        .identity
        .add_passkey(
            account.id,
            session.id,
            &credential_id,
            &state,
            name.as_deref(),
        )
        .await
        .map_err(|error| match error {
            IdentityError::PasskeyTaken => ApiError::conflict("that passkey is already registered"),
            IdentityError::PasskeyLimit => {
                ApiError::conflict("this account holds as many passkeys as it may")
            }
            IdentityError::SessionEnded => ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "this session was removed",
            ),
            error => identity_error(error),
        })?;

    Ok(Json(crate::passkey::PasskeyView {
        id: URL_SAFE_NO_PAD.encode(&credential_id),
        created_at,
        name,
        current_session: false,
        session_count: 0,
    }))
}

/// Starts signing an account in with one of its passkeys.
pub(super) async fn passkey_login_start(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginStart>,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::RequestChallengeResponse>>, ApiError> {
    let ceremonies = passkeys(&server)?;
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&request.display_name, source)
    {
        return Err(too_many_attempts());
    }
    let client = session_client(browser_request(&server, &headers), &headers, None, None);
    let Some((account, passkeys)) = account_passkeys(&server, &request.display_name).await? else {
        return Err(sign_in_failed(&server, &request.display_name, source));
    };
    let (challenge, options) = ceremonies
        .start_authentication(&account, &passkeys, &client)
        .await
        .map_err(|error| match error {
            // A full table is capacity, not a wrong password: it spends no
            // sign-in budget and says when to retry.
            crate::passkey::PasskeyError::Busy => too_many_attempts(),
            _ => sign_in_failed(&server, &request.display_name, source),
        })?;

    Ok(Json(PasskeyOptions { challenge, options }))
}

/// Signs the account in when the authenticator's assertion verifies.
pub(super) async fn passkey_login_finish(
    State(server): State<Arc<SpaceServer>>,
    ConnectInfo(source): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginFinish>,
) -> Result<Response, ApiError> {
    let ceremonies = passkeys(&server)?;
    let source = server.proxy.client_ip(source.ip(), &method, &uri, &headers);
    // The ceremony names the account, so the budget is charged to that
    // account whichever name the request carries. A challenge nobody issued
    // is refused without charging anything: there is no account to charge.
    let Some(account) = ceremonies.peek(&request.challenge).await else {
        return Err(challenge_not_usable());
    };
    // An assertion started before the budget ran out is still refused here:
    // the finishing step spends the same budget the starting step checked.
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&account.display_name, source)
    {
        return Err(too_many_attempts());
    }
    let client = session_client(browser_request(&server, &headers), &headers, None, None);
    let result = ceremonies
        .finish_authentication(&request.challenge, account.id, &client, &request.credential)
        .await
        .map_err(|_| sign_in_failed(&server, &account.display_name, source))?;
    // The assertion was checked against the credential the ceremony started
    // with, so the record is re-read inside the transaction that issues the
    // session: a credential removed while the ceremony ran admits nothing,
    // and a counter that another sign-in already passed admits nothing.
    let credential_id = result.cred_id().to_vec();
    let token = server
        .identity
        .finish_passkey_sign_in(account.id, &credential_id, client, move |stored| {
            settle_passkey(stored, &result)
        })
        .await
        .map_err(|error| match error {
            // A credential that left or moved since the ceremony verified
            // earns the same refusal a failed assertion does, recorded
            // against the attempt.
            IdentityError::PasskeyMissing | IdentityError::PasskeyReplayed => {
                sign_in_failed(&server, &account.display_name, source)
            }
            error => identity_error(error),
        })?;
    tracing::info!(
        target: "neha::security",
        event = "security.passkey.signed_in",
        account = %account.id,
        "a User signed in with a passkey"
    );

    Ok(session_answer(&server, account, token, browser_request(&server, &headers)).await)
}

/// Returns the account and the passkeys it holds, or `None` for a name the
/// Space does not know or an account with no passkey.
async fn account_passkeys(
    server: &SpaceServer,
    display_name: &str,
) -> Result<Option<(Account, Vec<webauthn_rs::prelude::Passkey>)>, ApiError> {
    let Some(account) = server
        .identity
        .account_by_name(display_name)
        .await
        .map_err(identity_error)?
    else {
        return Ok(None);
    };
    let rows = server
        .identity
        .passkeys(account.id)
        .await
        .map_err(identity_error)?;
    let mut passkeys = Vec::with_capacity(rows.len());
    for (_, state, _) in rows {
        match serde_json::from_str::<webauthn_rs::prelude::Passkey>(&state) {
            Ok(passkey) => passkeys.push(passkey),
            Err(_) => return Err(ApiError::internal("a stored passkey cannot be read")),
        }
    }
    if passkeys.is_empty() {
        return Ok(None);
    }

    Ok(Some((account, passkeys)))
}

/// Whether an assertion's counter may settle the credential it verified.
///
/// A credential that has only ever reported zero keeps reporting zero (a
/// synced passkey), and is accepted. Any other credential must move past the
/// counter the record already holds; an equal or lower one is a replay or a
/// clone.
pub(super) fn counter_moved(stored: u64, seen: u64) -> bool {
    stored == 0 && seen == 0 || seen > stored
}

/// Applies one verified assertion to the stored credential, answering the
/// state to keep, or `None` when the record already holds it.
///
/// The library's update always runs, so a credential whose counter did not
/// move but whose backup state changed keeps the new state. The counter policy
/// decides whether the assertion may settle the credential at all.
pub(super) fn settle_passkey(
    stored: &str,
    result: &webauthn_rs::prelude::AuthenticationResult,
) -> Result<Option<String>, IdentityError> {
    let mut passkey: webauthn_rs::prelude::Passkey =
        serde_json::from_str(stored).map_err(|_| IdentityError::Corrupt)?;
    let seen = u64::from(result.counter());
    let stored_counter = serde_json::from_str::<serde_json::Value>(stored)
        .ok()
        .and_then(|state| state["cred"]["counter"].as_u64())
        .ok_or(IdentityError::Corrupt)?;
    let changed = passkey.update_credential(result);
    if !counter_moved(stored_counter, seen) {
        return Err(IdentityError::PasskeyReplayed);
    }
    match changed {
        None => Err(IdentityError::PasskeyMissing),
        Some(false) => Ok(None),
        Some(true) => serde_json::to_string(&passkey)
            .map(Some)
            .map_err(|_| IdentityError::Corrupt),
    }
}

/// The refusal a sign-in that spent its budget earns.
fn too_many_attempts() -> ApiError {
    ApiError::new(
        StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::RateLimited,
        "too many sign-in attempts",
    )
}

/// Answers the refusal a passkey ceremony earns.
fn passkey_error(error: crate::passkey::PasskeyError) -> ApiError {
    use crate::passkey::PasskeyError;
    match error {
        PasskeyError::Unavailable => ApiError::not_found("this Space offers no passkey"),
        PasskeyError::Expired | PasskeyError::Mismatch => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::ChallengeExpired,
            "the passkey challenge is no longer usable",
        ),
        PasskeyError::Malformed | PasskeyError::Refused => ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the passkey did not verify",
        ),
        // A library failure names internals a client has no use for.
        PasskeyError::Record(message) => {
            tracing::warn!(
                target: "neha::security",
                event = "security.passkey.refused",
                reason = sanitize_value(&message).as_str(),
                "a passkey ceremony could not run"
            );
            ApiError::internal("the passkey ceremony could not run")
        }
        PasskeyError::Busy => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many passkey ceremonies",
        ),
    }
}

/// The refusal a sign-in without a password earns.
fn missing_password() -> ApiError {
    ApiError::invalid_argument("a password is required")
}

/// Records a failed sign-in against its name and source, and answers the one
/// refusal a wrong password and a wrong code share.
fn sign_in_failed(server: &SpaceServer, display_name: &str, source: IpAddr) -> ApiError {
    tracing::warn!(
        target: "neha::security",
        event = "security.login_failed",
        ip = sanitize_value(&source.to_string()).as_str(),
        "a sign-in attempt failed"
    );
    server
        .login
        .lock()
        .expect("login lock")
        .record(display_name, source);
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::Unauthorized,
        "invalid credentials",
    )
}

/// Answers a sign-in the way the client carries its session: a cookie for the
/// Space's own pages, the token for every other client.
///
/// A successful sign-in is enough for the initial-Bot offer: a client that
/// never opens a socket, and a User who signs in after an upgrade, receive the
/// same Bot a join or a connection does.
async fn session_answer(
    server: &SpaceServer,
    account: Account,
    token: String,
    browser: bool,
) -> Response {
    match commands::ensure_primary_bot(&server.command_context(), &account).await {
        Ok(Some(outcome)) => publish(server, &outcome.events),
        Ok(None) => {}
        Err(error) => eprintln!(
            "neha: cannot offer a Bot to {} after sign-in: {error}",
            account.id
        ),
    }
    let cookie = browser.then(|| server.session_headers(&token));
    let response = if browser {
        Json(account).into_response()
    } else {
        Json(SessionResponse { token, account }).into_response()
    };
    match cookie {
        Some(cookie) => (cookie, response).into_response(),
        None => response,
    }
}

/// The refusal an unknown, expired, or spent challenge earns; the client
/// starts again with the password.
fn challenge_not_usable() -> ApiError {
    ApiError::new(
        StatusCode::UNAUTHORIZED,
        ErrorCode::ChallengeExpired,
        "the sign-in challenge is not usable",
    )
}

/// Completes a sign-in whose password checked out.
///
/// The challenge names the account, the client, the password hash, and the
/// sealed seed it was issued against, and the sign-in is rate-limited under
/// that account. Its code is settled once, and the session is inserted in
/// the same transaction that checks the password hash, the seed, and the
/// code's time step.
async fn finish_login(
    server: &Arc<SpaceServer>,
    challenge: &str,
    code: Option<&str>,
    source: IpAddr,
) -> Result<Response, ApiError> {
    let Some((account, client, _password_hash, sealed)) =
        server.authenticators.peek(challenge).await
    else {
        return Err(challenge_not_usable());
    };
    // A browser's session stays in its cookie, whichever headers the second
    // request carries, and the attempt is charged to the account the
    // challenge names, whichever name the request carries.
    let browser = client.kind == "browser";
    if !server
        .login
        .lock()
        .expect("login lock")
        .allows(&account.display_name, source)
    {
        tracing::warn!(
            target: "neha::security",
            event = "security.rate_limited",
            operation = "login",
            ip = sanitize_value(&source.to_string()).as_str(),
            "sign-in attempts were rate-limited"
        );
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::RateLimited,
            "too many sign-in attempts",
        ));
    }
    let Some(code) = code else {
        return Err(ApiError::invalid_argument(
            "a code from the Authenticator is required",
        ));
    };
    let seed = match server.secrets.open(&sealed) {
        Ok(seed) => seed,
        Err(_) => return Err(ApiError::internal("cannot open the seed")),
    };
    let step = std::sync::Mutex::new(None);
    let settled = server
        .authenticators
        .complete(challenge, || {
            let matched =
                crate::authenticator::matches(&seed, code, crate::authenticator::unix_now());
            *step.lock().expect("Authenticator step") = matched;
            matched.is_some()
        })
        .await;
    let Some((account, client, password_hash, sealed)) = settled else {
        crate::authenticator::log_refusal("sign-in", account.id);
        return Err(sign_in_failed(server, &account.display_name, source));
    };
    let Some(step) = step.into_inner().expect("Authenticator step") else {
        server.authenticators.remove(challenge).await;
        return Err(ApiError::internal("a settled challenge names its step"));
    };
    let token = match server
        .identity
        .finish_sign_in(account.id, client, &password_hash, &sealed, step)
        .await
    {
        Ok(token) => token,
        Err(IdentityError::SignInChanged) => {
            server.authenticators.remove(challenge).await;
            return Err(challenge_not_usable());
        }
        Err(IdentityError::CodeUsed) => {
            // The code was real but already taken: it counts against the
            // challenge, which still takes a fresh code.
            server.authenticators.spend(challenge).await;
            crate::authenticator::log_refusal("sign-in", account.id);
            return Err(sign_in_failed(server, &account.display_name, source));
        }
        Err(error) => return Err(identity_error(error)),
    };
    server.authenticators.remove(challenge).await;
    tracing::info!(
        target: "neha::security",
        event = "security.authenticator.signed_in",
        account = %account.id,
        "a User signed in with an Authenticator code"
    );
    Ok(session_answer(server, account, token, browser).await)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct LogoutRequest {
    /// End every session of the account, not only this one.
    #[serde(default)]
    all: bool,
}

/// Signs the caller out of this Space only.
///
/// This is a separate path from `/api/logout` so an older deployment, whose
/// logout always ends the host session, never treats it as a full sign-out.
pub(super) async fn logout_space(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Authed { account, session }: Authed,
    Json(request): Json<LogoutRequest>,
) -> Result<Response, ApiError> {
    if request.all {
        return Err(ApiError::invalid_argument(
            "a Space-only sign-out cannot end every session",
        ));
    }
    if server.auth_mode.is_delegated() {
        server.revoke_space_session(session.id).await?;
    }
    server
        .identity
        .end_session(account.id, session.id)
        .await
        .map_err(identity_error)?;
    let _ = server.revocations.send(session.id);
    let mut response = Json(serde_json::json!({"signed_out": true})).into_response();
    if browser_request(&server, &headers) {
        for (name, value) in server.clear_session_headers() {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
    }
    Ok(response)
}

/// Signs the caller out of one Space, or every client of the caller out.
pub(super) async fn logout(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Authed { account, session }: Authed,
    Json(request): Json<LogoutRequest>,
) -> Result<Response, ApiError> {
    // An ordinary delegated sign-out ends the host session first: the host is
    // the authority, and its revocation broadcast already removes the local
    // rows. Ending them again would ask whether the caller is still live after
    // the host just ended it and turn a successful sign-out into a 401.
    let delegated = server.auth_mode.is_delegated();
    let mut host_ended = false;
    if request.all {
        if delegated
            && let Some(subject) = server
                .identity
                .delegated_subject(account.id)
                .await
                .map_err(identity_error)?
        {
            server.revoke_host_subject(&subject, session.id).await?;
            host_ended = true;
        }
    } else if delegated {
        server.revoke_host_session(session.id).await?;
        host_ended = true;
    }
    let revoked = if host_ended {
        Vec::new()
    } else if request.all {
        server
            .identity
            .end_all_sessions(account.id, session.id)
            .await
            .map_err(identity_error)?
    } else {
        server
            .identity
            .end_session(account.id, session.id)
            .await
            .map_err(identity_error)?;
        vec![session.id]
    };
    for id in revoked {
        let _ = server.revocations.send(id);
    }

    let mut response = Json(serde_json::json!({"signed_out": true})).into_response();
    if browser_request(&server, &headers) {
        for (name, value) in server.clear_session_headers() {
            if let Some(name) = name {
                response.headers_mut().append(name, value);
            }
        }
    }

    Ok(response)
}

pub(super) struct Invite {
    pub(super) secret: String,
    digest: [u8; 32],
}

impl Invite {
    pub(super) fn generate() -> Self {
        let mut bytes = [0_u8; 32];
        SysRng
            .try_fill_bytes(&mut bytes)
            .expect("the operating system could not generate an invitation secret");
        let secret = URL_SAFE_NO_PAD.encode(bytes);
        let digest = digest(&secret);

        Self { secret, digest }
    }

    fn accepts(&self, secret: &str) -> bool {
        digest(secret).ct_eq(&self.digest).into()
    }
}

fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

#[derive(Default)]
pub(super) struct LoginLimiter {
    failures: HashMap<String, Vec<Instant>>,
    sources: HashMap<IpAddr, Vec<Instant>>,
}

impl LoginLimiter {
    /// The key a name counts under: names sign in in any ASCII case, so every
    /// spelling of one account shares its budget, and accounts the schema
    /// keeps apart keep theirs.
    fn key(display_name: &str) -> String {
        display_name.to_ascii_lowercase()
    }

    fn allows(&mut self, display_name: &str, source: IpAddr) -> bool {
        self.prune();
        let key = Self::key(display_name);
        let account_ok = self
            .failures
            .get(&key)
            .is_none_or(|failures| failures.len() < LOGIN_ATTEMPTS);
        let source_ok = self
            .sources
            .get(&source)
            .is_none_or(|failures| failures.len() < SOURCE_ATTEMPTS);
        let room_for_name = self.failures.contains_key(&key) || self.failures.len() < LOGIN_NAMES;

        account_ok && source_ok && room_for_name
    }

    fn record(&mut self, display_name: &str, source: IpAddr) {
        let now = Instant::now();
        self.failures
            .entry(Self::key(display_name))
            .or_default()
            .push(now);
        self.sources.entry(source).or_default().push(now);
    }

    /// Takes back an attempt that succeeded.
    fn release(&mut self, display_name: &str, source: IpAddr) {
        if let Some(failures) = self.failures.get_mut(&Self::key(display_name)) {
            failures.pop();
            if failures.is_empty() {
                self.failures.remove(&Self::key(display_name));
            }
        }
        if let Some(failures) = self.sources.get_mut(&source) {
            failures.pop();
            if failures.is_empty() {
                self.sources.remove(&source);
            }
        }
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.failures.retain(|_, failures| {
            failures.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            !failures.is_empty()
        });
        self.sources.retain(|_, failures| {
            failures.retain(|at| now.duration_since(*at) < LOGIN_WINDOW);
            !failures.is_empty()
        });
    }
}
