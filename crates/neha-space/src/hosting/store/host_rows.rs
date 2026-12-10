//! Backend-neutral Host-row decoding and billing validation.
//!
//! SQLite and PostgreSQL return the same Host rows in the same column order;
//! only the sqlx row type differs. The six Deployment billing rows, the
//! Deployment configuration row, and the credential rows are decoded once here
//! and instantiated for both backends, so a field or nullability change cannot
//! drift between them.

use neha::id::Id;
use neha::usage::Usage;
use sqlx::{ColumnIndex, Decode, Row, Type};

use crate::hosting::store::{
    HostComputeUsageRow, HostDeploymentConfig, HostDeploymentUsageRow, HostModelRecord,
    HostProviderRecord, HostSpaceCreditGrant, HostSpaceCreditRecord,
};

use super::HostError;

pub(crate) fn parse_id_col(raw: String) -> Result<Id, sqlx::Error> {
    raw.parse().map_err(|_| sqlx::Error::RowNotFound)
}

/// Reads one integer column from either backend row.
///
/// SQLite stores every integer as `INTEGER` while the PostgreSQL Host ledger
/// declares its counters `INTEGER`, so one shared decoder must accept both
/// `INT4` and `INT8`. The `i64` read covers SQLite and PostgreSQL `BIGINT`;
/// the `i32` fallback covers PostgreSQL `INTEGER`.
fn integer_column<'r, R>(row: &'r R, column: &'r str) -> Result<i64, sqlx::Error>
where
    R: Row,
    &'r str: ColumnIndex<R>,
    i64: Decode<'r, R::Database> + Type<R::Database>,
    i32: Decode<'r, R::Database> + Type<R::Database>,
{
    match row.try_get::<i64, _>(column) {
        Ok(value) => Ok(value),
        Err(_) => row.try_get::<i32, _>(column).map(i64::from),
    }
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

macro_rules! impl_billing_rows {
    ($module:ident, $row:ty) => {
        pub(crate) mod $module {
            use super::*;

            pub(crate) fn provider_from_row(row: &$row) -> Result<HostProviderRecord, sqlx::Error> {
                Ok(HostProviderRecord {
                    id: parse_id_col(row.try_get("id")?)?,
                    name: row.try_get("name")?,
                    protocol: row.try_get("protocol")?,
                    base_url: row.try_get("base_url")?,
                    vendor: row.try_get("vendor")?,
                    sealed_api_key: row.try_get("sealed_api_key")?,
                    enabled: row.try_get::<i64, _>("enabled")? != 0,
                    created_at: row.try_get("created_at")?,
                    updated_at: row.try_get("updated_at")?,
                })
            }

            pub(crate) fn model_from_row(row: &$row) -> Result<HostModelRecord, sqlx::Error> {
                let thinking_json: Option<String> = row.try_get("thinking_json")?;
                let pricing_json: Option<String> = row.try_get("pricing_json")?;
                Ok(HostModelRecord {
                    id: parse_id_col(row.try_get("id")?)?,
                    provider_id: parse_id_col(row.try_get("provider_id")?)?,
                    name: row.try_get("name")?,
                    display_name: row.try_get("display_name")?,
                    context_limit: u32::try_from(row.try_get::<i64, _>("context_limit")?)
                        .unwrap_or(0),
                    max_output: u32::try_from(row.try_get::<i64, _>("max_output")?).unwrap_or(0),
                    reads_images: row.try_get::<i64, _>("reads_images")? != 0,
                    tools: row.try_get::<i64, _>("tools")? != 0,
                    thinking: thinking_json.and_then(|raw| serde_json::from_str(&raw).ok()),
                    pricing: pricing_json.and_then(|raw| serde_json::from_str(&raw).ok()),
                    published: row.try_get::<i64, _>("published")? != 0,
                    created_at: row.try_get("created_at")?,
                    updated_at: row.try_get("updated_at")?,
                })
            }

            pub(crate) fn credit_from_row(
                row: &$row,
            ) -> Result<HostSpaceCreditRecord, sqlx::Error> {
                Ok(HostSpaceCreditRecord {
                    space_id: parse_id_col(row.try_get("space_id")?)?,
                    granted_micro_usd: u64::try_from(row.try_get::<i64, _>("granted_micro_usd")?)
                        .unwrap_or(0),
                    spent_micro_usd: u64::try_from(row.try_get::<i64, _>("spent_micro_usd")?)
                        .unwrap_or(0),
                    compute_spent_micro_usd: u64::try_from(
                        row.try_get::<i64, _>("compute_spent_micro_usd")?,
                    )
                    .unwrap_or(0),
                    suspended: row.try_get::<i64, _>("suspended")? != 0,
                    updated_at: row.try_get("updated_at")?,
                })
            }

            pub(crate) fn grant_from_row(row: &$row) -> Result<HostSpaceCreditGrant, sqlx::Error> {
                let created_by: Option<String> = row.try_get("created_by")?;
                Ok(HostSpaceCreditGrant {
                    id: parse_id_col(row.try_get("id")?)?,
                    space_id: parse_id_col(row.try_get("space_id")?)?,
                    kind: row.try_get("kind")?,
                    amount_micro_usd: row.try_get("amount_micro_usd")?,
                    note: row.try_get("note")?,
                    created_by: created_by.map(parse_id_col).transpose()?,
                    created_at: row.try_get("created_at")?,
                })
            }

            pub(crate) fn usage_from_row(
                row: &$row,
            ) -> Result<HostDeploymentUsageRow, sqlx::Error> {
                let model_id: Option<String> = row.try_get("model_id")?;
                Ok(HostDeploymentUsageRow {
                    id: parse_id_col(row.try_get("id")?)?,
                    idempotency_key: row.try_get("idempotency_key")?,
                    space_id: parse_id_col(row.try_get("space_id")?)?,
                    provider_id: parse_id_col(row.try_get("provider_id")?)?,
                    model_id: model_id.map(parse_id_col).transpose()?,
                    model_name: row.try_get("model_name")?,
                    usage: Usage {
                        uncached_input: u64::try_from(row.try_get::<i64, _>("uncached_input")?)
                            .unwrap_or(0),
                        cache_read: u64::try_from(row.try_get::<i64, _>("cache_read")?)
                            .unwrap_or(0),
                        cache_write: u64::try_from(row.try_get::<i64, _>("cache_write")?)
                            .unwrap_or(0),
                        output: u64::try_from(row.try_get::<i64, _>("output")?).unwrap_or(0),
                        reasoning: u64::try_from(row.try_get::<i64, _>("reasoning")?).unwrap_or(0),
                    },
                    cost_micro_usd: u64::try_from(row.try_get::<i64, _>("cost_micro_usd")?)
                        .unwrap_or(0),
                    cache_savings_micro_usd: u64::try_from(
                        row.try_get::<i64, _>("cache_savings_micro_usd")?,
                    )
                    .unwrap_or(0),
                    created_at: row.try_get("created_at")?,
                    month_key: row.try_get("month_key")?,
                    day_key: row.try_get("day_key")?,
                })
            }

            pub(crate) fn compute_usage_from_row(
                row: &$row,
            ) -> Result<HostComputeUsageRow, sqlx::Error> {
                Ok(HostComputeUsageRow {
                    id: parse_id_col(row.try_get("id")?)?,
                    idempotency_key: row.try_get("idempotency_key")?,
                    space_id: parse_id_col(row.try_get("space_id")?)?,
                    computer_id: parse_id_col(row.try_get("computer_id")?)?,
                    session_id: row.try_get("session_id")?,
                    slice_index: u64::try_from(integer_column(row, "slice_index")?).unwrap_or(0),
                    duration_seconds: u64::try_from(integer_column(row, "duration_seconds")?)
                        .unwrap_or(0),
                    rate_micro_usd_per_hour: u64::try_from(integer_column(
                        row,
                        "rate_micro_usd_per_hour",
                    )?)
                    .unwrap_or(0),
                    cost_micro_usd: u64::try_from(integer_column(row, "cost_micro_usd")?)
                        .unwrap_or(0),
                    created_at: row.try_get("created_at")?,
                    month_key: row.try_get("month_key")?,
                    day_key: row.try_get("day_key")?,
                })
            }

            pub(crate) fn deployment_config_from_row(
                row: &$row,
            ) -> Result<HostDeploymentConfig, HostError> {
                let default_model_id: Option<String> = row.try_get("default_model_id")?;
                let registration_mode: Option<String> = row.try_get("registration_mode")?;
                let registration_mode = registration_mode
                    .as_deref()
                    .map(crate::config::RegistrationMode::parse)
                    .transpose()
                    .map_err(|error| HostError::Invalid(error.to_string()))?;
                let default_space_quota: Option<i64> = row.try_get("default_space_quota")?;
                Ok(HostDeploymentConfig {
                    managed_models_paused: row.try_get::<i64, _>("managed_models_paused")? != 0,
                    hosted_compute_rate_micro_usd_per_hour: u64::try_from(
                        row.try_get::<i64, _>("hosted_compute_rate_micro_usd_per_hour")?,
                    )
                    .unwrap_or(0),
                    hosted_compute_paused: row.try_get::<i64, _>("hosted_compute_paused")? != 0,
                    default_initial_credit_micro_usd: u64::try_from(
                        row.try_get::<i64, _>("default_initial_credit_micro_usd")?,
                    )
                    .unwrap_or(0),
                    default_model_id: default_model_id.map(parse_id_col).transpose()?,
                    registration_mode,
                    default_space_quota: default_space_quota
                        .and_then(|value| u32::try_from(value).ok()),
                    updated_at: row.try_get("updated_at")?,
                })
            }
        }
    };
}

impl_billing_rows!(sqlite, sqlx::sqlite::SqliteRow);
#[cfg(feature = "postgres")]
impl_billing_rows!(postgres, sqlx::postgres::PgRow);

macro_rules! impl_security_rows {
    ($module:ident, $row:ty, $current_session:expr) => {
        pub(crate) mod $module {
            use base64::Engine as _;
            use base64::engine::general_purpose::URL_SAFE_NO_PAD;
            use sqlx::Row;

            use crate::hosting::store::{HostAuthenticator, HostPasskey};

            use super::parse_id_col;

            pub(crate) fn passkey_from_row(row: &$row) -> Result<HostPasskey, sqlx::Error> {
                let account_id: String = row.try_get("account_id")?;
                Ok(HostPasskey {
                    credential_id: row.try_get("credential_id")?,
                    account_id: account_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
                    passkey_json: row.try_get("passkey_json")?,
                    name: row.try_get("name")?,
                    created_at: row.try_get("created_at")?,
                })
            }

            pub(crate) fn passkey_view_from_row(
                row: &$row,
            ) -> Result<crate::passkey::PasskeyView, sqlx::Error> {
                let credential_id: Vec<u8> = row.try_get("credential_id")?;
                let count: i64 = row.try_get("session_count")?;
                Ok(crate::passkey::PasskeyView {
                    id: URL_SAFE_NO_PAD.encode(credential_id),
                    created_at: row.try_get("created_at")?,
                    name: row.try_get("name")?,
                    current_session: ($current_session)(row)?,
                    session_count: u32::try_from(count).unwrap_or_default(),
                })
            }

            pub(crate) fn authenticator_from_row(
                row: &$row,
            ) -> Result<HostAuthenticator, sqlx::Error> {
                let account_id: String = row.try_get("account_id")?;
                Ok(HostAuthenticator {
                    account_id: parse_id_col(account_id)?,
                    sealed_seed: row.try_get("sealed_seed")?,
                    confirmed: row.try_get::<i64, _>("confirmed")? != 0,
                    last_step: row.try_get("last_step")?,
                    updated_at: row.try_get("updated_at")?,
                })
            }
        }
    };
}

impl_security_rows!(
    sqlite_security,
    sqlx::sqlite::SqliteRow,
    |row: &sqlx::sqlite::SqliteRow| -> Result<bool, sqlx::Error> {
        Ok(row.try_get::<i64, _>("current_session")? != 0)
    }
);
#[cfg(feature = "postgres")]
impl_security_rows!(
    postgres_security,
    sqlx::postgres::PgRow,
    |row: &sqlx::postgres::PgRow| -> Result<bool, sqlx::Error> {
        row.try_get::<bool, _>("current_session")
    }
);

/// The passkey limit in the database's integer range.
pub(crate) fn passkey_limit() -> i64 {
    i64::try_from(crate::identity::MAX_PASSKEYS).unwrap_or(i64::MAX)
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
) -> Result<crate::hosting::store::HostSession, HostError> {
    if inserted != 1 {
        return Err(HostError::AccountDisabled);
    }
    Ok(crate::hosting::store::HostSession {
        id,
        account_id: account,
        kind: kind.to_owned(),
        name: name.to_owned(),
        passkey_id: credential_id.map(<[u8]>::to_vec),
        created_at: now,
        last_seen: now,
    })
}
