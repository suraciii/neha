//! Record-row decoding shared by the SQLite and PostgreSQL stores.
//!
//! Both backends store an event and a usage ledger row in the same portable
//! columns. Only the sqlx row type (and the `INTEGER` width of the one
//! deployment flag) differs, so the decode rules live here once and are
//! instantiated for each backend.

use neha::record::{Author, Event, EventKind};
use neha::seq::Seq;
use neha::time::Timestamp;
use neha::usage::{PricingStatus, ProviderScope, Usage, UsageCallKind};
use sqlx::Row;

use super::StoreError;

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

            pub(crate) fn decode_usage_row(
                row: &$row,
            ) -> Result<crate::billing::UsageRecordRow, StoreError> {
                let id: String = row.try_get("id")?;
                let acting: String = row.try_get("acting_user_id")?;
                let bot: Option<String> = row.try_get("bot_id")?;
                let run: Option<String> = row.try_get("run_id")?;
                let provider: String = row.try_get("provider_id")?;
                let call_kind: String = row.try_get("call_kind")?;
                let scope: String = row.try_get("provider_scope")?;
                let pricing_status: String = row.try_get("pricing_status")?;
                Ok(crate::billing::UsageRecordRow {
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
