//! The root domain: sign-in, Passkeys, Authenticators, Sessions, Account
//! invitations, Deployment administration, and the files that render them.
//!
//! Space-lifecycle endpoints live in the sibling `space_routes` module.

mod account;
mod admin;
mod auth;
mod devices;
mod downloads;
mod error;
mod external;
mod invitations;

use neha_host_api::endpoints as ep;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::header::{CONTENT_TYPE, ORIGIN, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, delete, get, patch, post, put};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;

use super::mail::MailLocale;
use super::{ControlPlane, HostAccount, HostSpace};

// The route modules reach these Control Plane items as `super::…` inside
// the bodies moved out of this file; the facade imports them so those
// paths keep resolving unchanged.
use super::{
    AdminAddProviderRequest, AdminBillingConfigPatch, AdminModelDeclaration,
    AdminPreviewProviderRequest, AdminProviderTestResponse, AdminTestProviderDraftRequest,
    AdminUpdateModelRequest, AdminUpdateProviderRequest, AdminWebSearchKeyRequest,
    AdminWebSearchTestResponse, AdminWebSearchUpdate, AdmissionSettings, DeviceLoginState,
    EMAIL_UNCONFIGURED, HostError, HostLogin, HostingError, SpaceInvitationInfo, connect,
    cookie_token, direct, store,
};

use account::{
    change_password, confirm_email_change, list_sessions, logout, me,
    request_account_email_verification, request_email_change, request_password_reset,
    reset_password, revoke_other_sessions, revoke_session, verify_account_email,
};

use admin::{
    account_billing, admin_account_credit_detail, admin_accounts, admin_add_deployment_model,
    admin_add_deployment_provider, admin_add_oauth_client, admin_billing_catalog,
    admin_clear_web_search_key, admin_delete_deployment_model, admin_delete_deployment_provider,
    admin_delete_oauth_client, admin_deployment_usage, admin_get_admission,
    admin_get_billing_config, admin_get_plugin_settings, admin_get_web_search,
    admin_grant_account_credit, admin_list_account_credits, admin_list_deployment_models,
    admin_list_deployment_providers, admin_list_oauth_clients,
    admin_preview_deployment_provider_models, admin_refresh_deployment_provider,
    admin_reset_oauth_clients, admin_reset_plugin_settings, admin_revoke_account_credit,
    admin_set_account_credit_suspended, admin_set_web_search_key, admin_spaces, admin_system,
    admin_test_deployment_provider, admin_test_deployment_provider_draft, admin_test_mail,
    admin_test_web_search, admin_update_admission, admin_update_billing_config,
    admin_update_deployment_model, admin_update_deployment_provider, admin_update_oauth_client,
    admin_update_plugin_settings, admin_update_web_search, reset_authenticator, update_account,
};

use auth::{
    config, confirm_authenticator, finish_passkey_login, finish_passkey_registration,
    list_passkeys, login, login_authenticator, register_open, remove_authenticator, remove_passkey,
    rename_passkey, request_email_otp, start_authenticator, start_passkey_login,
    start_passkey_registration, verify_email_otp, verify_space_domain,
};

use devices::{
    approve_device_login, connect_pair_state, create_connect_pair, create_direct_pair,
    deny_device_login, direct_pair_state, poll_browser_connect, poll_device_login,
    preview_device_login, start_browser_connect, start_device_login,
};

use external::{
    complete_identity_link, external_sign_in_callback, list_identities, remove_linked_identity,
    start_external_sign_in, start_external_sign_in_json, start_identity_link,
};

use invitations::{
    accept_invitation, accept_received_space_invitation, accept_space_invitation,
    create_desktop_handoff, create_invitation, decline_received_space_invitation, list_invitations,
    lookup_invitation, lookup_space_invitation, received_space_invitations, redeem_desktop_handoff,
    redeem_invitation, register_space_invitation, revoke_invitation, verify_invitation,
    verify_space_invitation,
};

pub use admin::{SetSpaceDisabledRequest, UpdateAccountRequest};
pub use error::{HostApiError, HostAuthed, HostState};

/// The public 503 message when an Account freeze left Space Runs unstopped.
pub const FREEZE_INCOMPLETE_MESSAGE: &str = "the Account is disabled, but its Spaces could not cancel their Runs; retry the disable request";

/// The public 503 message when a disabled Space could not be unfrozen.
pub const UNFREEZE_INCOMPLETE_MESSAGE: &str = "the Space could not be unfrozen; retry later";

pub fn router(hosting: Arc<ControlPlane>) -> Router {
    let router = Router::new()
        .route("/healthz", get(health))
        .route("/readyz", get(ready))
        .merge(downloads::router())
        .merge(super::push_relay::router(Arc::clone(&hosting)))
        .route(ep::CONFIG, get(config))
        .route(ep::SPACE_DOMAIN, get(verify_space_domain))
        .route(ep::LOGIN, post(login))
        .route(ep::LOGIN_AUTHENTICATOR, post(login_authenticator))
        .route(ep::LOGIN_TOTP, post(login_authenticator))
        .route(ep::LOGIN_CODE_REQUEST, post(request_email_otp))
        .route(ep::LOGIN_CODE_VERIFY, post(verify_email_otp))
        .route(ep::REGISTER, post(register_open))
        .route(
            ep::OAUTH_BY_PROVIDER_START,
            get(start_external_sign_in).post(start_external_sign_in_json),
        )
        .route(
            ep::OAUTH_BY_PROVIDER_CALLBACK,
            get(external_sign_in_callback),
        )
        .route(ep::IDENTITIES, get(list_identities))
        .route(ep::IDENTITIES_BY_ID, delete(remove_linked_identity))
        .route(ep::OAUTH_BY_PROVIDER_LINK, post(start_identity_link))
        .route(ep::IDENTITIES_LINK_COMPLETE, post(complete_identity_link))
        .route(ep::PASSKEYS, get(list_passkeys))
        .route(
            ep::PASSKEYS_REGISTER_START,
            post(start_passkey_registration),
        )
        .route(
            ep::PASSKEYS_REGISTER_FINISH,
            post(finish_passkey_registration),
        )
        .route(ep::PASSKEYS_LOGIN_START, post(start_passkey_login))
        .route(ep::PASSKEYS_LOGIN_FINISH, post(finish_passkey_login))
        .route(
            ep::PASSKEYS_BY_ID,
            patch(rename_passkey).delete(remove_passkey),
        )
        .route(ep::AUTHENTICATOR_START, post(start_authenticator))
        .route(ep::AUTHENTICATOR_CONFIRM, post(confirm_authenticator))
        .route(ep::AUTHENTICATOR_REMOVE, post(remove_authenticator))
        .route(
            ep::ADMIN_ACCOUNTS_BY_ID_RESET_AUTHENTICATOR,
            post(reset_authenticator),
        )
        .route(ep::CONNECT_PAIR, post(create_connect_pair))
        .route(ep::DIRECT_PAIR, post(create_direct_pair))
        .route(ep::DIRECT_PAIR_BY_PAIR_ID, get(direct_pair_state))
        .route(ep::CONNECT_PAIR_BY_NONCE, get(connect_pair_state))
        .route(ep::CONNECT_START, post(start_browser_connect))
        .route(ep::CONNECT_BY_DEVICE_POLL, post(poll_browser_connect))
        .route(ep::DEVICES_LOGIN, post(start_device_login))
        .route(ep::DEVICES_LOGIN_BY_DEVICE, post(poll_device_login))
        .route(ep::DEVICES_PREVIEW, post(preview_device_login))
        .route(ep::DEVICES_APPROVE, post(approve_device_login))
        .route(ep::DEVICES_DENY, post(deny_device_login))
        .route(ep::PASSWORD_REQUEST, post(request_password_reset))
        .route(ep::PASSWORD_RESET, post(reset_password))
        .route(ep::PASSWORD_CHANGE, post(change_password))
        .route(
            ep::EMAIL_VERIFY_REQUEST,
            post(request_account_email_verification),
        )
        .route(ep::EMAIL_VERIFY, post(verify_account_email))
        .route(ep::EMAIL_CHANGE_REQUEST, post(request_email_change))
        .route(ep::EMAIL_CHANGE_CONFIRM, post(confirm_email_change))
        .route(ep::LOGOUT, post(logout))
        .route(ep::SESSIONS, get(list_sessions))
        .route(ep::SESSIONS_REVOKE_OTHERS, post(revoke_other_sessions))
        .route(ep::SESSIONS_BY_ID, delete(revoke_session))
        .route(ep::ME, get(me))
        .route(ep::BILLING, get(account_billing))
        .route(
            ep::INVITATIONS,
            get(list_invitations).post(create_invitation),
        )
        .route(ep::INVITATIONS_ACCEPT, post(accept_invitation))
        .route(ep::INVITATIONS_LOOKUP, post(lookup_invitation))
        .route(ep::INVITATIONS_VERIFY, post(verify_invitation))
        .route(ep::INVITATIONS_REDEEM, post(redeem_invitation))
        .route(ep::INVITATIONS_BY_ID, delete(revoke_invitation))
        .route(ep::SPACE_INVITATIONS_LOOKUP, post(lookup_space_invitation))
        .route(ep::SPACE_INVITATIONS_VERIFY, post(verify_space_invitation))
        .route(
            ep::SPACE_INVITATIONS_REGISTER,
            post(register_space_invitation),
        )
        .route(ep::SPACE_INVITATIONS_ACCEPT, post(accept_space_invitation))
        .route(
            ep::SPACE_INVITATIONS_RECEIVED,
            get(received_space_invitations),
        )
        .route(
            ep::SPACE_INVITATIONS_RECEIVED_BY_ID_ACCEPT,
            post(accept_received_space_invitation),
        )
        .route(
            ep::SPACE_INVITATIONS_RECEIVED_BY_ID_DECLINE,
            post(decline_received_space_invitation),
        )
        .route(
            ep::SPACE_INVITATIONS_DESKTOP_HANDOFF,
            post(create_desktop_handoff),
        )
        .route(
            ep::SPACE_INVITATIONS_DESKTOP_REDEEM,
            post(redeem_desktop_handoff),
        )
        .route(ep::ADMIN_ACCOUNTS, get(admin_accounts))
        .route(ep::ADMIN_ACCOUNTS_BY_ID, patch(update_account))
        .route(ep::ADMIN_SPACES, get(admin_spaces))
        .route(
            ep::ADMIN_ADMISSION,
            get(admin_get_admission).patch(admin_update_admission),
        )
        .route(ep::ADMIN_MAIL_TEST, post(admin_test_mail))
        .route(ep::ADMIN_SYSTEM, get(admin_system))
        .route(ep::ADMIN_CATALOG, get(admin_billing_catalog))
        .route(
            ep::ADMIN_PROVIDERS,
            get(admin_list_deployment_providers).post(admin_add_deployment_provider),
        )
        .route(
            ep::ADMIN_PROVIDERS_PREVIEW,
            post(admin_preview_deployment_provider_models),
        )
        .route(
            ep::ADMIN_PROVIDERS_TEST,
            post(admin_test_deployment_provider_draft),
        )
        .route(
            ep::ADMIN_PROVIDERS_BY_ID,
            patch(admin_update_deployment_provider).delete(admin_delete_deployment_provider),
        )
        .route(
            ep::ADMIN_PROVIDERS_BY_ID_TEST,
            post(admin_test_deployment_provider),
        )
        .route(
            ep::ADMIN_PROVIDERS_BY_ID_REFRESH,
            post(admin_refresh_deployment_provider),
        )
        .route(
            ep::ADMIN_PROVIDERS_BY_ID_MODELS,
            post(admin_add_deployment_model),
        )
        .route(ep::ADMIN_MODELS, get(admin_list_deployment_models))
        .route(
            ep::ADMIN_WEB_SEARCH,
            get(admin_get_web_search).put(admin_update_web_search),
        )
        .route(
            ep::ADMIN_WEB_SEARCH_KEY,
            put(admin_set_web_search_key).delete(admin_clear_web_search_key),
        )
        .route(ep::ADMIN_WEB_SEARCH_TEST, post(admin_test_web_search))
        .route(
            ep::ADMIN_MODELS_BY_ID,
            patch(admin_update_deployment_model).delete(admin_delete_deployment_model),
        )
        .route(
            ep::ADMIN_BILLING_CONFIG,
            get(admin_get_billing_config).patch(admin_update_billing_config),
        )
        .route(ep::ADMIN_CREDITS, get(admin_list_account_credits))
        .route(
            ep::ADMIN_CREDITS_BY_ID,
            get(admin_account_credit_detail).patch(admin_set_account_credit_suspended),
        )
        .route(
            ep::ADMIN_CREDITS_BY_ID_GRANT,
            post(admin_grant_account_credit),
        )
        .route(
            ep::ADMIN_CREDITS_BY_ID_REVOKE,
            post(admin_revoke_account_credit),
        )
        .route(ep::ADMIN_USAGE, get(admin_deployment_usage))
        .route(
            ep::ADMIN_PLUGINS,
            get(admin_get_plugin_settings).patch(admin_update_plugin_settings),
        )
        .route(ep::ADMIN_PLUGINS_RESET, post(admin_reset_plugin_settings))
        .route(
            ep::ADMIN_OAUTH_CLIENTS,
            get(admin_list_oauth_clients).post(admin_add_oauth_client),
        )
        .route(
            ep::ADMIN_OAUTH_CLIENTS_RESET,
            post(admin_reset_oauth_clients),
        )
        .route(
            ep::ADMIN_OAUTH_CLIENTS_BY_ID,
            patch(admin_update_oauth_client).delete(admin_delete_oauth_client),
        )
        .route("/api", any(api_not_found))
        .route("/api/", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found));
    let router = if hosting.single_origin() {
        router.route("/metrics", get(hosting_metrics))
    } else {
        router
    };
    router.with_state(hosting)
}

/// Liveness stays `ok` while draining: the process is still running.
async fn health() -> &'static str {
    "ok"
}

/// Readiness answers `503` from the first stop request on, so the Service
/// removes this Pod before its Spaces release their leases.
async fn ready(State(hosting): State<Arc<ControlPlane>>) -> Response {
    if hosting.is_shutting_down() {
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    } else {
        "ok".into_response()
    }
}

async fn hosting_metrics(State(hosting): State<Arc<ControlPlane>>, headers: HeaderMap) -> Response {
    let Some(expected) = hosting.metrics_token() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let supplied = neha_net::credentials::request_credential(&headers)
        .ok()
        .flatten()
        .unwrap_or("");
    let authorized = supplied.len() == expected.len()
        && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()));
    if !authorized {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let instruments = neha_telemetry::metrics::install();
    instruments.scrape();
    match instruments.render() {
        Ok(body) => (
            [
                (CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8"),
                (axum::http::header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn api_not_found() -> HostApiError {
    HostApiError::not_found("no such endpoint")
}

pub use neha_host_api::routes::{
    AcceptInvitationResponse, AcceptReceivedSpaceInvitationRequest, AdminAccountView,
    AdminAccountsResponse, AdminCatalogResponse, AdminModelUpdatedResponse, AdminModelsResponse,
    AdminPreviewModelsResponse, AdminProviderCreatedResponse, AdminProviderRefreshedResponse,
    AdminProviderUpdatedResponse, AdminProvidersResponse, AdminSpaceView, AdminSpacesResponse,
    AdminSystemView, AuthenticatorSetup, BillingConfigResponse, BrowserConnectPolled,
    BrowserConnectStart, BrowserConnectStarted, ConnectPairResponse, ConnectPairState,
    ConsoleAccountCapability, ConsoleAdminCapabilities, ConsoleCapabilities,
    ConsoleInvitationsCapability, ConsoleSection, ConsoleSpacesCapability, CreatedInvitation,
    CreatedSpaceResponse, DeploymentConfig, DeviceApprovalResponse, DirectPairRequest,
    DirectPairResponse, DirectPairState, EmailChangeResponse, ExternalProviderView, HostMe,
    IdentitiesResponse, InvitationsResponse, LinkedIdentityResponse, LinkedIdentityView,
    MailTestResponse, ReceivedSpaceInvitationAccepted, ReceivedSpaceInvitationsResponse,
    SessionView, SpaceInvitationComplete, SpaceView, SpacesResponse, UrlResponse,
};

pub fn account_json(account: &HostAccount) -> Value {
    json!(account)
}

pub fn admin_space_json(
    hosting: &ControlPlane,
    space: &HostSpace,
    owner_email: &str,
) -> AdminSpaceView {
    AdminSpaceView {
        id: space.id,
        address: space.address.clone(),
        custom_host: space.custom_host.clone(),
        url: Some(hosting.shared_space_origin_of(space)),
        name: space.name.clone(),
        owner_email: owner_email.to_owned(),
        status: space.status,
        created_at: space.created_at,
        deleted_at: space.deleted_at,
    }
}

pub fn set_cookie(response: &mut Response, cookie: String) {
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
}

/// Refuses a browser request whose Origin names another site.
pub fn require_admin_origin(
    headers: &HeaderMap,
    hosting: &ControlPlane,
) -> Result<(), HostApiError> {
    let Some(origin) = single_origin(headers)? else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    let Some(resolved) = hosting.request_origin(headers) else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origin.trim_end_matches('/') == resolved.origin {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

pub fn require_origin(headers: &HeaderMap, hosting: &ControlPlane) -> Result<(), HostApiError> {
    let Some(origin) = single_origin(headers)? else {
        return Ok(());
    };
    // The Host decides which origin this request should have come from; a
    // Local Space accepts its loopback origin and its external HTTPS origin,
    // and nothing else.
    let Some(resolved) = hosting.request_origin(headers) else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origin.trim_end_matches('/') == resolved.origin {
        return Ok(());
    }
    Err(HostApiError::forbidden(
        "the request did not come from this deployment",
    ))
}

/// Reads the one `Origin` header a request carries, if any.
///
/// A malformed or repeated `Origin` is never treated as absent: failing closed
/// keeps a proxy from smuggling an unreadable value past the check.
fn single_origin(headers: &HeaderMap) -> Result<Option<&str>, HostApiError> {
    let mut origins = headers.get_all(ORIGIN).iter();
    let Some(first) = origins.next() else {
        return Ok(None);
    };
    let Ok(origin) = first.to_str() else {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    };
    if origins.next().is_some() {
        return Err(HostApiError::forbidden(
            "the request did not come from this deployment",
        ));
    }
    Ok(Some(origin))
}

/// Reads the language an Account email should be written in.
fn mail_locale(headers: &HeaderMap) -> MailLocale {
    MailLocale::from_accept_language(
        headers
            .get(axum::http::header::ACCEPT_LANGUAGE)
            .and_then(|value| value.to_str().ok()),
    )
}

fn committed_no_content(result: Result<(), super::HostingError>) -> Result<Response, HostApiError> {
    match result {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(super::HostingError::NotificationPending) => Ok((
            StatusCode::ACCEPTED,
            Json(json!({"notification": "pending"})),
        )
            .into_response()),
        Err(error) => Err(error.into()),
    }
}
