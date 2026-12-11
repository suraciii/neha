//! Record-row decoding shared by the SQLite and PostgreSQL stores.
//!
//! Both backends store events and usage ledger rows in the same portable
//! columns and return them through [`crate::db::DbRow`], so every decode rule
//! lives here once with zero dialect duplication.

use neha::id::Id;
use neha::record::{Author, Event, EventKind};
use neha::seq::Seq;
use neha::surface::MemberQuotaMode;
use neha::time::Timestamp;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};

use crate::db::DbRow;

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

/// Decodes one `events` row into a domain [`Event`], returning `Ok(None)` for
/// unknown presentation-class events that an older reader may safely skip.
pub(crate) fn event_from_row(row: &DbRow) -> Result<Option<Event>, StoreError> {
    let kind_text = row.get_str("kind")?;
    let class = row.get_str("class")?;
    let kind: EventKind = match kind_text.parse() {
        Ok(kind) => kind,
        Err(_) if class == neha::event::EventClass::Presentation.as_str() => {
            return Ok(None);
        }
        Err(_) => return Err(StoreError::UpgradeRequired { kind: kind_text }),
    };
    let seq = Seq::from_i64(row.get_i64("seq")?).ok_or_else(|| corrupt("negative seq"))?;
    let version =
        u16::try_from(row.get_i64("version")?).map_err(|_| corrupt("version out of range"))?;
    let at = Timestamp::from_microseconds(row.get_i64("at")?)
        .ok_or_else(|| corrupt("timestamp out of range"))?;
    let author_text = row.get_str("author")?;
    let author: Author =
        serde_json::from_str(&author_text).map_err(|_| corrupt("author is not valid JSON"))?;
    let acting = parse_id(row.get_opt_str("acting")?)?;
    let command = parse_id(row.get_opt_str("command")?)?;
    let data_text = row.get_str("data")?;
    let data = serde_json::from_str(&data_text).map_err(|_| corrupt("event data is not JSON"))?;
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

/// Decodes one `usage_records` ledger row from either backend.
pub(crate) fn usage_record_from_row(row: &DbRow) -> Result<UsageRecordRow, StoreError> {
    let id = row.get_str("id")?;
    let acting = row.get_str("acting_user_id")?;
    let bot = row.get_opt_str("bot_id")?;
    let run = row.get_opt_str("run_id")?;
    let provider = row.get_str("provider_id")?;
    let call_kind = row.get_str("call_kind")?;
    let scope = row.get_str("provider_scope")?;
    let pricing_status = row.get_str("pricing_status")?;
    Ok(UsageRecordRow {
        id: id.parse().map_err(|_| corrupt("usage id"))?,
        idempotency_key: row.get_str("idempotency_key")?,
        created_at: row.get_i64("created_at")?,
        month_key: row.get_str("month_key")?,
        day_key: row.get_str("day_key")?,
        acting_user_id: acting
            .parse()
            .map_err(|_| corrupt("usage acting_user_id"))?,
        bot_id: bot
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| corrupt("usage bot_id"))?,
        bot_name: row.get_opt_str("bot_name")?,
        run_id: run
            .map(|s| s.parse())
            .transpose()
            .map_err(|_| corrupt("usage run_id"))?,
        call_kind: UsageCallKind::parse(&call_kind).ok_or_else(|| corrupt("usage call_kind"))?,
        provider_scope: ProviderScope::parse(&scope)
            .ok_or_else(|| corrupt("usage provider_scope"))?,
        provider_id: provider.parse().map_err(|_| corrupt("usage provider_id"))?,
        provider_name: row.get_str("provider_name")?,
        model_name: row.get_str("model_name")?,
        usage: Usage {
            uncached_input: u64::try_from(row.get_i64("uncached_input")?.max(0)).unwrap_or(0),
            cache_read: u64::try_from(row.get_i64("cache_read")?.max(0)).unwrap_or(0),
            cache_write: u64::try_from(row.get_i64("cache_write")?.max(0)).unwrap_or(0),
            output: u64::try_from(row.get_i64("output")?.max(0)).unwrap_or(0),
            reasoning: u64::try_from(row.get_i64("reasoning")?.max(0)).unwrap_or(0),
        },
        cost_micro_usd: u64::try_from(row.get_i64("cost_micro_usd")?.max(0)).unwrap_or(0),
        cache_savings_micro_usd: u64::try_from(row.get_i64("cache_savings_micro_usd")?.max(0))
            .unwrap_or(0),
        pricing_status: PricingStatus::parse(&pricing_status)
            .ok_or_else(|| corrupt("usage pricing_status"))?,
        deployment_synced: row.get_int_flag("deployment_synced")?,
    })
}

/// Decodes one `compute_usage_records` ledger row from either backend.
pub(crate) fn compute_usage_record_from_row(
    row: &DbRow,
) -> Result<ComputeUsageRecordRow, StoreError> {
    let unsigned = |value: i64, what: &'static str| {
        u64::try_from(value).map_err(|_| corrupt(format!("compute usage {what} is negative")))
    };
    let billing_scope = row.get_str("billing_scope")?;
    Ok(ComputeUsageRecordRow {
        id: row
            .get_str("id")?
            .parse()
            .map_err(|_| corrupt("compute usage id"))?,
        idempotency_key: row.get_str("idempotency_key")?,
        created_at: row.get_i64("created_at")?,
        month_key: row.get_str("month_key")?,
        day_key: row.get_str("day_key")?,
        owner_user_id: row
            .get_str("owner_user_id")?
            .parse()
            .map_err(|_| corrupt("compute usage owner_user_id"))?,
        computer_id: row
            .get_str("computer_id")?
            .parse()
            .map_err(|_| corrupt("compute usage computer_id"))?,
        computer_name: row.get_str("computer_name")?,
        is_default: row.get_int_flag("is_default")?,
        session_id: row.get_str("session_id")?,
        slice_index: unsigned(row.get_i64("slice_index")?, "slice index")?,
        duration_seconds: unsigned(row.get_i64("duration_seconds")?, "duration")?,
        billing_scope: ComputeBillingScope::parse(&billing_scope)
            .ok_or_else(|| corrupt("compute usage billing_scope"))?,
        rate_micro_usd_per_hour: unsigned(row.get_i64("rate_micro_usd_per_hour")?, "rate")?,
        cost_micro_usd: unsigned(row.get_i64("cost_micro_usd")?, "cost")?,
        deployment_synced: row.get_int_flag("deployment_synced")?,
    })
}
