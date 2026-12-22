//! Device login and browser or direct pairing for phones and CLIs.

use std::sync::Arc;

use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    BrowserConnectPolled, BrowserConnectStart, BrowserConnectStarted, ConnectPairResponse,
    ConnectPairState, DeviceApprovalResponse, DirectPairRequest, DirectPairResponse,
    DirectPairState, HostApiError, HostAuthed, account_json, require_origin, set_cookie,
};

use crate::control_plane::{ControlPlane, HostingError};

#[derive(Deserialize)]
pub(super) struct DeviceLoginStart {
    client: String,
    token_hash: String,
    poll_hash: String,
}

#[derive(Deserialize)]
pub(super) struct DeviceLoginPoll {
    secret: String,
}

#[derive(Deserialize)]
pub(super) struct DeviceCode {
    code: String,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(super) enum DeviceLoginReply {
    Pending,
    Approved { account: Value },
    Denied,
}

pub(super) async fn start_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<DeviceLoginStart>,
) -> Result<Json<Value>, HostApiError> {
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let client = request.client.trim();
    if client.is_empty() || client.len() > 256 || client.chars().any(char::is_control) {
        return Err(HostApiError::invalid(
            "the client name is at most 256 bytes and has no control characters",
        ));
    }
    let token_hash = pairing_hash(&request.token_hash)
        .ok_or_else(|| HostApiError::invalid("token_hash must be a base64url SHA-256 digest"))?;
    let poll_hash = pairing_hash(&request.poll_hash)
        .ok_or_else(|| HostApiError::invalid("poll_hash must be a base64url SHA-256 digest"))?;
    let token_hash: [u8; 32] = token_hash
        .try_into()
        .map_err(|_| HostApiError::invalid("token_hash must be a base64url SHA-256 digest"))?;
    let poll_hash: [u8; 32] = poll_hash
        .try_into()
        .map_err(|_| HostApiError::invalid("poll_hash must be a base64url SHA-256 digest"))?;
    let started = hosting
        .start_device_login(source, client, &token_hash, &poll_hash)
        .await?;
    // A remote command line must receive a link another device can open. The
    // request's own origin names that device's route; only the fallback (a
    // request without a Host) uses the sharing origin.
    let verification_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.sharing_origin());
    Ok(Json(json!({
        "device": started.device,
        "code": started.code,
        "expires_in": neha::identity::PAIRING_TTL_SECS,
        "interval": neha::identity::PAIRING_POLL_SECS,
        "verification_url": format!(
            "{}/device?code={}",
            verification_origin.trim_end_matches('/'),
            neha::identity::display_code(&started.code)
        ),
    })))
}

pub(super) async fn poll_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath(device): AxumPath<String>,
    Json(request): Json<DeviceLoginPoll>,
) -> Result<Json<DeviceLoginReply>, HostApiError> {
    if !pairing_device(&device) || !pairing_secret(&request.secret) {
        return Err(HostApiError::not_found("no such device login"));
    }
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    match hosting
        .poll_device_login(source, &device, &request.secret)
        .await?
    {
        Some(super::DeviceLoginState::Pending) => Ok(Json(DeviceLoginReply::Pending)),
        Some(super::DeviceLoginState::Approved { account }) => {
            Ok(Json(DeviceLoginReply::Approved {
                account: account_json(&account),
            }))
        }
        Some(super::DeviceLoginState::Denied) => Ok(Json(DeviceLoginReply::Denied)),
        None => Err(HostApiError::not_found("no such device login")),
    }
}

pub(super) async fn preview_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let preview = hosting
        .preview_device_login(authed.account.id, &request.code)
        .await?;
    let mut body = json!({
        "client": preview.client,
        "expires_in": preview.expires_in,
        "invitation": preview.invitation,
    });
    if let Some(kind) = preview.client_kind {
        body["client_kind"] = json!(kind);
    }
    if let Some(space) = preview.space {
        body["space"] = json!({
            "space_name": space.space_name,
            "inviter": space.inviter,
            "role": space.role,
        });
    }
    Ok(Json(body))
}

pub(super) async fn approve_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<Json<DeviceApprovalResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let approval = hosting
        .approve_device_login(&authed.account, &authed.session, &request.code)
        .await?;
    Ok(Json(DeviceApprovalResponse {
        account: approval.account,
        already_bound: approval.already_bound,
    }))
}

pub(super) async fn deny_device_login(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DeviceCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .deny_device_login(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The cookie name a phone's binding cookie uses.
fn connect_cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Secure-neha_connect"
    } else {
        "neha_connect"
    }
}

/// The `Set-Cookie` value that binds one phone to its pending request.
fn connect_cookie(device: &str, secret: &str, secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{}={device}.{secret}; Path=/api/host/connect; HttpOnly; SameSite=Strict; \
         Max-Age=900{secure_attr}",
        connect_cookie_name(secure),
    )
}

/// Opens one pairing nonce for the signed-in computer.
pub(super) async fn create_connect_pair(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<ConnectPairResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let Some(base) = hosting.connect_origin() else {
        return Err(HostApiError::invalid(
            "remote access is not enabled for this Space",
        ));
    };
    let pair = hosting
        .create_connect_pair(authed.account.id, &base)
        .await?;
    Ok(Json(ConnectPairResponse {
        nonce: pair.nonce,
        connect_url: pair.connect_url,
        expires_in: pair.expires_in,
    }))
}

/// Mints one self-hosted direct pairing code for a signed-in Account.
///
/// Only the direct runtime decides whether the caller may pair a device; the
/// Host API never holds the P2P identity key or mints the code itself.
pub(super) async fn create_direct_pair(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<DirectPairRequest>,
) -> Result<Json<DirectPairResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let kind = if request.computer_pair {
        super::direct::DirectPairKind::Computer
    } else {
        super::direct::DirectPairKind::Client
    };
    let code = hosting.direct_pair_code(authed.account.id, kind).await?;
    Ok(Json(DirectPairResponse {
        code: code.code,
        expires_in: code.expires_in,
        pair_id: code.pair_id,
    }))
}

/// Reports where one self-hosted direct pairing code stands for the Account
/// that minted it.
///
/// Another Account's handle, an unknown one, or one that lapsed long ago is
/// `404`: the answer never reveals that someone else's code exists.
pub(super) async fn direct_pair_state(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(pair_id): AxumPath<String>,
) -> Result<Json<DirectPairState>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let status = hosting
        .direct_pair_state(authed.account.id, &pair_id)
        .await?;
    Ok(Json(DirectPairState {
        state: status.state.as_str().to_owned(),
        expires_in: status.expires_in,
    }))
}

/// Reports what one pairing nonce's phone is doing.
pub(super) async fn connect_pair_state(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(nonce): AxumPath<String>,
) -> Result<Json<ConnectPairState>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let status = hosting
        .connect_pair_status(authed.account.id, &nonce)
        .await?;
    Ok(Json(ConnectPairState {
        state: status.state.to_owned(),
        code: status.code,
        client: status.client,
        expires_in: status.expires_in,
    }))
}

/// Starts one phone's browser connection.
pub(super) async fn start_browser_connect(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<BrowserConnectStart>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok());
    let client = super::connect::client_name_from_user_agent(user_agent);
    if !super::connect::valid_client_name(&client) {
        return Err(HostApiError::invalid("the client name is not usable"));
    }
    let pair = request
        .pair
        .as_deref()
        .map(str::trim)
        .filter(|pair| !pair.is_empty());
    let space_invite = request
        .space_invite
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty());
    // A browser page always sends `Origin`; only a main process asking without
    // one may name the Desktop client.
    let client_kind = if headers.contains_key(ORIGIN) {
        None
    } else {
        request.client_kind.as_deref()
    };
    let started = hosting
        .start_browser_connect_with(source, &client, pair, space_invite, client_kind)
        .await?;
    let secure = hosting
        .request_origin(&headers)
        .is_some_and(|origin| origin.secure);
    let mut response = Json(BrowserConnectStarted {
        device: started.device.clone(),
        code: started.code,
        expires_in: started.expires_in,
        interval: neha::identity::PAIRING_POLL_SECS,
    })
    .into_response();
    set_cookie(
        &mut response,
        connect_cookie(&started.device, &started.secret, secure),
    );
    Ok(response)
}

/// Polls one phone's pending request and delivers the approved Session.
pub(super) async fn poll_browser_connect(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    AxumPath(device): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    if !pairing_device(&device) {
        return Err(HostApiError::not_found("no such connect request"));
    }
    let secure = hosting
        .request_origin(&headers)
        .is_some_and(|origin| origin.secure);
    let Some(binding) = super::cookie_token(&headers, connect_cookie_name(secure)) else {
        return Err(HostApiError::not_found("no such connect request"));
    };
    let Some((bound_device, secret)) = binding.split_once('.') else {
        return Err(HostApiError::not_found("no such connect request"));
    };
    // The path and the binding must name the same request: one browser's
    // cookie cannot poll another's device.
    if bound_device != device || !pairing_secret(secret) {
        return Err(HostApiError::not_found("no such connect request"));
    }
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let polled = match hosting.poll_browser_connect(source, &device, secret).await {
        Ok(polled) => polled,
        Err(error) => {
            // A decided or unknown request can never poll again; drop the
            // binding with the refusal. Transient failures keep it for a
            // retry after the phone has its answer.
            let terminal = matches!(
                error,
                HostingError::NotFound(_) | HostingError::Forbidden(_)
            );
            let mut response = HostApiError::from(error).into_response();
            if terminal {
                set_cookie(&mut response, connect_cookie_cleared(secure));
            }
            return Ok(response);
        }
    };
    let mut response = match polled {
        super::connect::ConnectPoll::Pending => Json(BrowserConnectPolled {
            status: "pending".to_owned(),
            account: None,
        })
        .into_response(),
        super::connect::ConnectPoll::Denied => {
            let mut response = Json(BrowserConnectPolled {
                status: "denied".to_owned(),
                account: None,
            })
            .into_response();
            set_cookie(&mut response, connect_cookie_cleared(secure));
            response
        }
        super::connect::ConnectPoll::Approved { account, token } => {
            let mut response = Json(BrowserConnectPolled {
                status: "approved".to_owned(),
                account: Some(account),
            })
            .into_response();
            set_cookie(&mut response, hosting.session_cookie(&headers, &token));
            set_cookie(&mut response, connect_cookie_cleared(secure));
            response
        }
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    Ok(response)
}

/// The `Set-Cookie` value that clears one phone's binding.
fn connect_cookie_cleared(secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{}=; Path=/api/host/connect; HttpOnly; SameSite=Strict; Max-Age=0{secure_attr}",
        connect_cookie_name(secure),
    )
}

/// Decodes one base64url SHA-256 digest sent by a CLI.
fn pairing_hash(value: &str) -> Option<Vec<u8>> {
    if !pairing_secret(value) {
        return None;
    }
    URL_SAFE_NO_PAD.decode(value).ok()
}

/// Returns whether a value is a 32-byte URL-safe base64 secret.
fn pairing_secret(value: &str) -> bool {
    value.len() == 43
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 32)
}

/// Returns whether a value has the shape of an issued device identifier.
fn pairing_device(value: &str) -> bool {
    value.len() == 22
        && URL_SAFE_NO_PAD
            .decode(value)
            .is_ok_and(|bytes| bytes.len() == 16)
}
