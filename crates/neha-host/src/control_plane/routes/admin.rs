//! Operator administration of Accounts, Spaces, Providers, credits, and settings.

use std::collections::HashSet;

use std::sync::Arc;

use axum::extract::{ConnectInfo, OriginalUri, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use neha::id::Id;
use neha_host_api::{
    AdminMcpOAuthClientInput, AdminMcpOAuthClientView, AdminPluginSettings, AdminPluginSettingsView,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    AdminAccountView, AdminAccountsResponse, AdminCatalogResponse, AdminModelUpdatedResponse,
    AdminModelsResponse, AdminPreviewModelsResponse, AdminProviderCreatedResponse,
    AdminProviderRefreshedResponse, AdminProviderUpdatedResponse, AdminProvidersResponse,
    AdminSpacesResponse, AdminSystemView, BillingConfigResponse, ExternalProviderView,
    HostApiError, HostAuthed, MailTestResponse, admin_space_json, mail_locale,
    require_admin_origin,
};

use crate::control_plane::{
    AccountBillingOverview, AdminAccountCreditDetail, AdminCreditAdjustmentResponse,
    AdminCreditsOverview, ControlPlane, HostingError,
};

use crate::control_plane::mail::MailTestError;

use super::auth::passkey_enabled;

#[derive(Deserialize)]
pub(super) struct AdminAdmissionPatch {
    #[serde(default)]
    registration_mode: Option<crate::RegistrationMode>,
    #[serde(default)]
    default_space_quota: Option<u32>,
}

#[derive(Deserialize)]
pub(super) struct MailTestRequest {
    to: String,
}

#[derive(Deserialize)]
pub struct UpdateAccountRequest {
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub space_quota: Option<u32>,
}

#[derive(Deserialize)]
pub struct SetSpaceDisabledRequest {
    pub disabled: bool,
}

pub(super) async fn reset_authenticator(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<StatusCode, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let account = hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator can reset an Authenticator",
        )
        .await?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    hosting.reset_authenticator(&account, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn admin_get_admission(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<super::AdmissionSettings>, HostApiError> {
    hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator can view admission settings",
        )
        .await?;
    let settings = hosting.admission_settings().await?;
    Ok(Json(settings))
}

pub(super) async fn admin_update_admission(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<AdminAdmissionPatch>,
) -> Result<Json<super::AdmissionSettings>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let settings = hosting
        .update_admission_settings(
            &authed.account,
            request.registration_mode,
            request.default_space_quota,
        )
        .await?;
    Ok(Json(settings))
}

pub(super) async fn admin_test_mail(
    State(hosting): State<Arc<ControlPlane>>,
    ConnectInfo(source): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    authed: HostAuthed,
    Json(request): Json<MailTestRequest>,
) -> Result<Json<MailTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let operator = hosting
        .require_fresh_operator(&authed.account, "only an Operator can test email delivery")
        .await?;
    let source = hosting.client_ip(source.ip(), &method, &uri, &headers);
    let locale = mail_locale(&headers);
    match hosting
        .send_test_mail(&operator, source, &request.to, locale)
        .await
    {
        Ok(()) => Ok(Json(MailTestResponse { sent: true })),
        Err(MailTestError::Unconfigured) => {
            Err(HostingError::Message(super::EMAIL_UNCONFIGURED.to_owned()).into())
        }
        Err(MailTestError::Gateway { detail, .. }) => Err(HostApiError::bad_gateway(detail)),
        Err(MailTestError::Hosting(error)) => Err(error.into()),
    }
}

pub(super) async fn admin_accounts(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminAccountsResponse>, HostApiError> {
    let accounts = hosting.admin_accounts(&authed.account).await?;
    let confirmed: HashSet<Id> = hosting
        .accounts()
        .confirmed_authenticators()
        .await?
        .into_iter()
        .collect();
    let accounts = accounts
        .iter()
        .map(|account| AdminAccountView {
            account: account.clone(),
            has_authenticator: confirmed.contains(&account.id),
        })
        .collect();
    Ok(Json(AdminAccountsResponse { accounts }))
}

pub(super) async fn update_account(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<UpdateAccountRequest>,
) -> Result<Json<AdminAccountView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let account = hosting
        .update_account(&authed.account, id, request.disabled, request.space_quota)
        .await?;
    let has_authenticator = hosting.has_authenticator(account.id).await?;
    Ok(Json(AdminAccountView {
        account,
        has_authenticator,
    }))
}

pub(super) async fn admin_spaces(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminSpacesResponse>, HostApiError> {
    let spaces = hosting.admin_spaces(&authed.account).await?;
    let spaces = spaces
        .iter()
        .map(|(space, owner_email)| admin_space_json(&hosting, space, owner_email))
        .collect();
    Ok(Json(AdminSpacesResponse { spaces }))
}

#[derive(Deserialize)]
pub(super) struct CreditAdjustRequest {
    #[serde(default)]
    amount_milli_credits: Option<u64>,
    #[serde(default)]
    amount_credits: Option<String>,
    #[serde(default)]
    amount_micro_usd: Option<u64>,
    #[serde(default)]
    amount_usd: Option<String>,
    #[serde(default)]
    note: Option<String>,
}

impl CreditAdjustRequest {
    fn resolve_micro_usd(&self) -> Result<u64, HostApiError> {
        if let Some(milli) = self.amount_milli_credits {
            return Ok(milli);
        }
        if let Some(credits) = self.amount_credits.as_deref() {
            return neha::usage::parse_credits_to_milli(credits)
                .map_err(|error| HostApiError::invalid(error.to_string()));
        }
        if let Some(micro) = self.amount_micro_usd {
            return Ok(micro);
        }
        if let Some(usd) = self.amount_usd.as_deref() {
            return neha::usage::parse_usd_to_micro_usd(usd)
                .map_err(|error| HostApiError::invalid(error.to_string()));
        }
        Err(HostApiError::invalid(
            "provide amount_credits or amount_milli_credits",
        ))
    }
}

#[derive(Deserialize)]
pub(super) struct SetCreditSuspendedRequest {
    suspended: bool,
}

#[derive(Deserialize)]
pub(super) struct AdminUsageQuery {
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    space_id: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct AccountBillingQuery {
    #[serde(default)]
    period: Option<String>,
}

fn parse_usage_period(raw: Option<&str>) -> Result<neha::surface::UsagePeriod, HostApiError> {
    match raw {
        None | Some("") | Some("month") => Ok(neha::surface::UsagePeriod::Month),
        Some("today") => Ok(neha::surface::UsagePeriod::Today),
        Some("7d") | Some("days_7") | Some("last_7d") => Ok(neha::surface::UsagePeriod::Days7),
        Some("30d") | Some("days_30") | Some("last_30d") => Ok(neha::surface::UsagePeriod::Days30),
        Some("all") => Ok(neha::surface::UsagePeriod::All),
        Some(other) => Err(HostApiError::invalid(format!(
            "unknown usage period {other:?}; use today, 7d, month, 30d, or all"
        ))),
    }
}

pub(super) async fn account_billing(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
    Query(query): Query<AccountBillingQuery>,
) -> Result<Json<AccountBillingOverview>, HostApiError> {
    let period = parse_usage_period(query.period.as_deref())?;
    let overview = hosting
        .account_billing_overview(&authed.account, period)
        .await?;
    Ok(Json(overview))
}

pub(super) async fn admin_billing_catalog(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminCatalogResponse>, HostApiError> {
    let vendors = hosting.admin_list_catalog_vendors(&authed.account).await?;
    Ok(Json(AdminCatalogResponse { vendors }))
}

pub(super) async fn admin_list_deployment_providers(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminProvidersResponse>, HostApiError> {
    let (config, providers) = hosting
        .admin_list_deployment_providers(&authed.account)
        .await?;
    Ok(Json(AdminProvidersResponse { config, providers }))
}

pub(super) async fn admin_add_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminAddProviderRequest>,
) -> Result<Json<AdminProviderCreatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let (provider, models) = hosting
        .admin_add_deployment_provider(&authed.account, request)
        .await?;
    Ok(Json(AdminProviderCreatedResponse { provider, models }))
}

pub(super) async fn admin_preview_deployment_provider_models(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminPreviewProviderRequest>,
) -> Result<Json<AdminPreviewModelsResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let response = hosting
        .admin_preview_deployment_models(&authed.account, request)
        .await?;
    Ok(Json(response))
}

pub(super) async fn admin_test_deployment_provider_draft(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminTestProviderDraftRequest>,
) -> Result<Json<super::AdminProviderTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let result = hosting
        .admin_test_deployment_provider_draft(&authed.account, request)
        .await?;
    Ok(Json(result))
}

pub(super) async fn admin_refresh_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AdminProviderRefreshedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let refreshed = hosting
        .admin_refresh_deployment_provider(&authed.account, id)
        .await?;
    Ok(Json(refreshed))
}

pub(super) async fn admin_add_deployment_model(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(decl): Json<super::AdminModelDeclaration>,
) -> Result<Json<AdminModelUpdatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let model = hosting
        .admin_add_deployment_model(&authed.account, id, decl)
        .await?;
    Ok(Json(AdminModelUpdatedResponse { model }))
}

pub(super) async fn admin_delete_deployment_model(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Model"))?;
    let removed = hosting
        .admin_delete_deployment_model(&authed.account, id)
        .await?;
    if !removed {
        return Err(HostApiError::not_found("no such Deployment Model"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(super) async fn admin_update_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<super::AdminUpdateProviderRequest>,
) -> Result<Json<AdminProviderUpdatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let provider = hosting
        .admin_update_deployment_provider(&authed.account, id, patch)
        .await?;
    Ok(Json(AdminProviderUpdatedResponse { provider }))
}

pub(super) async fn admin_test_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<super::AdminProviderTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let result = hosting
        .admin_test_deployment_provider(&authed.account, id)
        .await?;
    Ok(Json(result))
}

pub(super) async fn admin_delete_deployment_provider(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Provider"))?;
    let removed = hosting
        .admin_delete_deployment_provider(&authed.account, id)
        .await?;
    if !removed {
        return Err(HostApiError::not_found("no such Deployment Provider"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(super) async fn admin_list_deployment_models(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminModelsResponse>, HostApiError> {
    let (config, models) = hosting
        .admin_list_deployment_models(&authed.account)
        .await?;
    Ok(Json(AdminModelsResponse { config, models }))
}

pub(super) async fn admin_get_web_search(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<neha::surface::WebSearchConfigView>, HostApiError> {
    let view = hosting.admin_get_web_search(&authed.account).await?;
    Ok(Json(view))
}

pub(super) async fn admin_update_web_search(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminWebSearchUpdate>,
) -> Result<Json<neha::surface::WebSearchConfigView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting
        .admin_update_web_search(&authed.account, request.config)
        .await?;
    Ok(Json(view))
}

pub(super) async fn admin_set_web_search_key(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(request): Json<super::AdminWebSearchKeyRequest>,
) -> Result<Json<neha::surface::WebSearchConfigView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting
        .admin_set_web_search_key(&authed.account, request.api_key)
        .await?;
    Ok(Json(view))
}

pub(super) async fn admin_clear_web_search_key(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<neha::surface::WebSearchConfigView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting.admin_clear_web_search_key(&authed.account).await?;
    Ok(Json(view))
}

pub(super) async fn admin_test_web_search(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<super::AdminWebSearchTestResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let result = hosting.admin_test_web_search(&authed.account).await?;
    Ok(Json(result))
}

pub(super) async fn admin_update_deployment_model(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(patch): Json<super::AdminUpdateModelRequest>,
) -> Result<Json<AdminModelUpdatedResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Deployment Model"))?;
    let model = hosting
        .admin_update_deployment_model(&authed.account, id, patch)
        .await?;
    Ok(Json(AdminModelUpdatedResponse { model }))
}

pub(super) async fn admin_system(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AdminSystemView>, HostApiError> {
    hosting
        .require_fresh_operator(
            &authed.account,
            "only an Operator views Deployment system details",
        )
        .await?;
    let request_origin = hosting
        .request_origin(&headers)
        .map(|origin| origin.origin)
        .unwrap_or_else(|| hosting.public_origin());
    let domain = reqwest::Url::parse(&request_origin)
        .ok()
        .and_then(|origin| origin.host_str().map(str::to_owned))
        .unwrap_or_else(|| hosting.domain().to_owned());
    let (mail_configured, mail_transport, mail_from) = match hosting.mailer() {
        Some(mailer) => (
            true,
            Some(
                match &mailer.transport {
                    crate::types::MailTransport::Http { .. } => "http",
                    crate::types::MailTransport::Smtp(_) => "smtp",
                }
                .to_owned(),
            ),
            Some(mailer.from.clone()),
        ),
        None => (false, None, None),
    };
    let storage_backend = match &hosting.storage {
        neha::config::Storage::Local => "local",
        neha::config::Storage::S3(_) => "s3",
    };
    let workers_enabled = hosting.config.worker_config.is_some();
    let workers_always_on = hosting
        .config
        .worker_config
        .as_ref()
        .is_some_and(neha_supervisor_client::WorkerConfig::always_on);
    let deployment_mode = hosting.proxy.deployment();
    let address_mode = match &hosting.policy.address_mode {
        neha::config::AddressMode::SingleOrigin { .. } => {
            neha::deployment::AddressMode::SingleOrigin
        }
        neha::config::AddressMode::Subdomain { .. } => neha::deployment::AddressMode::Subdomain,
    };
    let ux_mode = match hosting.policy.ux_mode {
        neha::config::UxMode::Single => neha::deployment::UxMode::Single,
        neha::config::UxMode::Multi => neha::deployment::UxMode::Multi,
    };
    let passkey_enabled = passkey_enabled(&request_origin);
    Ok(Json(AdminSystemView {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        schema_version: hosting.host_schema_version,
        deployment_mode,
        address_mode,
        ux_mode,
        domain,
        origin: request_origin,
        database_backend: hosting.database_backend().to_owned(),
        storage_backend: storage_backend.to_owned(),
        require_email: hosting.policy.security.require_email,
        password_login: hosting.password_login(),
        passkey_enabled,
        initial_credit_invited_only: hosting.auth.initial_credit_invited_only,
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
        mail_configured,
        mail_transport,
        mail_from,
        workers_enabled,
        workers_always_on,
        allow_private_endpoints: hosting.policy.security.allow_private_endpoints,
        allow_custom_space_domains: hosting.policy.allow_custom_space_domains,
        outbound_proxy_configured: hosting.policy.security.outbound_proxy.is_some(),
        max_spaces: hosting.policy.max_spaces,
        client_downloads: Some(hosting.client_downloads().status_async().await),
    }))
}

pub(super) async fn admin_get_billing_config(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<BillingConfigResponse>, HostApiError> {
    let config = hosting.admin_billing_config(&authed.account).await?;
    Ok(Json(BillingConfigResponse {
        config,
        resynced_models: None,
    }))
}

pub(super) async fn admin_update_billing_config(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(patch): Json<super::AdminBillingConfigPatch>,
) -> Result<Json<BillingConfigResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let response = hosting
        .admin_update_billing_config(&authed.account, patch)
        .await?;
    Ok(Json(response))
}

pub(super) async fn admin_get_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    let settings = hosting.plugin_settings(&authed.account).await?;
    Ok(Json(settings))
}

pub(super) async fn admin_update_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(settings): Json<AdminPluginSettings>,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting
        .update_plugin_settings(&authed.account, settings)
        .await?;
    Ok(Json(view))
}

pub(super) async fn admin_reset_plugin_settings(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<AdminPluginSettingsView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let view = hosting.reset_plugin_settings(&authed.account).await?;
    Ok(Json(view))
}

pub(super) async fn admin_list_oauth_clients(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<Vec<AdminMcpOAuthClientView>>, HostApiError> {
    let clients = hosting.oauth_clients(&authed.account).await?;
    Ok(Json(clients))
}

pub(super) async fn admin_add_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    Json(input): Json<AdminMcpOAuthClientInput>,
) -> Result<Json<AdminMcpOAuthClientView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let client = hosting.add_oauth_client(&authed.account, input).await?;
    Ok(Json(client))
}

pub(super) async fn admin_update_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(input): Json<AdminMcpOAuthClientInput>,
) -> Result<Json<AdminMcpOAuthClientView>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let client = hosting
        .update_oauth_client(&authed.account, &id, input)
        .await?;
    Ok(Json(client))
}

pub(super) async fn admin_delete_oauth_client(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    hosting.delete_oauth_client(&authed.account, &id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(super) async fn admin_reset_oauth_clients(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
) -> Result<Json<Vec<AdminMcpOAuthClientView>>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let clients = hosting.reset_oauth_clients(&authed.account).await?;
    Ok(Json(clients))
}

pub(super) async fn admin_list_account_credits(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
) -> Result<Json<AdminCreditsOverview>, HostApiError> {
    let overview = hosting.admin_list_account_credits(&authed.account).await?;
    Ok(Json(overview))
}

pub(super) async fn admin_account_credit_detail(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<AdminAccountCreditDetail>, HostApiError> {
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let detail = hosting
        .admin_account_credit_detail(&authed.account, id)
        .await?;
    Ok(Json(detail))
}

pub(super) async fn admin_grant_account_credit(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_grant_account_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

pub(super) async fn admin_revoke_account_credit(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<CreditAdjustRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let amount = request.resolve_micro_usd()?;
    let credit = hosting
        .admin_revoke_account_credit(&authed.account, id, amount, request.note.as_deref())
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

pub(super) async fn admin_set_account_credit_suspended(
    State(hosting): State<Arc<ControlPlane>>,
    headers: HeaderMap,
    authed: HostAuthed,
    AxumPath(id): AxumPath<String>,
    Json(request): Json<SetCreditSuspendedRequest>,
) -> Result<Json<AdminCreditAdjustmentResponse>, HostApiError> {
    require_admin_origin(&headers, &hosting)?;
    let id: Id = id
        .parse()
        .map_err(|_| HostApiError::not_found("no such Account"))?;
    let credit = hosting
        .admin_set_account_credit_suspended(&authed.account, id, request.suspended)
        .await?;
    Ok(Json(AdminCreditAdjustmentResponse {
        credit: (&credit).into(),
    }))
}

pub(super) async fn admin_deployment_usage(
    State(hosting): State<Arc<ControlPlane>>,
    authed: HostAuthed,
    Query(query): Query<AdminUsageQuery>,
) -> Result<Json<Value>, HostApiError> {
    let period = parse_usage_period(query.period.as_deref())?;
    let space_filter = match query.space_id.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            raw.parse::<Id>()
                .map_err(|_| HostApiError::invalid("invalid space_id"))?,
        ),
        None => None,
    };
    let account_filter = match query.account_id.as_deref().filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            raw.parse::<Id>()
                .map_err(|_| HostApiError::invalid("invalid account_id"))?,
        ),
        None => None,
    };
    let kind = match query.kind.as_deref().filter(|kind| !kind.is_empty()) {
        None => neha::usage::UsageKindFilter::All,
        Some(raw) => neha::usage::UsageKindFilter::parse(raw).ok_or_else(|| {
            HostApiError::invalid("unknown usage kind; use all, model, or compute")
        })?,
    };
    let summary = hosting
        .admin_deployment_usage(&authed.account, period, space_filter, account_filter, kind)
        .await?;
    Ok(Json(json!(summary)))
}

#[cfg(test)]
mod tests {
    use super::CreditAdjustRequest;

    #[test]
    fn credit_adjust_request_accepts_credits_and_legacy_usd_fields() {
        let by_credits: CreditAdjustRequest =
            serde_json::from_str(r#"{"amount_credits":"5000"}"#).unwrap();
        assert_eq!(by_credits.resolve_micro_usd().ok(), Some(5_000_000));

        let by_milli: CreditAdjustRequest =
            serde_json::from_str(r#"{"amount_milli_credits":2500000}"#).unwrap();
        assert_eq!(by_milli.resolve_micro_usd().ok(), Some(2_500_000));

        let by_legacy_usd: CreditAdjustRequest =
            serde_json::from_str(r#"{"amount_usd":"5.00"}"#).unwrap();
        assert_eq!(by_legacy_usd.resolve_micro_usd().ok(), Some(5_000_000));

        let by_legacy_micro: CreditAdjustRequest =
            serde_json::from_str(r#"{"amount_micro_usd":1000000}"#).unwrap();
        assert_eq!(by_legacy_micro.resolve_micro_usd().ok(), Some(1_000_000));

        let empty: CreditAdjustRequest = serde_json::from_str(r#"{}"#).unwrap();
        assert!(empty.resolve_micro_usd().is_err());
    }

    #[tokio::test]
    async fn admin_update_admission_rejects_missing_origin() {
        use axum::body::Body;
        use axum::http::header::{CONTENT_TYPE, COOKIE, HOST, ORIGIN};
        use axum::http::{Method, Request, StatusCode};
        use serde_json::json;

        use crate::control_plane::test_support::ControlPlaneFixture;

        let fixture = ControlPlaneFixture::hosted().await;
        let operator = fixture
            .create_account("operator@example.com", "Operator", true)
            .await;
        let cookie = fixture.sign_in(&operator).await;

        // Missing Origin must be refused on PATCH /api/host/admin/admission.
        let missing_origin = Request::builder()
            .method(Method::PATCH)
            .uri("/api/host/admin/admission")
            .header(HOST, "neha.test")
            .header(COOKIE, &cookie)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "registration_mode": "open" }).to_string(),
            ))
            .expect("request without Origin");
        let response = fixture.send(missing_origin).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            fixture
                .control
                .admission_settings()
                .await
                .expect("admission settings")
                .registration_mode,
            crate::RegistrationMode::InviteOnly
        );

        // Matching deployment Origin succeeds.
        let with_origin = Request::builder()
            .method(Method::PATCH)
            .uri("/api/host/admin/admission")
            .header(HOST, "neha.test")
            .header(ORIGIN, "http://neha.test")
            .header(COOKIE, &cookie)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "registration_mode": "open" }).to_string(),
            ))
            .expect("request with matching Origin");
        let ok = fixture.send(with_origin).await;
        assert_eq!(ok.status(), StatusCode::OK);
    }
}
