//! Record-row decoding shared by the SQLite and PostgreSQL stores.
//!
//! Both backends store an event and a usage ledger row in the same portable
//! columns. Only the sqlx row type (and the `INTEGER` width of the one
//! deployment flag) differs, so the decode rules live here once and are
//! instantiated for each backend.

use neha::id::Id;
use neha::record::{Author, Event, EventKind};
use neha::seq::Seq;
use neha::surface::MemberQuotaMode;
use neha::time::Timestamp;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
use sqlx::Row;

use super::StoreError;

/// One persisted row of the immutable Space `usage_records` ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageRecordRow {
    /// Row identifier.
    pub id: Id,
    /// Deterministic idempotency key (`{run}:{step}:{kind}:{seq}`).
    pub idempotency_key: String,
    /// UTC timestamp in microseconds since the Unix epoch.
    pub created_at: i64,
    /// UTC calendar month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC calendar day key (`YYYY-MM-DD`).
    pub day_key: String,
    /// Acting User attributed for this Model call.
    pub acting_user_id: Id,
    /// Bot that made the call, if any.
    pub bot_id: Option<Id>,
    /// Snapshot of the Bot's name at call time.
    pub bot_name: Option<String>,
    /// Run identifier, if any.
    pub run_id: Option<Id>,
    /// Call kind (`chat`, `group`, `automation`, `board_task`, `subagent`, `compaction`).
    pub call_kind: UsageCallKind,
    /// Provider ownership scope (`personal`, `space`, `deployment`).
    pub provider_scope: ProviderScope,
    /// Provider identifier.
    pub provider_id: Id,
    /// Snapshot of the Provider's label at call time.
    pub provider_name: String,
    /// Snapshot of the Model's API name at call time.
    pub model_name: String,
    /// Normalized token usage.
    pub usage: Usage,
    /// Authoritative or estimated cost in integer micro-USD.
    pub cost_micro_usd: u64,
    /// Estimated prompt cache savings in integer micro-USD.
    pub cache_savings_micro_usd: u64,
    /// How `cost_micro_usd` was determined.
    pub pricing_status: PricingStatus,
    /// Whether a Deployment call's Control Plane debit has been confirmed.
    pub deployment_synced: bool,
}

/// Which credit pool one Hosted Compute ledger row was charged to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputeBillingScope {
    /// Charged to the Deployment's Space credit through the Control Plane.
    Deployment,
    /// Recorded by a deployment with no credit balance (Local or single-Space).
    Space,
}

impl ComputeBillingScope {
    /// Stable lowercase database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deployment => "deployment",
            Self::Space => "space",
        }
    }

    /// Parses a stored billing-scope string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "deployment" => Some(Self::Deployment),
            "space" => Some(Self::Space),
            _ => None,
        }
    }
}

/// One persisted row of the immutable Space `compute_usage_records` ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputeUsageRecordRow {
    /// Row identifier.
    pub id: Id,
    /// Deterministic idempotency key (`compute:{space}:{session}:{slice}`).
    pub idempotency_key: String,
    /// UTC timestamp in microseconds since the Unix epoch.
    pub created_at: i64,
    /// UTC calendar month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC calendar day key (`YYYY-MM-DD`).
    pub day_key: String,
    /// Owner of the Hosted Computer the session billed to.
    pub owner_user_id: Id,
    /// Hosted Computer identifier.
    pub computer_id: Id,
    /// Snapshot of the Computer's name at billing time.
    pub computer_name: String,
    /// Whether the Computer was its owner's Default Computer.
    pub is_default: bool,
    /// One live Worker control-channel session.
    pub session_id: String,
    /// Zero-based slice index inside the session.
    pub slice_index: u64,
    /// Billed seconds in this slice.
    pub duration_seconds: u64,
    /// Credit pool this row was charged to.
    pub billing_scope: ComputeBillingScope,
    /// Hourly rate the slice was billed at in micro-USD.
    pub rate_micro_usd_per_hour: u64,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// Whether the Control Plane debit for a Deployment row is confirmed.
    pub deployment_synced: bool,
}

/// Stored Space-level monthly quota policy and optional Deployment default Model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredQuotaPolicy {
    /// Default monthly Member limit on Space-provided Models (`None` = unlimited).
    pub default_monthly_limit_micro_usd: Option<u64>,
    /// Explicit Deployment hosted Model chosen as the Space default, if any.
    pub default_deployment_model: Option<Id>,
    /// Last update timestamp in microseconds.
    pub updated_at: i64,
    /// Account that last updated the policy.
    pub updated_by: Option<Id>,
}

/// Stored per-Member monthly quota override.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredMemberQuota {
    /// Target Space Member.
    pub user_id: Id,
    /// Override mode (`unlimited` or `custom`).
    pub mode: MemberQuotaMode,
    /// Explicit monthly cap when `mode == MemberQuotaMode::Custom`.
    pub monthly_limit_micro_usd: Option<u64>,
    /// Last update timestamp in microseconds.
    pub updated_at: i64,
    /// Account that last updated the override.
    pub updated_by: Id,
}

/// Aggregated ledger cost summary for one Run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunCostTotals {
    /// Sum of recorded call costs in micro-USD.
    pub cost_micro_usd: u64,
    /// Sum of recorded cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Number of unpriced calls in the Run.
    pub unpriced_calls: u64,
    /// Provider scope of the Run's calls, when recorded.
    pub provider_scope: Option<ProviderScope>,
}

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn parse_id(text: Option<String>) -> Result<Option<neha::id::Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

macro_rules! impl_record_rows {
    ($module:ident, $row:ty, $flag:ty) => {
        pub(crate) mod $module {
            use super::*;

            pub(crate) fn decode_event(row: &$row) -> Result<Option<Event>, StoreError> {
                let kind_text: String = row.try_get("kind")?;
                let class: String = row.try_get("class")?;
                let kind: EventKind = match kind_text.parse() {
                    Ok(kind) => kind,
                    Err(_) if class == neha::event::EventClass::Presentation.as_str() => {
                        return Ok(None);
                    }
                    Err(_) => return Err(StoreError::UpgradeRequired { kind: kind_text }),
                };
                let seq =
                    Seq::from_i64(row.try_get("seq")?).ok_or_else(|| corrupt("negative seq"))?;
                let version = u16::try_from(row.try_get::<i64, _>("version")?)
                    .map_err(|_| corrupt("version out of range"))?;
                let at = Timestamp::from_microseconds(row.try_get("at")?)
                    .ok_or_else(|| corrupt("timestamp out of range"))?;
                let author_text: String = row.try_get("author")?;
                let author: Author = serde_json::from_str(&author_text)
                    .map_err(|_| corrupt("author is not valid JSON"))?;
                let acting = parse_id(row.try_get("acting")?)?;
                let command = parse_id(row.try_get("command")?)?;
                let data_text: String = row.try_get("data")?;
                let data = serde_json::from_str(&data_text)
                    .map_err(|_| corrupt("event data is not JSON"))?;
                kind.check_version(version, &data)
                    .map_err(|error| match error {
                        neha::record::EventDataError::Version(_) => StoreError::UpgradeRequired {
                            kind: kind.as_str().to_owned(),
                        },
                        error => corrupt(error.to_string()),
                    })?;
                kind.validate_author(author, acting)
                    .map_err(|error| corrupt(error.to_string()))?;
                kind.decode(&data)
                    .map_err(|error| corrupt(error.to_string()))?;
                Ok(Some(Event {
                    seq,
                    kind,
                    version,
                    at,
                    author,
                    acting,
                    command,
                    data,
                }))
            }

            pub(crate) fn decode_usage_row(row: &$row) -> Result<UsageRecordRow, StoreError> {
                let id: String = row.try_get("id")?;
                let acting: String = row.try_get("acting_user_id")?;
                let bot: Option<String> = row.try_get("bot_id")?;
                let run: Option<String> = row.try_get("run_id")?;
                let provider: String = row.try_get("provider_id")?;
                let call_kind: String = row.try_get("call_kind")?;
                let scope: String = row.try_get("provider_scope")?;
                let pricing_status: String = row.try_get("pricing_status")?;
                Ok(UsageRecordRow {
                    id: id.parse().map_err(|_| corrupt("usage id"))?,
                    idempotency_key: row.try_get("idempotency_key")?,
                    created_at: row.try_get("created_at")?,
                    month_key: row.try_get("month_key")?,
                    day_key: row.try_get("day_key")?,
                    acting_user_id: acting
                        .parse()
                        .map_err(|_| corrupt("usage acting_user_id"))?,
                    bot_id: bot
                        .map(|s| s.parse())
                        .transpose()
                        .map_err(|_| corrupt("usage bot_id"))?,
                    bot_name: row.try_get("bot_name")?,
                    run_id: run
                        .map(|s| s.parse())
                        .transpose()
                        .map_err(|_| corrupt("usage run_id"))?,
                    call_kind: UsageCallKind::parse(&call_kind)
                        .ok_or_else(|| corrupt("usage call_kind"))?,
                    provider_scope: ProviderScope::parse(&scope)
                        .ok_or_else(|| corrupt("usage provider_scope"))?,
                    provider_id: provider.parse().map_err(|_| corrupt("usage provider_id"))?,
                    provider_name: row.try_get("provider_name")?,
                    model_name: row.try_get("model_name")?,
                    usage: Usage {
                        uncached_input: u64::try_from(
                            row.try_get::<i64, _>("uncached_input")?.max(0),
                        )
                        .unwrap_or(0),
                        cache_read: u64::try_from(row.try_get::<i64, _>("cache_read")?.max(0))
                            .unwrap_or(0),
                        cache_write: u64::try_from(row.try_get::<i64, _>("cache_write")?.max(0))
                            .unwrap_or(0),
                        output: u64::try_from(row.try_get::<i64, _>("output")?.max(0)).unwrap_or(0),
                        reasoning: u64::try_from(row.try_get::<i64, _>("reasoning")?.max(0))
                            .unwrap_or(0),
                    },
                    cost_micro_usd: u64::try_from(row.try_get::<i64, _>("cost_micro_usd")?.max(0))
                        .unwrap_or(0),
                    cache_savings_micro_usd: u64::try_from(
                        row.try_get::<i64, _>("cache_savings_micro_usd")?.max(0),
                    )
                    .unwrap_or(0),
                    pricing_status: PricingStatus::parse(&pricing_status)
                        .ok_or_else(|| corrupt("usage pricing_status"))?,
                    deployment_synced: row.try_get::<$flag, _>("deployment_synced")? != 0,
                })
            }
        }
    };
}

impl_record_rows!(sqlite, sqlx::sqlite::SqliteRow, i64);
#[cfg(feature = "postgres")]
impl_record_rows!(postgres, sqlx::postgres::PgRow, i32);
