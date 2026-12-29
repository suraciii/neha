//! Sign-in: passwords, email codes, Passkeys, and Authenticators.

use std::sync::Arc;

use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use neha::seam::SessionClient;

use super::{
    AuthenticatorSetup, ConsoleAccountCapability, ConsoleAdminCapabilities, ConsoleCapabilities,
    ConsoleInvitationsCapability, ConsoleSection, ConsoleSpacesCapability, DeploymentConfig,
    ExternalProviderView, HostApiError, HostAuthed, account_json, committed_no_content,
    mail_locale, require_origin, set_cookie,
};

use crate::control_plane::{ControlPlane, EmailOtpOutcome, HostingError, SpaceStatus};

#[derive(Deserialize)]
pub(super) struct LoginRequest {
    identifier: Option<String>,
    #[serde(default)]
    email: Option<String>,
    password: String,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
pub(super) struct LoginClient {
    #[serde(default = "default_client_kind")]
    kind: String,
    #[serde(default)]
    name: String,
}

impl Default for LoginClient {
    fn default() -> Self {
        Self {
            kind: default_client_kind(),
            name: String::new(),
        }
    }
}

fn default_client_kind() -> String {
    "browser".to_owned()
}

impl From<LoginClient> for SessionClient {
    fn from(client: LoginClient) -> Self {
        Self::new(&client.kind, &client.name)
    }
}

#[derive(Deserialize)]
pub(super) struct PasskeyLoginStart {
    #[serde(default)]
    identifier: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyLoginFinish {
    challenge: String,
    credential: webauthn_rs::prelude::PublicKeyCredential,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyRegisterFinish {
    challenge: String,
    credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct PasskeyRename {
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PasskeyOptions<T> {
    challenge: String,
    options: T,
}

#[derive(Deserialize)]
pub(super) struct AuthenticatorCode {
    code: String,
}

#[derive(Deserialize)]
pub(super) struct AuthenticatorLogin {
    challenge: String,
    code: String,
}

#[derive(Deserialize)]
pub(super) struct RequestEmailOtpRequest {
    email: String,
}

#[derive(Deserialize)]
pub(super) struct VerifyEmailOtpRequest {
    email: String,
    code: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
pub(super) struct OpenRegisterRequest {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    password: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    client: LoginClient,
}

#[derive(Deserialize)]
pub(super) struct SpaceDomainQuery {
    host: String,
}

/// Mutual-attestation check for native shells (Desktop / Android): confirms
/// whether an active Space on this deployment owns the requested custom HTTPS
/// hostname, returning `204 No Content` or `404 Not Found` with no body.
pub(super) async fn verify_space_domain(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<SpaceDomainQuery>,
) -> StatusCode {
    if !hosting.policy.allow_custom_space_domains {
        return StatusCode::NOT_FOUND;
    }
    let client_ip = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let now = neha_net::auth_state::unix_micros_now();
    match hosting
        .auth_state
        .reserve_rate(
            "hosting-space-domain",
            &client_ip.to_string(),
            60,
            60,
            10_000,
            now,
        )
        .await
    {
        Ok(permit) if !permit.allowed => return StatusCode::TOO_MANY_REQUESTS,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE,
        Ok(_) => {}
    }
    let Ok(host) = hosting.validate_custom_space_host(&query.host) else {
        return StatusCode::NOT_FOUND;
    };
    match hosting.spaces().space_by_custom_host(&host).await {
        Ok(Some(space)) if space.deleted_at.is_none() && space.status == SpaceStatus::Active => {
            StatusCode::NO_CONTENT
        }
        _ => StatusCode::NOT_FOUND,
    }
}

pub(super) async fn config(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
) -> Result<Json<DeploymentConfig>, HostApiError> {
    let initialized = hosting.initialized().await?;
    let account = if initialized {
        hosting
            .session_from_cookie(&headers)
            .await
            .map(|(account, _)| account)
    } else {
        None
    };
    let default_space_id = hosting.default_space_id().await?;
    let space_name = match default_space_id {
        Some(id) => hosting.spaces().space(id).await?.map(|space| space.name),
        None => None,
    };
    let admission = hosting.admission_settings().await?;
    let ux_mode = match hosting.policy.ux_mode {
        neha::config::UxMode::Single => neha::deployment::UxMode::Single,
        neha::config::UxMode::Multi => neha::deployment::UxMode::Multi,
    };
    let address_mode = match &hosting.policy.address_mode {
        neha::config::AddressMode::SingleOrigin { .. } => {
            neha::deployment::AddressMode::SingleOrigin
        }
        neha::config::AddressMode::Subdomain { .. } => neha::deployment::AddressMode::Subdomain,
    };
    let deployment_mode = hosting.proxy.deployment();
    let email_delivery = hosting.mailer().is_some();
    // A remote client reads its own origin, never this machine's loopback
    // listener. The loopback client keeps the loopback origin.
    let request_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.public_origin());
    // The base domain answers for the origin this request reached: an
    // external client must not learn this machine's loopback hostname.
    let domain = reqwest::Url::parse(&request_origin)
        .ok()
        .and_then(|origin| origin.host_str().map(str::to_owned))
        .unwrap_or_else(|| hosting.domain().to_owned());
    let billing = hosting.accounts().deployment_config().await?;
    let single_origin = hosting.single_origin();
    let direct_invitations = hosting.direct_space_invitations_enabled().await;
    // The invitation badge counts only for a signed-in Account whose received
    // endpoints are open; a gate refusal reads as zero.
    let pending_invitations = match (&account, direct_invitations) {
        (Some(account), true) => hosting.received_space_invitation_count(account).await,
        _ => 0,
    };
    let billing_visible = match &account {
        Some(account) => hosting.account_billing_visible(account).await,
        None => false,
    };
    // A zero-quota multi-Space Account with no Spaces yet and pending received
    // invitations lands straight on Invitations so it can accept one in a click
    // instead of staring at an empty Your Spaces list.
    let land_on_invitations = if !single_origin && pending_invitations > 0 {
        match account.as_ref() {
            Some(account) if account.space_quota == 0 && !account.is_operator => hosting
                .spaces()
                .spaces_for_account(account.id)
                .await
                .map(|spaces| spaces.is_empty())
                .unwrap_or(false),
            _ => false,
        }
    } else {
        false
    };
    // A Local deployment runs the Console inside the Space view, so it
    // advertises no Console of its own. Every hosted deployment tells the
    // client which sections it may open; administration exists only for an
    // Operator, so an ordinary Account never sees those pages offered.
    let console =
        (hosting.proxy.deployment() != neha::deployment::DeploymentMode::Local).then(|| {
            ConsoleCapabilities {
                default_section: if single_origin {
                    ConsoleSection::Account
                } else if land_on_invitations {
                    ConsoleSection::Invitations
                } else {
                    ConsoleSection::Spaces
                },
                spaces: ConsoleSpacesCapability {
                    visible: true,
                    can_create: !single_origin,
                },
                invitations: ConsoleInvitationsCapability {
                    received: direct_invitations,
                    can_join_by_link: !single_origin,
                    pending_count: pending_invitations,
                },
                billing: (!single_origin).then_some(neha_host_api::ConsoleBillingCapability {
                    visible: billing_visible,
                }),
                account: ConsoleAccountCapability {
                    credentials: true,
                    email: account
                        .as_ref()
                        .map_or(hosting.policy.security.require_email, |a| {
                            hosting.email_change_allowed(a)
                        }),
                    external_identities: !hosting.external_providers().is_empty(),
                    sessions: true,
                    devices: true,
                },
                administration: account
                    .as_ref()
                    .is_some_and(|account| account.is_operator)
                    .then(|| ConsoleAdminCapabilities {
                        accounts: true,
                        admission: true,
                        account_invitations: !single_origin,
                        spaces: !single_origin,
                        models: !single_origin,
                        credits: !single_origin,
                        plugins: true,
                        hosted_compute: hosting.config.worker_config.is_some(),
                        system: true,
                    }),
            }
        });
    let client_downloads = hosting
        .client_downloads()
        .config_for_async(&request_origin, hosting.external_origin())
        .await;
    let root_origin = request_origin;
    let initial_credit_enabled =
        if hosting.config.multi_space && billing.default_initial_credit_micro_usd > 0 {
            match &account {
                Some(account) => hosting.initial_credit_eligible(account).await,
                None => !hosting.auth.initial_credit_invited_only,
            }
        } else {
            false
        };
    Ok(Json(DeploymentConfig {
        initialized,
        ux_mode,
        address_mode,
        require_email: hosting.policy.security.require_email,
        email_delivery,
        email_otp_enabled: hosting.email_otp_enabled(),
        direct_invitations: Some(direct_invitations),
        registration_mode: admission.registration_mode,
        default_space_quota: admission.default_space_quota,
        initial_credit_enabled: Some(initial_credit_enabled),
        passkey_enabled: passkey_enabled(&root_origin),
        root_origin,
        default_space_id,
        space_name,
        domain,
        external_origin: hosting.external_origin().map(str::to_owned),
        deployment_mode: Some(deployment_mode),
        connect_enabled: Some(hosting.connect_origin().is_some()),
        direct_access: Some(hosting.direct_access_enabled()),
        billing_support_url: hosting.billing_support_url.clone(),
        password_login: hosting.password_login(),
        external_providers: hosting
            .external_providers()
            .iter()
            .map(|provider| ExternalProviderView {
                id: provider.id.clone(),
                kind: match provider.kind {
                    neha::config::ExternalProviderKind::Google => "google",
                    neha::config::ExternalProviderKind::GitHub => "github",
                    neha::config::ExternalProviderKind::Microsoft => "microsoft",
                    neha::config::ExternalProviderKind::Oidc => "oidc",
                }
                .to_owned(),
                display_name: provider.brand_display_name().to_owned(),
            })
            .collect(),
        allow_custom_space_domains: Some(hosting.policy.allow_custom_space_domains),
        console,
        client_downloads,
        client_downloads_disabled: hosting.client_downloads().is_off().then_some(true),
        account,
    }))
}

pub(super) fn passkey_enabled(origin: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(origin) else {
        return false;
    };
    crate::passkey::ceremony_origin(&url)
}

/// Refuses a password endpoint on a deployment that signs Users in elsewhere.
pub(super) fn require_password_login(hosting: &ControlPlane) -> Result<(), HostApiError> {
    if hosting.password_login() {
        return Ok(());
    }
    Err(HostingError::PasswordLoginDisabled.into())
}

pub(super) async fn login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<LoginRequest>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let identifier = request
        .identifier
        .as_deref()
        .or(request.email.as_deref())
        .ok_or_else(|| {
            HostApiError::invalid(if hosting.policy.security.require_email {
                "enter your email address"
            } else {
                "enter your username"
            })
        })?;
    let Some(result) = hosting
        .login(source, identifier, &request.password, request.client.into())
        .await?
    else {
        return Err(HostApiError::unauthorized(
            if hosting.policy.security.require_email {
                "the email or password is not correct"
            } else {
                "the username or password is not correct"
            },
        ));
    };
    let (account, token) = match result {
        super::HostLogin::Session { account, token } => (account, token),
        super::HostLogin::Authenticator { challenge } => {
            return Ok(Json(json!({
                "authenticator_required": true,
                "totp_required": true,
                "challenge": challenge,
            }))
            .into_response());
        }
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

pub(super) async fn login_authenticator(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<AuthenticatorLogin>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let Some((account, token)) = hosting
        .finish_authenticator_login(source, &request.challenge, &request.code)
        .await?
    else {
        return Err(HostApiError::unauthorized("the sign-in was refused"));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

pub(super) async fn list_passkeys(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<Vec<crate::passkey::PasskeyView>>, HostApiError> {
    let passkeys = hosting
        .list_passkeys(authed.account.id, authed.session.id)
        .await?;
    Ok(Json(passkeys))
}

pub(super) async fn start_passkey_registration(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::CreationChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let (challenge, options) = hosting
        .start_passkey_registration(&headers, &authed.account, &authed.session)
        .await?;
    Ok(Json(PasskeyOptions { challenge, options }))
}

pub(super) async fn finish_passkey_registration(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<PasskeyRegisterFinish>,
) -> Result<Json<crate::passkey::PasskeyView>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let passkey = hosting
        .finish_passkey_registration(
            &headers,
            &authed.account,
            &authed.session,
            &request.challenge,
            &request.credential,
            request.name.as_deref(),
        )
        .await?;
    Ok(Json(passkey))
}

pub(super) async fn start_passkey_login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginStart>,
) -> Result<Json<PasskeyOptions<webauthn_rs::prelude::RequestChallengeResponse>>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let identifier = request
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match identifier {
        Some(identifier) => hosting
            .start_passkey_login(&headers, source, identifier)
            .await?
            .map(|(challenge, options)| Json(PasskeyOptions { challenge, options }))
            .ok_or_else(|| HostApiError::unauthorized("the sign-in was refused")),
        None => {
            let (challenge, options) = hosting
                .start_discoverable_passkey_login(&headers, source)
                .await?;
            Ok(Json(PasskeyOptions { challenge, options }))
        }
    }
}

pub(super) async fn finish_passkey_login(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<PasskeyLoginFinish>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let Some((account, token)) = hosting
        .finish_passkey_login(&headers, source, &request.challenge, &request.credential)
        .await?
    else {
        return Err(HostApiError::unauthorized("the sign-in was refused"));
    };
    let mut response = Json(account_json(&account)).into_response();
    set_cookie(&mut response, hosting.session_cookie(&headers, &token));
    Ok(response)
}

pub(super) async fn rename_passkey(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<PasskeyRename>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    let credential_id = URL_SAFE_NO_PAD
        .decode(id)
        .map_err(|_| HostApiError::not_found("no such passkey"))?;
    hosting
        .rename_passkey(
            authed.account.id,
            authed.session.id,
            &credential_id,
            Some(&request.name),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove_passkey(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let credential_id = URL_SAFE_NO_PAD
        .decode(id)
        .map_err(|_| HostApiError::not_found("no such passkey"))?;
    committed_no_content(
        hosting
            .remove_passkey(authed.account.id, &credential_id)
            .await,
    )
}

pub(super) async fn start_authenticator(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AuthenticatorSetup>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let started = hosting.start_authenticator(&authed.account).await?;
    Ok(Json(AuthenticatorSetup {
        uri: started.uri,
        secret: started.secret,
        algorithm: "SHA1".to_owned(),
        digits: 6,
        period: 30,
    }))
}

pub(super) async fn confirm_authenticator(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AuthenticatorCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .confirm_authenticator(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn remove_authenticator(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AuthenticatorCode>,
) -> Result<StatusCode, HostApiError> {
    require_origin(&headers, &hosting)?;
    hosting
        .remove_authenticator(authed.account.id, &request.code)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn request_email_otp(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<RequestEmailOtpRequest>,
) -> Result<Json<Value>, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    hosting
        .request_email_otp(source, &request.email, mail_locale(&headers))
        .await?;
    Ok(Json(json!({ "sent": true })))
}

pub(super) async fn verify_email_otp(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<VerifyEmailOtpRequest>,
) -> Result<Response, HostApiError> {
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    match hosting
        .verify_email_otp(
            source,
            &request.email,
            &request.code,
            request.display_name.as_deref(),
            request.client.into(),
        )
        .await?
    {
        EmailOtpOutcome::Session {
            account,
            token,
            created,
            space_url,
        } => {
            let mut body = account_json(&account);
            body["created"] = json!(created);
            if let Some(url) = space_url {
                body["url"] = json!(url);
            }
            let mut response = Json(body).into_response();
            set_cookie(&mut response, hosting.session_cookie(&headers, &token));
            Ok(response)
        }
        EmailOtpOutcome::Authenticator { challenge } => Ok(Json(json!({
            "authenticator_required": true,
            "totp_required": true,
            "challenge": challenge,
        }))
        .into_response()),
    }
}

pub(super) async fn register_open(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(request): Json<OpenRegisterRequest>,
) -> Result<Response, HostApiError> {
    require_password_login(&hosting)?;
    require_origin(&headers, &hosting)?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let registered = hosting
        .register_open(
            source,
            request.email.as_deref(),
            request.username.as_deref(),
            request.display_name.as_deref(),
            &request.password,
            request.code.as_deref(),
            request.client.into(),
        )
        .await?;
    let mut body = account_json(&registered.account);
    if let Some(url) = registered.space_url {
        body["url"] = json!(url);
    }
    let mut response = (StatusCode::CREATED, Json(body)).into_response();
    set_cookie(
        &mut response,
        hosting.session_cookie(&headers, &registered.token),
    );
    Ok(response)
}
