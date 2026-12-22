//! Record-row decoding for the SQL backends.
//!
//! The row value types live in `neha-record`; the decoders stay beside the
//! dialect-specific `DbRow` helpers.

use neha::record::{Author, Event, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};

use crate::db::DbRow;

use super::sql_error::SqlError as StoreError;
pub use neha_record::store::rows::*;

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn parse_id(text: Option<String>) -> Result<Option<neha::id::Id>, StoreError> {
    text.map(|text| text.parse().map_err(|_| corrupt("id is not a UUID")))
        .transpose()
}

/// Decodes one `events` row into a domain [`Event`], returning `Ok(None)` for
/// unknown presentation-class events that an older reader may safely skip.
pub fn event_from_row(row: &DbRow) -> Result<Option<Event>, StoreError> {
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
pub fn usage_record_from_row(row: &DbRow) -> Result<UsageRecordRow, StoreError> {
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
            web_search_requests: u64::try_from(row.get_i64("web_search_requests")?.max(0))
                .unwrap_or(0),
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
pub fn compute_usage_record_from_row(row: &DbRow) -> Result<ComputeUsageRecordRow, StoreError> {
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
