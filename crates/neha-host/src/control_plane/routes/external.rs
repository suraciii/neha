//! External (OAuth/OIDC) sign-in and linked identities.

use std::sync::Arc;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use neha::id::Id;
use serde::Deserialize;

use super::{
    HostApiError, HostAuthed, IdentitiesResponse, LinkedIdentityResponse, LinkedIdentityView,
    UrlResponse, require_origin,
};

use crate::control_plane::{
    ControlPlane, ExternalCallback, ExternalStart, ExternalStep, HostOrigin, HostOriginKind,
};

#[derive(Deserialize)]
pub(super) struct ExternalStartQuery {
    #[serde(default)]
    return_to: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ExternalCallbackQuery {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// Resolves the origin this request reached, falling back to the deployment's
/// public origin for a request that names no Host.
fn external_origin(hosting: &ControlPlane, headers: &HeaderMap) -> HostOrigin {
    hosting.request_origin(headers).unwrap_or_else(|| {
        let origin = hosting.public_origin().trim_end_matches('/').to_owned();
        let secure = origin.starts_with("https://");
        HostOrigin {
            kind: HostOriginKind::Local,
            origin,
            secure,
            cookie_name: hosting.session_cookie_name(),
        }
    })
}

/// Sends the browser on to the provider, or back to the sign-in page.
pub(super) async fn start_external_sign_in(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    Query(query): Query<ExternalStartQuery>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: query.return_to,
                // A GET is the browser's own navigation, and its query reaches
                // every access log on the way. Invitations travel in a body.
                invite: None,
                space_invite: None,
                link_account: None,
                link_session: None,
            },
        )
        .await?;
    Ok(redirect_step(step))
}

/// The body one page sends to start a sign-in that carries an invitation.
#[derive(Deserialize)]
pub(super) struct ExternalStartRequest {
    #[serde(default)]
    return_to: Option<String>,
    #[serde(default)]
    invite: Option<String>,
    #[serde(default)]
    space_invite: Option<String>,
}

/// Starts one external sign-in from a request body and answers its address.
///
/// An invitation token is a way in, so it never rides in a URL that a reverse
/// proxy, Gateway, or browser history records: the page hands it to this route
/// and follows the provider address it answers. The binding cookie is set here
/// exactly as the redirecting GET does, so the callback still matches the
/// browser that started the trip.
pub(super) async fn start_external_sign_in_json(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    headers: HeaderMap,
    Json(request): Json<ExternalStartRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: request.return_to,
                invite: request.invite,
                space_invite: request.space_invite,
                link_account: None,
                link_session: None,
            },
        )
        .await?;
    let mut response = Json(UrlResponse { url: step.location }).into_response();
    set_step_cookies(response.headers_mut(), step.cookies);
    Ok(response)
}

/// Finishes one external sign-in the provider answered.
pub(super) async fn external_sign_in_callback(
    State(hosting): State<Arc<ControlPlane>>,
    AxumPath(provider): AxumPath<String>,
    Query(query): Query<ExternalCallbackQuery>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_callback(
            &provider,
            &headers,
            &origin,
            ExternalCallback {
                state: query.state,
                code: query.code,
                error: query.error,
            },
        )
        .await?;
    Ok(redirect_step(step))
}

/// Appends one step's cookies to a response built elsewhere.
fn set_step_cookies(head: &mut axum::http::HeaderMap, cookies: Vec<String>) {
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            head.append(SET_COOKIE, value);
        }
    }
}

/// The wire name of one provider kind.
fn provider_kind_name(kind: neha::config::ExternalProviderKind) -> &'static str {
    match kind {
        neha::config::ExternalProviderKind::Google => "google",
        neha::config::ExternalProviderKind::GitHub => "github",
        neha::config::ExternalProviderKind::Microsoft => "microsoft",
        neha::config::ExternalProviderKind::Oidc => "oidc",
    }
}

/// Turns one external sign-in step into a redirect response.
fn redirect_step(step: ExternalStep) -> Response {
    let mut response = StatusCode::FOUND.into_response();
    let head = response.headers_mut();
    head.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    if let Ok(location) = HeaderValue::from_str(&step.location) {
        head.insert(axum::http::header::LOCATION, location);
    }
    for cookie in step.cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            head.append(SET_COOKIE, value);
        }
    }
    response
}

/// Lists the external identities the signed-in Account has linked.
pub(super) async fn list_identities(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, .. }: HostAuthed,
) -> Result<Json<IdentitiesResponse>, HostApiError> {
    let providers = hosting.external_providers();
    let identities = hosting
        .store
        .identities(account.id)
        .await?
        .into_iter()
        .map(|identity| {
            let provider = providers
                .iter()
                .find(|provider| provider.id == identity.provider_id);
            LinkedIdentityView {
                id: identity.id,
                kind: provider
                    .map_or("oidc", |provider| provider_kind_name(provider.kind))
                    .to_owned(),
                display_name: provider.map_or_else(
                    || identity.provider_id.clone(),
                    |provider| provider.brand_display_name().to_owned(),
                ),
                provider_id: identity.provider_id,
                email: identity.email,
                created_at: identity.created_at,
            }
        })
        .collect();
    Ok(Json(IdentitiesResponse { identities }))
}

/// Starts linking one provider to the signed-in Account.
pub(super) async fn start_identity_link(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, session }: HostAuthed,
    AxumPath(provider): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let origin = external_origin(&hosting, &headers);
    let step = hosting
        .external_start(
            &provider,
            &headers,
            &origin,
            ExternalStart {
                return_to: None,
                invite: None,
                space_invite: None,
                link_account: Some(account.id),
                link_session: Some(session.id),
            },
        )
        .await?;
    let mut response = Json(UrlResponse { url: step.location }).into_response();
    set_step_cookies(response.headers_mut(), step.cookies);
    Ok(response)
}

#[derive(Deserialize)]
pub(super) struct CompleteLinkRequest {
    token: String,
}

/// Finishes one link the provider proved, from the browser that started it.
pub(super) async fn complete_identity_link(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    HostAuthed { account, session }: HostAuthed,
    Json(request): Json<CompleteLinkRequest>,
) -> Result<Json<LinkedIdentityResponse>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let completed = hosting
        .complete_identity_link(&account, &session, &request.token)
        .await?;
    Ok(Json(LinkedIdentityResponse {
        provider_id: completed.provider_id,
        verified_email: completed.verified_email,
    }))
}

/// Removes one external identity, refusing the Account's last way in.
pub(super) async fn remove_linked_identity(
    State(hosting): State<Arc<ControlPlane>>,
    HostAuthed { account, .. }: HostAuthed,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    let identity: Id = id
        .parse()
        .map_err(|_| HostApiError::invalid("enter a linked account identifier"))?;
    // A way in counts only when this Deployment can actually offer it.
    let providers: Vec<&str> = hosting
        .external_providers()
        .iter()
        .map(|provider| provider.id.as_str())
        .collect();
    hosting
        .store
        .unlink_identity(
            account.id,
            identity,
            hosting.password_login(),
            hosting.email_otp_enabled(),
            &providers,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
