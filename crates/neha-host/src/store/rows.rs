//! Unified Host row decoding and billing/security validation helpers.
//!
//! SQLite and PostgreSQL execute the same Host queries and return the same
//! column names through [`neha_sql::db::DbRow`]; every Host row type is
//! decoded once here with zero dialect duplication.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::OAuthTokenAuthMethod;
use neha::seq::Seq;
#[cfg(any(test, feature = "test-support"))]
use neha::usage::Usage;
use neha_sql::db::DbRow;
use serde::de::DeserializeOwned;

use crate::store::{
    HostAccount, HostAccountCreditGrant, HostAccountCreditRecord, HostAuthenticator,
    HostDeploymentConfig, HostError, HostIdentity, HostInvitation, HostMcpOAuthClientRecord,
    HostModelRecord, HostPasskey, HostPluginIndex, HostPluginSettings, HostProviderRecord,
    HostSession, HostSpace, HostSpaceInvitation, HostSpaceMember, SpaceInvitationKind, SpaceStatus,
};
#[cfg(any(test, feature = "test-support"))]
use crate::store::{HostComputeUsageRow, HostDeploymentUsageRow};

pub(crate) fn account_from_row(row: &DbRow) -> Result<HostAccount, sqlx::Error> {
    Ok(HostAccount {
        id: row.get_id("id")?,
        email: row.get_opt_str("email")?,
        username: row.get_opt_str("username")?,
        email_verified: row.get_flag("email_verified")?,
        display_name: row.get_str("display_name")?,
        is_operator: row.get_flag("is_operator")?,
        space_quota: u32::try_from(row.get_i64("space_quota")?).unwrap_or(0),
        status: row.get_str("status")?,
        created_at: row.get_i64("created_at")?,
    })
}

pub(crate) fn identity_from_row(row: &DbRow) -> Result<HostIdentity, sqlx::Error> {
    Ok(HostIdentity {
        id: row.get_id("id")?,
        account_id: row.get_id("account_id")?,
        provider_id: row.get_str("provider_id")?,
        subject: row.get_str("subject")?,
        email: row.get_opt_str("email")?,
        created_at: row.get_i64("created_at")?,
    })
}

pub(crate) fn invitation_from_row(row: &DbRow, now: i64) -> Result<HostInvitation, sqlx::Error> {
    let expires_at = row.get_i64("expires_at")?;
    Ok(HostInvitation {
        id: row.get_id("id")?,
        quota: u32::try_from(row.get_i64("quota")?).map_err(|_| sqlx::Error::RowNotFound)?,
        created_by: row.get_id("created_by")?,
        created_at: row.get_i64("created_at")?,
        expires_at,
        used_at: row.get_opt_i64("used_at")?,
        used_by: row.get_opt_id("used_by")?,
        expires: expires_at <= now,
    })
}

pub(crate) fn space_member_from_row(row: &DbRow) -> Result<HostSpaceMember, sqlx::Error> {
    Ok(HostSpaceMember {
        account_id: row.get_id("account_id")?,
        email: row.get_opt_str("email")?,
        username: row.get_opt_str("username")?,
        display_name: row.get_str("display_name")?,
        role: row.get_str("role")?,
        joined_at: row.get_i64("joined_at")?,
        is_operator: row.get_flag("is_operator")?,
        has_authenticator: row.get_bool("has_authenticator")?,
        subject: row.get_opt_str("subject")?,
    })
}

pub(crate) fn space_invitation_from_row(row: &DbRow) -> Result<HostSpaceInvitation, sqlx::Error> {
    // A direct invitation carries no bearer token, so its absent digest is the
    // one column that tells the two kinds apart after a read.
    let kind = if row.get_opt_bytes("token_hash")?.is_some() {
        SpaceInvitationKind::Link
    } else {
        SpaceInvitationKind::Direct
    };
    Ok(HostSpaceInvitation {
        id: row.get_id("id")?,
        space_id: row.get_id("space_id")?,
        created_by: row.get_id("created_by")?,
        created_at: row.get_i64("created_at")?,
        expires_at: row.get_i64("expires_at")?,
        used_at: row.get_opt_i64("used_at")?,
        used_by: row.get_opt_id("used_by")?,
        revoked_at: row.get_opt_i64("revoked_at")?,
        label: row.get_opt_str("label")?,
        max_uses: u32::try_from(row.get_i64("max_uses")?).unwrap_or(1),
        use_count: u32::try_from(row.get_i64("use_count")?).unwrap_or(0),
        recipient: row.get_opt_str("recipient_identifier")?,
        declined_at: row.get_opt_i64("declined_at")?,
        kind,
        landing_kind: row.get_opt_str("landing_kind")?,
        landing_id: row.get_opt_id("landing_id")?,
    })
}

/// One received direct invitation with its Space and inviter facts.
pub struct ReceivedSpaceInvitationRow {
    /// The invitation itself.
    pub invitation: HostSpaceInvitation,
    /// The Space's readable name.
    pub space_name: String,
    /// The Space's routing address.
    pub space_address: String,
    /// The inviter's display name, falling back to its identifier.
    pub inviter: String,
}

/// Decodes one joined received-invitation row.
pub(crate) fn received_space_invitation_from_row(
    row: &DbRow,
) -> Result<ReceivedSpaceInvitationRow, sqlx::Error> {
    let invitation = space_invitation_from_row(row)?;
    let display_name = row.get_str("inviter_display_name")?;
    let inviter = if display_name.trim().is_empty() {
        row.get_opt_str("inviter_username")?
            .filter(|value| !value.trim().is_empty())
            .or(row
                .get_opt_str("inviter_email")?
                .filter(|value| !value.trim().is_empty()))
            .unwrap_or_default()
    } else {
        display_name
    };
    Ok(ReceivedSpaceInvitationRow {
        invitation,
        space_name: row.get_str("space_name")?,
        space_address: row.get_str("space_address")?,
        inviter,
    })
}

pub(crate) fn space_from_row(row: &DbRow) -> Result<HostSpace, sqlx::Error> {
    let status_text = row.get_str("status")?;
    let status = SpaceStatus::parse(&status_text).ok_or_else(|| sqlx::Error::ColumnDecode {
        index: "status".to_owned(),
        source: Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unknown Space status `{status_text}`"),
        )),
    })?;
    Ok(HostSpace {
        id: row.get_id("id")?,
        address: row.get_str("address")?,
        custom_host: row.get_opt_str("custom_host")?,
        name: row.get_str("name")?,
        owner_account_id: row.get_id("owner_account_id")?,
        status,
        created_at: row.get_i64("created_at")?,
        deleted_at: row.get_opt_i64("deleted_at")?,
        directory_synced_seq: row
            .get_opt_i64("directory_synced_seq")?
            .and_then(Seq::from_i64)
            .filter(|seq| *seq > Seq::ZERO),
        compute_pool: row.get_str("compute_pool")?,
    })
}

pub(crate) fn provider_from_row(row: &DbRow) -> Result<HostProviderRecord, sqlx::Error> {
    Ok(HostProviderRecord {
        id: row.get_id("id")?,
        name: row.get_str("name")?,
        protocol: row.get_str("protocol")?,
        base_url: row.get_str("base_url")?,
        vendor: row.get_opt_str("vendor")?,
        sealed_api_key: row.get_bytes("sealed_api_key")?,
        enabled: row.get_flag("enabled")?,
        created_at: row.get_i64("created_at")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

pub(crate) fn model_from_row(row: &DbRow) -> Result<HostModelRecord, sqlx::Error> {
    let thinking_json = row.get_opt_str("thinking_json")?;
    let pricing_json = row.get_opt_str("pricing_json")?;
    Ok(HostModelRecord {
        id: row.get_id("id")?,
        provider_id: row.get_id("provider_id")?,
        name: row.get_str("name")?,
        display_name: row.get_opt_str("display_name")?,
        context_limit: u32::try_from(row.get_i64("context_limit")?).unwrap_or(0),
        max_output: u32::try_from(row.get_i64("max_output")?).unwrap_or(0),
        reads_images: row.get_flag("reads_images")?,
        tools: row.get_flag("tools")?,
        thinking: thinking_json.and_then(|raw| serde_json::from_str(&raw).ok()),
        pricing: pricing_json.and_then(|raw| serde_json::from_str(&raw).ok()),
        published: row.get_flag("published")?,
        created_at: row.get_i64("created_at")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

pub(crate) fn credit_from_row(row: &DbRow) -> Result<HostAccountCreditRecord, sqlx::Error> {
    Ok(HostAccountCreditRecord {
        account_id: row.get_id("account_id")?,
        granted_micro_usd: u64::try_from(row.get_i64("granted_micro_usd")?).unwrap_or(0),
        spent_micro_usd: u64::try_from(row.get_i64("spent_micro_usd")?).unwrap_or(0),
        compute_spent_micro_usd: u64::try_from(row.get_i64("compute_spent_micro_usd")?)
            .unwrap_or(0),
        suspended: row.get_flag("suspended")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

pub(crate) fn grant_from_row(row: &DbRow) -> Result<HostAccountCreditGrant, sqlx::Error> {
    Ok(HostAccountCreditGrant {
        id: row.get_id("id")?,
        account_id: row.get_id("account_id")?,
        kind: row.get_str("kind")?,
        amount_micro_usd: row.get_i64("amount_micro_usd")?,
        note: row.get_opt_str("note")?,
        created_by: row.get_opt_id("created_by")?,
        created_at: row.get_i64("created_at")?,
    })
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn usage_from_row(row: &DbRow) -> Result<HostDeploymentUsageRow, sqlx::Error> {
    Ok(HostDeploymentUsageRow {
        id: row.get_id("id")?,
        idempotency_key: row.get_str("idempotency_key")?,
        space_id: row.get_id("space_id")?,
        account_id: row.get_opt_id("account_id")?,
        provider_id: row.get_id("provider_id")?,
        model_id: row.get_opt_id("model_id")?,
        model_name: row.get_str("model_name")?,
        usage: Usage {
            uncached_input: u64::try_from(row.get_i64("uncached_input")?).unwrap_or(0),
            cache_read: u64::try_from(row.get_i64("cache_read")?).unwrap_or(0),
            cache_write: u64::try_from(row.get_i64("cache_write")?).unwrap_or(0),
            output: u64::try_from(row.get_i64("output")?).unwrap_or(0),
            reasoning: u64::try_from(row.get_i64("reasoning")?).unwrap_or(0),
            web_search_requests: u64::try_from(row.get_i64("web_search_requests")?.max(0))
                .unwrap_or(0),
        },
        cost_micro_usd: u64::try_from(row.get_i64("cost_micro_usd")?).unwrap_or(0),
        cache_savings_micro_usd: u64::try_from(row.get_i64("cache_savings_micro_usd")?)
            .unwrap_or(0),
        created_at: row.get_i64("created_at")?,
        month_key: row.get_str("month_key")?,
        day_key: row.get_str("day_key")?,
    })
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) fn compute_usage_from_row(row: &DbRow) -> Result<HostComputeUsageRow, sqlx::Error> {
    Ok(HostComputeUsageRow {
        id: row.get_id("id")?,
        idempotency_key: row.get_str("idempotency_key")?,
        space_id: row.get_id("space_id")?,
        account_id: row.get_opt_id("account_id")?,
        computer_id: row.get_id("computer_id")?,
        session_id: row.get_str("session_id")?,
        slice_index: u64::try_from(row.get_i64("slice_index")?).unwrap_or(0),
        duration_seconds: u64::try_from(row.get_i64("duration_seconds")?).unwrap_or(0),
        rate_micro_usd_per_hour: u64::try_from(row.get_i64("rate_micro_usd_per_hour")?)
            .unwrap_or(0),
        cost_micro_usd: u64::try_from(row.get_i64("cost_micro_usd")?).unwrap_or(0),
        created_at: row.get_i64("created_at")?,
        month_key: row.get_str("month_key")?,
        day_key: row.get_str("day_key")?,
    })
}

pub(crate) fn deployment_config_from_row(row: &DbRow) -> Result<HostDeploymentConfig, HostError> {
    let registration_mode = row
        .get_opt_str("registration_mode")?
        .as_deref()
        .map(crate::RegistrationMode::parse)
        .transpose()
        .map_err(|error| HostError::Invalid(error.to_string()))?;
    let default_space_quota = row
        .get_opt_i64("default_space_quota")?
        .and_then(|value| u32::try_from(value).ok());
    let web_search = row
        .get_opt_str("web_search_json")?
        .map(|raw| {
            let config: neha::surface::StoredWebSearchConfig =
                serde_json::from_str(&raw).map_err(|error| {
                    HostError::Invalid(format!(
                        "invalid host_deployment_config.web_search_json: {error}"
                    ))
                })?;
            config.validate(true).map_err(HostError::Invalid)?;
            Ok::<_, HostError>(config)
        })
        .transpose()?;
    let catalog_credits_per_usd_raw = row
        .get_opt_i64("catalog_credits_per_usd")?
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| {
            (neha::usage::MIN_CATALOG_CREDITS_PER_USD..=neha::usage::MAX_CATALOG_CREDITS_PER_USD)
                .contains(value)
        });
    Ok(HostDeploymentConfig {
        managed_models_paused: row.get_flag("managed_models_paused")?,
        hosted_compute_rate_micro_usd_per_hour: u64::try_from(
            row.get_i64("hosted_compute_rate_micro_usd_per_hour")?,
        )
        .unwrap_or(0),
        hosted_compute_rate_configured: row.get_flag("hosted_compute_rate_configured")?,
        hosted_compute_paused: row.get_flag("hosted_compute_paused")?,
        default_initial_credit_micro_usd: u64::try_from(
            row.get_i64("default_initial_credit_micro_usd")?,
        )
        .unwrap_or(0),
        catalog_credits_per_usd: catalog_credits_per_usd_raw
            .unwrap_or(neha::usage::DEFAULT_CATALOG_CREDITS_PER_USD),
        catalog_credits_per_usd_configured: catalog_credits_per_usd_raw.is_some(),
        default_model_id: row.get_opt_id("default_model_id")?,
        registration_mode,
        default_space_quota,
        web_search,
        updated_at: row.get_i64("updated_at")?,
    })
}

fn settings_json<T: DeserializeOwned>(raw: &str, column: &str) -> Result<T, HostError> {
    serde_json::from_str(raw).map_err(|error| {
        HostError::Invalid(format!("invalid host_plugin_settings.{column}: {error}"))
    })
}

pub(crate) fn plugin_settings_from_row(row: &DbRow) -> Result<HostPluginSettings, HostError> {
    let indexes: Vec<HostPluginIndex> =
        settings_json(&row.get_str("indexes_json")?, "indexes_json")?;
    Ok(HostPluginSettings {
        configured: row.get_flag("configured")?,
        builtin_index: row.get_flag("builtin_index")?,
        hidden_builtins: settings_json(
            &row.get_str("hidden_builtins_json")?,
            "hidden_builtins_json",
        )?,
        indexes,
        sources: settings_json(&row.get_str("sources_json")?, "sources_json")?,
        public_directory_kind: row.get_opt_str("public_directory_kind")?,
        public_directory_url: row.get_opt_str("public_directory_url")?,
        allow_custom_mcp_urls: row.get_flag("allow_custom_mcp_urls")?,
        oauth_clients_configured: row.get_flag("oauth_clients_configured")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

pub(crate) fn mcp_oauth_client_from_row(
    row: &DbRow,
) -> Result<HostMcpOAuthClientRecord, HostError> {
    Ok(HostMcpOAuthClientRecord {
        id: row.get_id("id")?,
        url: row.get_str("url")?,
        label: row.get_opt_str("label")?,
        client_id: row.get_str("client_id")?,
        sealed_client_secret: row.get_opt_bytes("sealed_client_secret")?,
        auth_method: oauth_auth_method_from_str(&row.get_str("auth_method")?)?,
        scopes: row.get_opt_str("scopes")?,
        send_resource: row.get_flag("send_resource")?,
        created_at: row.get_i64("created_at")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

/// Decodes one stored OAuth client authentication method.
pub(crate) fn oauth_auth_method_from_str(
    auth_method: &str,
) -> Result<OAuthTokenAuthMethod, HostError> {
    match auth_method {
        "none" => Ok(OAuthTokenAuthMethod::None),
        "client_secret_basic" => Ok(OAuthTokenAuthMethod::ClientSecretBasic),
        "client_secret_post" => Ok(OAuthTokenAuthMethod::ClientSecretPost),
        other => Err(HostError::Invalid(format!(
            "unknown Deployment OAuth client auth method {other:?}"
        ))),
    }
}

/// Decodes one Deployment OAuth client from a plugin snapshot's `oauth_*`
/// columns, returning `None` when the `LEFT JOIN` matched no client.
pub(crate) fn snapshot_mcp_oauth_client_from_row(
    row: &DbRow,
) -> Result<Option<HostMcpOAuthClientRecord>, HostError> {
    if row.get_opt_id("oauth_id")?.is_none() {
        return Ok(None);
    }
    Ok(Some(HostMcpOAuthClientRecord {
        id: row.get_id("oauth_id")?,
        url: row.get_str("oauth_url")?,
        label: row.get_opt_str("oauth_label")?,
        client_id: row.get_str("oauth_client_id")?,
        sealed_client_secret: row.get_opt_bytes("oauth_sealed_client_secret")?,
        auth_method: oauth_auth_method_from_str(&row.get_str("oauth_auth_method")?)?,
        scopes: row.get_opt_str("oauth_scopes")?,
        send_resource: row.get_flag("oauth_send_resource")?,
        created_at: row.get_i64("oauth_created_at")?,
        updated_at: row.get_i64("oauth_updated_at")?,
    }))
}

pub(crate) fn passkey_from_row(row: &DbRow) -> Result<HostPasskey, sqlx::Error> {
    Ok(HostPasskey {
        credential_id: row.get_bytes("credential_id")?,
        account_id: row.get_id("account_id")?,
        passkey_json: row.get_str("passkey_json")?,
        name: row.get_opt_str("name")?,
        created_at: row.get_i64("created_at")?,
    })
}

pub(crate) fn passkey_view_from_row(
    row: &DbRow,
) -> Result<crate::passkey::PasskeyView, sqlx::Error> {
    let credential_id = row.get_bytes("credential_id")?;
    let count = row.get_i64("session_count")?;
    Ok(crate::passkey::PasskeyView {
        id: URL_SAFE_NO_PAD.encode(credential_id),
        created_at: row.get_i64("created_at")?,
        name: row.get_opt_str("name")?,
        current_session: row.get_bool("current_session")?,
        session_count: u32::try_from(count).unwrap_or_default(),
    })
}

pub(crate) fn authenticator_from_row(row: &DbRow) -> Result<HostAuthenticator, sqlx::Error> {
    Ok(HostAuthenticator {
        account_id: row.get_id("account_id")?,
        sealed_seed: row.get_bytes("sealed_seed")?,
        confirmed: row.get_flag("confirmed")?,
        last_step: row.get_opt_i64("last_step")?,
        updated_at: row.get_i64("updated_at")?,
    })
}

/// Validates one credit grant/revoke amount and returns it in database range.
pub(crate) fn positive_micro_usd(amount: u64, noun: &str) -> Result<i64, HostError> {
    if amount == 0 {
        return Err(HostError::Invalid(format!(
            "{noun} amount must be positive"
        )));
    }
    i64::try_from(amount).map_err(|_| HostError::Invalid(format!("{noun} amount is out of range")))
}

/// Refuses a grant that would overflow the stored `i64` credit balance.
pub(crate) fn ensure_grant_capacity(
    current_granted: Option<i64>,
    amount: i64,
) -> Result<(), HostError> {
    if let Some(existing) = current_granted
        && existing.checked_add(amount).is_none()
    {
        return Err(HostError::Invalid(
            "grant amount exceeds maximum credit balance".to_owned(),
        ));
    }
    Ok(())
}

/// The passkey limit in the database's integer range.
pub(crate) fn passkey_limit() -> i64 {
    i64::try_from(crate::passkey::MAX_PASSKEYS).unwrap_or(i64::MAX)
}

/// Maps the insert-and-count observation onto the caller's error contract.
pub(crate) fn passkey_insert_error(live: i64, count: i64) -> HostError {
    if live == 0 {
        HostError::SessionEnded
    } else if count >= passkey_limit() {
        HostError::PasskeyLimit
    } else {
        HostError::PasskeyMissing
    }
}

/// Builds the ordinary Session a verified passkey or Authenticator issues.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inserted_session(
    inserted: u64,
    id: Id,
    account: Id,
    credential_id: Option<&[u8]>,
    kind: &str,
    name: &str,
    now: i64,
) -> Result<HostSession, HostError> {
    if inserted != 1 {
        return Err(HostError::AccountDisabled);
    }
    Ok(HostSession {
        id,
        account_id: account,
        kind: kind.to_owned(),
        name: name.to_owned(),
        passkey_id: credential_id.map(<[u8]>::to_vec),
        created_at: now,
        last_seen: now,
    })
}

pub(crate) fn parse_revocation_credentials(rows: Vec<DbRow>) -> Result<Vec<(Id, Id)>, HostError> {
    rows.into_iter()
        .map(|row| {
            let space = row
                .col_str(0)?
                .parse()
                .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?;
            let session = row
                .col_str(1)?
                .parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))?;
            Ok((space, session))
        })
        .collect()
}
