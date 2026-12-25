//! Unified SQLite + PostgreSQL storage for Space usage billing ledgers, Hosted
//! Compute usage ledgers, Space monthly quota policies, and per-Member quota
//! overrides.

use std::collections::HashMap;

use neha::id::Id;
use neha::seq::Seq;
use neha::surface::MemberQuotaMode;
use neha::usage::{ProviderScope, Usage, UsageCallKind};
use neha_record::billing::{
    UsageBotGroupAggregate, UsageComputeAggregate, UsageComputeDayAggregate,
    UsageComputerAggregate, UsageDayAggregate, UsageMemberAggregate, UsageModelAggregate,
    UsageModelGroupAggregate, UsageOriginAggregate, UsageSummaryAggregates, UsageSummaryQuery,
};

use crate::db::{DbExec, DbRow, DbVal, Sql, batch_chunks};

use super::rows::{
    BotCostTotals, ComputeUsageRecordRow, RunCostTotals, StoredMemberQuota, StoredQuotaPolicy,
    UsageRecordRow, compute_usage_record_from_row, usage_record_from_row,
};
use super::sql_error::SqlError as StoreError;
use super::{
    CommandRecord, MemberQuotaWrite, QuotaPolicyWrite, push_saturating_sum,
    push_split_increment_columns, read_saturating_sum, read_split_usage_u64, split_usage_u64,
    usage_totals_readable,
};

/// The portable column list of `usage_records`.
const USAGE_RECORD_COLUMNS: &str = "id, idempotency_key, created_at, month_key, day_key, \
    acting_user_id, bot_id, bot_name, run_id, call_kind, provider_scope, provider_id, \
    provider_name, model_name, uncached_input, cache_read, cache_write, output, reasoning, \
    web_search_requests, cost_micro_usd, cache_savings_micro_usd, pricing_status, \
    deployment_synced";

/// The portable column list of `compute_usage_records`.
const COMPUTE_USAGE_RECORD_COLUMNS: &str = "id, idempotency_key, created_at, month_key, day_key, \
    owner_user_id, computer_id, computer_name, is_default, session_id, slice_index, \
    duration_seconds, billing_scope, rate_micro_usd_per_hour, cost_micro_usd, deployment_synced";

fn corrupt(reason: impl Into<String>) -> StoreError {
    StoreError::Corrupt(reason.into())
}

fn saturating_non_negative_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

fn u64_to_db_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

const fn member_quota_mode_as_str(mode: MemberQuotaMode) -> &'static str {
    match mode {
        MemberQuotaMode::Default => "default",
        MemberQuotaMode::Unlimited => "unlimited",
        MemberQuotaMode::Custom => "custom",
    }
}

fn parse_member_quota_mode(value: &str) -> MemberQuotaMode {
    match value {
        "unlimited" => MemberQuotaMode::Unlimited,
        "custom" => MemberQuotaMode::Custom,
        _ => MemberQuotaMode::Default,
    }
}

/// Persists one immutable usage billing row idempotently.
pub async fn record_usage(exec: &mut DbExec<'_>, row: &UsageRecordRow) -> Result<(), StoreError> {
    let stored_cost = u64_to_db_i64(row.cost_micro_usd);
    let stored_savings = u64_to_db_i64(row.cache_savings_micro_usd);
    let mut q = exec.sql();
    q.insert("usage_records")
        .col("id", row.id)
        .col("idempotency_key", row.idempotency_key.as_str())
        .col("created_at", row.created_at)
        .col("month_key", row.month_key.as_str())
        .col("day_key", row.day_key.as_str())
        .col("acting_user_id", row.acting_user_id)
        .col("bot_id", row.bot_id)
        .col("bot_name", row.bot_name.as_deref())
        .col("run_id", row.run_id)
        .col("call_kind", row.call_kind.as_str())
        .col("provider_scope", row.provider_scope.as_str())
        .col("provider_id", row.provider_id)
        .col("provider_name", row.provider_name.as_str())
        .col("model_name", row.model_name.as_str())
        .col("uncached_input", u64_to_db_i64(row.usage.uncached_input))
        .col("cache_read", u64_to_db_i64(row.usage.cache_read))
        .col("cache_write", u64_to_db_i64(row.usage.cache_write))
        .col("output", u64_to_db_i64(row.usage.output))
        .col("reasoning", u64_to_db_i64(row.usage.reasoning))
        .col(
            "web_search_requests",
            u64_to_db_i64(row.usage.web_search_requests),
        )
        .col("cost_micro_usd", stored_cost)
        .col("cache_savings_micro_usd", stored_savings)
        .col("pricing_status", row.pricing_status.as_str())
        .col(
            "deployment_synced",
            DbVal::I32(Some(i32::from(row.deployment_synced))),
        )
        .finish()
        .on_conflict(&["idempotency_key"])
        .push(" DO NOTHING");
    let inserted = exec.execute(q).await?;
    // Only the statement that actually inserted the ledger row may move the
    // Bot cost total: a duplicate `idempotency_key` is the same recorded call
    // and must never be counted twice. Rows without a Bot are not part of any
    // `bot_usage_costs` answer. Use the exact clamped values stored in
    // `usage_records` so totals stay identical across rebuilds and backfills.
    if inserted == 1
        && let Some(bot_id) = row.bot_id
    {
        add_bot_usage_cost_totals(
            exec,
            row.acting_user_id,
            bot_id,
            u64::try_from(stored_cost).unwrap_or(0),
            u64::try_from(stored_savings).unwrap_or(0),
        )
        .await?;
    }
    Ok(())
}

/// Adds one recorded usage row's cost and cache savings to its Bot's totals.
///
/// The stored counters use the same `(hi, lo)` radix-`1_000_000_000` split as
/// `bot_usage_totals`, so a Space whose recorded spend exceeds `i64::MAX`
/// still aggregates exactly and saturates at `u64::MAX`.
async fn add_bot_usage_cost_totals(
    exec: &mut DbExec<'_>,
    acting_user: Id,
    bot: Id,
    cost_micro_usd: u64,
    cache_savings_micro_usd: u64,
) -> Result<(), StoreError> {
    let (cost_hi, cost_lo) = split_usage_u64(cost_micro_usd);
    let (savings_hi, savings_lo) = split_usage_u64(cache_savings_micro_usd);
    let mut q = exec.sql();
    q.push("INSERT INTO bot_usage_cost_totals (")
        .push_space_col()
        .push(
            "acting_user_id, bot_id, total_cost_hi, total_cost_lo, \
             cache_savings_hi, cache_savings_lo) VALUES (",
        )
        .bind_space_col()
        .bind(acting_user)
        .push(", ")
        .bind(bot)
        .push(", ")
        .bind(cost_hi)
        .push(", ")
        .bind(cost_lo)
        .push(", ")
        .bind(savings_hi)
        .push(", ")
        .bind(savings_lo)
        .push(")")
        .on_conflict(&["acting_user_id", "bot_id"])
        .push(" DO UPDATE SET ");
    let prefix: &'static str = if exec.dialect().is_postgres() {
        "bot_usage_cost_totals."
    } else {
        ""
    };
    for (index, column) in ["total_cost", "cache_savings"].iter().enumerate() {
        if index > 0 {
            q.push(", ");
        }
        push_split_increment_columns(&mut q, prefix, column);
    }
    exec.execute(q).await?;
    Ok(())
}

/// Reads immutable usage ledger rows filtered by Acting User, time bound, and scope.
pub async fn usage_records(
    exec: &mut DbExec<'_>,
    acting_user: Option<Id>,
    since_micros: Option<i64>,
    exclude_personal: bool,
) -> Result<Vec<UsageRecordRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(USAGE_RECORD_COLUMNS)
        .push(" FROM usage_records WHERE ")
        .where_space()
        .push("1 = 1");
    if let Some(user) = acting_user {
        q.push(" AND acting_user_id = ").bind(user);
    }
    if let Some(since) = since_micros {
        q.push(" AND created_at >= ").bind(since);
    }
    if exclude_personal {
        q.push(" AND provider_scope IN ('space', 'deployment')");
    }
    q.push(" ORDER BY created_at ASC, id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(usage_record_from_row).collect()
}

fn usage_sums(row: &DbRow) -> Result<Usage, StoreError> {
    Ok(Usage {
        uncached_input: saturating_non_negative_u64(row.get_i64("uncached_input")?),
        cache_read: saturating_non_negative_u64(row.get_i64("cache_read")?),
        cache_write: saturating_non_negative_u64(row.get_i64("cache_write")?),
        output: saturating_non_negative_u64(row.get_i64("output")?),
        reasoning: saturating_non_negative_u64(row.get_i64("reasoning")?),
        web_search_requests: saturating_non_negative_u64(row.get_i64("web_search_requests")?),
    })
}

fn push_usage_record_filters(q: &mut Sql<'_>, query: &UsageSummaryQuery) {
    q.push("1 = 1");
    if let Some(user) = query.acting_user {
        q.push(" AND acting_user_id = ").bind(user);
    }
    if let Some(since) = query.since_micros {
        q.push(" AND created_at >= ").bind(since);
    }
    if query.exclude_personal && query.exclude_deployment {
        q.push(" AND provider_scope = 'space'");
    } else if query.exclude_personal {
        q.push(" AND provider_scope IN ('space', 'deployment')");
    } else if query.exclude_deployment {
        q.push(" AND provider_scope IN ('personal', 'space')");
    }
    if let Some(bot) = query.bot {
        q.push(" AND bot_id = ").bind(bot);
    }
}

fn push_compute_usage_filters(q: &mut Sql<'_>, acting_user: Option<Id>, since_micros: Option<i64>) {
    q.push("1 = 1");
    if let Some(owner) = acting_user {
        q.push(" AND owner_user_id = ").bind(owner);
    }
    if let Some(since) = since_micros {
        q.push(" AND created_at >= ").bind(since);
    }
}

async fn model_usage_aggregate(
    exec: &mut DbExec<'_>,
    query: &UsageSummaryQuery,
) -> Result<UsageModelAggregate, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT COUNT(*) AS calls, \
                CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(cache_savings_micro_usd), 0) AS BIGINT) \
                    AS cache_savings_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cache_savings_micro_usd ELSE 0 END), 0) AS BIGINT) \
                    AS deployment_cache_savings_micro_usd, \
                CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                    AS unpriced_calls, \
                CAST(COUNT(DISTINCT run_id) AS BIGINT) AS runs, \
                CAST(COUNT(CASE WHEN provider_scope = 'deployment' THEN 1 END) AS BIGINT) \
                    AS deployment_calls, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'personal' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS personal_cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'space' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS space_cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS deployment_cost_micro_usd \
         FROM usage_records WHERE ",
    );
    q.where_space();
    push_usage_record_filters(&mut q, query);
    let totals = exec.fetch_one(q).await?;
    let calls = saturating_non_negative_u64(totals.get_i64("calls")?);
    let usage = usage_sums(&totals)?;
    let cost_micro_usd = saturating_non_negative_u64(totals.get_i64("cost_micro_usd")?);
    let cache_savings_micro_usd =
        saturating_non_negative_u64(totals.get_i64("cache_savings_micro_usd")?);
    let deployment_cache_savings_micro_usd =
        saturating_non_negative_u64(totals.get_i64("deployment_cache_savings_micro_usd")?);
    let unpriced_calls = saturating_non_negative_u64(totals.get_i64("unpriced_calls")?);
    let runs = saturating_non_negative_u64(totals.get_i64("runs")?);
    let deployment_calls = saturating_non_negative_u64(totals.get_i64("deployment_calls")?);
    let personal_cost_micro_usd =
        saturating_non_negative_u64(totals.get_i64("personal_cost_micro_usd")?);
    let space_cost_micro_usd = saturating_non_negative_u64(totals.get_i64("space_cost_micro_usd")?);
    let deployment_cost_micro_usd =
        saturating_non_negative_u64(totals.get_i64("deployment_cost_micro_usd")?);

    let mut q = exec.sql();
    q.push(
        "SELECT day_key, COUNT(*) AS calls, \
                CAST(COALESCE(SUM(uncached_input + cache_read + cache_write + output), 0) \
                    AS BIGINT) AS tokens, \
                CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                    AS unpriced_calls, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'personal' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS personal_cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'space' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS space_cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS deployment_cost_micro_usd \
         FROM usage_records WHERE ",
    );
    q.where_space();
    push_usage_record_filters(&mut q, query);
    q.push(" GROUP BY day_key ORDER BY day_key ASC");
    let daily = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageDayAggregate, StoreError> {
            Ok(UsageDayAggregate {
                day: row.get_str("day_key")?,
                calls: saturating_non_negative_u64(row.get_i64("calls")?),
                tokens: saturating_non_negative_u64(row.get_i64("tokens")?),
                unpriced_calls: saturating_non_negative_u64(row.get_i64("unpriced_calls")?),
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                personal_cost_micro_usd: saturating_non_negative_u64(
                    row.get_i64("personal_cost_micro_usd")?,
                ),
                space_cost_micro_usd: saturating_non_negative_u64(
                    row.get_i64("space_cost_micro_usd")?,
                ),
                deployment_cost_micro_usd: saturating_non_negative_u64(
                    row.get_i64("deployment_cost_micro_usd")?,
                ),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut q = exec.sql();
    q.push(
        "SELECT call_kind, COUNT(*) AS calls, \
                CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS deployment_cost_micro_usd, \
                CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                    AS unpriced_calls \
         FROM usage_records WHERE ",
    );
    q.where_space();
    push_usage_record_filters(&mut q, query);
    q.push(" GROUP BY call_kind ORDER BY call_kind ASC");
    let by_origin = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageOriginAggregate, StoreError> {
            let call_kind = UsageCallKind::parse(&row.get_str("call_kind")?)
                .ok_or_else(|| corrupt("usage call_kind"))?;
            Ok(UsageOriginAggregate {
                call_kind,
                calls: saturating_non_negative_u64(row.get_i64("calls")?),
                usage: usage_sums(row)?,
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                deployment_cost_micro_usd: saturating_non_negative_u64(
                    row.get_i64("deployment_cost_micro_usd")?,
                ),
                unpriced_calls: saturating_non_negative_u64(row.get_i64("unpriced_calls")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut q = exec.sql();
    q.push(
        "SELECT provider_scope, provider_id, provider_name, model_name, COUNT(*) AS calls, \
                CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(cache_savings_micro_usd), 0) AS BIGINT) \
                    AS cache_savings_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cache_savings_micro_usd ELSE 0 END), 0) AS BIGINT) \
                    AS deployment_cache_savings_micro_usd, \
                CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                    AS unpriced_calls \
         FROM usage_records WHERE ",
    );
    q.where_space();
    push_usage_record_filters(&mut q, query);
    q.push(
        " GROUP BY provider_scope, provider_id, provider_name, model_name \
         ORDER BY provider_scope ASC, provider_id ASC, provider_name ASC, model_name ASC",
    );
    let by_model = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageModelGroupAggregate, StoreError> {
            Ok(UsageModelGroupAggregate {
                provider_scope: ProviderScope::parse(&row.get_str("provider_scope")?)
                    .ok_or_else(|| corrupt("usage provider_scope"))?,
                provider_id: row
                    .get_str("provider_id")?
                    .parse()
                    .map_err(|_| corrupt("usage provider_id"))?,
                provider_name: row.get_str("provider_name")?,
                model_name: row.get_str("model_name")?,
                calls: saturating_non_negative_u64(row.get_i64("calls")?),
                usage: usage_sums(row)?,
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                cache_savings_micro_usd: saturating_non_negative_u64(
                    row.get_i64("cache_savings_micro_usd")?,
                ),
                unpriced_calls: saturating_non_negative_u64(row.get_i64("unpriced_calls")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut q = exec.sql();
    q.push(
        "WITH ranked AS ( \
            SELECT bot_id, acting_user_id, bot_name, run_id, pricing_status, provider_scope, \
                    uncached_input, cache_read, cache_write, output, reasoning, \
                    web_search_requests, \
                   cost_micro_usd, cache_savings_micro_usd, created_at, id, \
                   ROW_NUMBER() OVER ( \
                       PARTITION BY bot_id, acting_user_id \
                       ORDER BY created_at ASC, id ASC \
                   ) AS rn \
            FROM usage_records WHERE ",
    );
    q.where_space();
    push_usage_record_filters(&mut q, query);
    q.push(
        ") SELECT bot_id, acting_user_id, \
                MAX(CASE WHEN rn = 1 THEN bot_name END) AS bot_name, \
                COUNT(*) AS calls, \
                CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                    CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                    THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS deployment_cost_micro_usd, \
                CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                    AS unpriced_calls, \
                CAST(COUNT(DISTINCT run_id) AS BIGINT) AS runs, \
                MIN(created_at) AS first_created_at, \
                MAX(CASE WHEN rn = 1 THEN id END) AS first_id \
         FROM ranked \
         GROUP BY bot_id, acting_user_id \
         ORDER BY first_created_at ASC, first_id ASC",
    );
    let by_bot = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageBotGroupAggregate, StoreError> {
            let bot_id = row
                .get_opt_str("bot_id")?
                .map(|text| text.parse().map_err(|_| corrupt("usage bot_id")))
                .transpose()?;
            Ok(UsageBotGroupAggregate {
                bot_id,
                acting_user_id: row
                    .get_str("acting_user_id")?
                    .parse()
                    .map_err(|_| corrupt("usage acting_user_id"))?,
                bot_name: row.get_opt_str("bot_name")?,
                calls: saturating_non_negative_u64(row.get_i64("calls")?),
                usage: usage_sums(row)?,
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                deployment_cost_micro_usd: saturating_non_negative_u64(
                    row.get_i64("deployment_cost_micro_usd")?,
                ),
                unpriced_calls: saturating_non_negative_u64(row.get_i64("unpriced_calls")?),
                runs: saturating_non_negative_u64(row.get_i64("runs")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let by_member = if query.include_member_breakdown {
        let mut q = exec.sql();
        q.push(
            "SELECT acting_user_id, COUNT(*) AS calls, \
                    CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                    CAST(COALESCE(SUM(CASE WHEN provider_scope = 'space' \
                        THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) AS space_cost_micro_usd, \
                    CAST(COALESCE(SUM(CASE WHEN provider_scope = 'deployment' \
                        THEN cost_micro_usd ELSE 0 END), 0) AS BIGINT) \
                        AS deployment_cost_micro_usd, \
                    CAST(COALESCE(SUM(uncached_input), 0) AS BIGINT) AS uncached_input, \
                    CAST(COALESCE(SUM(cache_read), 0) AS BIGINT) AS cache_read, \
                    CAST(COALESCE(SUM(cache_write), 0) AS BIGINT) AS cache_write, \
                    CAST(COALESCE(SUM(output), 0) AS BIGINT) AS output, \
                    CAST(COALESCE(SUM(reasoning), 0) AS BIGINT) AS reasoning, \
                CAST(COALESCE(SUM(web_search_requests), 0) AS BIGINT) AS web_search_requests, \
                    CAST(COUNT(CASE WHEN pricing_status = 'unpriced' THEN 1 END) AS BIGINT) \
                        AS unpriced_calls \
             FROM usage_records WHERE ",
        );
        q.where_space();
        push_usage_record_filters(&mut q, query);
        q.push(" GROUP BY acting_user_id ORDER BY acting_user_id ASC");
        exec.fetch_all(q)
            .await?
            .iter()
            .map(|row| -> Result<UsageMemberAggregate, StoreError> {
                Ok(UsageMemberAggregate {
                    acting_user_id: row
                        .get_str("acting_user_id")?
                        .parse()
                        .map_err(|_| corrupt("usage acting_user_id"))?,
                    cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                    space_cost_micro_usd: saturating_non_negative_u64(
                        row.get_i64("space_cost_micro_usd")?,
                    ),
                    deployment_cost_micro_usd: saturating_non_negative_u64(
                        row.get_i64("deployment_cost_micro_usd")?,
                    ),
                    usage: usage_sums(row)?,
                    calls: saturating_non_negative_u64(row.get_i64("calls")?),
                    unpriced_calls: saturating_non_negative_u64(row.get_i64("unpriced_calls")?),
                })
            })
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };

    Ok(UsageModelAggregate {
        calls,
        usage,
        cost_micro_usd,
        cache_savings_micro_usd,
        deployment_cache_savings_micro_usd,
        unpriced_calls,
        runs,
        deployment_calls,
        personal_cost_micro_usd,
        space_cost_micro_usd,
        deployment_cost_micro_usd,
        daily,
        by_origin,
        by_model,
        by_bot,
        by_member,
    })
}

async fn compute_usage_aggregate(
    exec: &mut DbExec<'_>,
    query: &UsageSummaryQuery,
) -> Result<UsageComputeAggregate, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions \
         FROM compute_usage_records WHERE ",
    );
    q.where_space();
    push_compute_usage_filters(&mut q, query.acting_user, query.since_micros);
    let totals = exec.fetch_one(q).await?;
    let cost_micro_usd = saturating_non_negative_u64(totals.get_i64("cost_micro_usd")?);
    let seconds = saturating_non_negative_u64(totals.get_i64("seconds")?);
    let sessions = saturating_non_negative_u64(totals.get_i64("sessions")?);

    let mut q = exec.sql();
    q.push(
        "SELECT day_key, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds \
         FROM compute_usage_records WHERE ",
    );
    q.where_space();
    push_compute_usage_filters(&mut q, query.acting_user, query.since_micros);
    q.push(" GROUP BY day_key ORDER BY day_key ASC");
    let daily = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageComputeDayAggregate, StoreError> {
            Ok(UsageComputeDayAggregate {
                day: row.get_str("day_key")?,
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                seconds: saturating_non_negative_u64(row.get_i64("seconds")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut q = exec.sql();
    q.push(
        "SELECT owner_user_id, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd, \
                CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions \
         FROM compute_usage_records WHERE ",
    );
    q.where_space();
    push_compute_usage_filters(&mut q, query.acting_user, query.since_micros);
    q.push(" GROUP BY owner_user_id ORDER BY owner_user_id ASC");
    let mut by_member = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let owner: Id = row
            .get_str("owner_user_id")?
            .parse()
            .map_err(|_| corrupt("compute usage owner_user_id"))?;
        by_member.insert(
            owner,
            neha_record::billing::MemberComputeTotals {
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
                seconds: saturating_non_negative_u64(row.get_i64("seconds")?),
                sessions: saturating_non_negative_u64(row.get_i64("sessions")?),
            },
        );
    }

    let mut q = exec.sql();
    q.push(
        "WITH ranked AS ( \
            SELECT computer_id, computer_name, owner_user_id, is_default, session_id, \
                   duration_seconds, cost_micro_usd, \
                   ROW_NUMBER() OVER ( \
                       PARTITION BY computer_id \
                       ORDER BY created_at DESC, id DESC \
                   ) AS rn \
            FROM compute_usage_records WHERE ",
    );
    q.where_space();
    push_compute_usage_filters(&mut q, query.acting_user, query.since_micros);
    q.push(
        ") SELECT computer_id, \
                MAX(CASE WHEN rn = 1 THEN computer_name END) AS computer_name, \
                MAX(CASE WHEN rn = 1 THEN owner_user_id END) AS owner_user_id, \
                CAST(MAX(is_default) AS BIGINT) AS is_default, \
                CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions, \
                CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
                CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost_micro_usd \
         FROM ranked \
         GROUP BY computer_id \
         ORDER BY computer_id ASC",
    );
    let by_computer = exec
        .fetch_all(q)
        .await?
        .iter()
        .map(|row| -> Result<UsageComputerAggregate, StoreError> {
            Ok(UsageComputerAggregate {
                computer_id: row
                    .get_str("computer_id")?
                    .parse()
                    .map_err(|_| corrupt("compute usage computer_id"))?,
                computer_name: row.get_str("computer_name")?,
                owner_user_id: row
                    .get_str("owner_user_id")?
                    .parse()
                    .map_err(|_| corrupt("compute usage owner_user_id"))?,
                is_default: row.get_i64("is_default")? != 0,
                sessions: saturating_non_negative_u64(row.get_i64("sessions")?),
                seconds: saturating_non_negative_u64(row.get_i64("seconds")?),
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost_micro_usd")?),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(UsageComputeAggregate {
        cost_micro_usd,
        seconds,
        sessions,
        daily,
        by_member,
        by_computer,
    })
}

/// Aggregates the filtered `usage_summary` ledgers in SQL for one query.
pub async fn usage_summary_aggregates(
    exec: &mut DbExec<'_>,
    query: &UsageSummaryQuery,
) -> Result<UsageSummaryAggregates, StoreError> {
    let model = if query.include_model {
        Some(model_usage_aggregate(exec, query).await?)
    } else {
        None
    };
    let compute = if query.include_compute {
        Some(compute_usage_aggregate(exec, query).await?)
    } else {
        None
    };
    Ok(UsageSummaryAggregates { model, compute })
}

/// Sums one Member's Space-shared spend in `month_key` (Space Providers, plus
/// Hosted Compute on single-Space Deployments when `include_compute` is true).
pub async fn member_month_space_spend(
    exec: &mut DbExec<'_>,
    user: Id,
    month_key: &str,
    include_compute: bool,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT CAST(COALESCE((SELECT SUM(cost_micro_usd) FROM usage_records WHERE ")
        .where_space()
        .push("month_key = ")
        .bind(month_key)
        .push(" AND acting_user_id = ")
        .bind(user)
        .push(" AND provider_scope = 'space'), 0) AS BIGINT)");
    if include_compute {
        q.push(" + CAST(COALESCE((SELECT SUM(cost_micro_usd) FROM compute_usage_records WHERE ")
            .where_space()
            .push("month_key = ")
            .bind(month_key)
            .push(" AND owner_user_id = ")
            .bind(user)
            .push("), 0) AS BIGINT)");
    }
    let total = exec.fetch_i64(q).await?;
    Ok(saturating_non_negative_u64(total))
}

/// Sums every Member's Space-shared spend in `month_key` (Space Providers, plus
/// Hosted Compute on single-Space Deployments when `include_compute` is true).
pub async fn all_members_month_space_spend(
    exec: &mut DbExec<'_>,
    month_key: &str,
    include_compute: bool,
) -> Result<HashMap<Id, u64>, StoreError> {
    let mut totals: HashMap<Id, u64> = HashMap::new();
    let mut q = exec.sql();
    q.push(
        "SELECT acting_user_id, CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS total \
         FROM usage_records WHERE ",
    )
    .where_space()
    .push("month_key = ")
    .bind(month_key)
    .push(" AND provider_scope = 'space' GROUP BY acting_user_id");
    for row in exec.fetch_all(q).await? {
        let user = row
            .get_str("acting_user_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("usage acting_user_id"))?;
        let total = row.get_i64("total")?;
        totals.insert(user, saturating_non_negative_u64(total));
    }

    if include_compute {
        let mut q = exec.sql();
        q.push(
            "SELECT owner_user_id, CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS total \
             FROM compute_usage_records WHERE ",
        )
        .where_space()
        .push("month_key = ")
        .bind(month_key)
        .push(" GROUP BY owner_user_id");
        for row in exec.fetch_all(q).await? {
            let user = row
                .get_str("owner_user_id")?
                .parse::<Id>()
                .map_err(|_| corrupt("compute usage owner_user_id"))?;
            let total = saturating_non_negative_u64(row.get_i64("total")?);
            let entry = totals.entry(user).or_default();
            *entry = entry.saturating_add(total);
        }
    }
    Ok(totals)
}

/// Sums recorded ledger cost and scope for each requested Run id.
pub async fn run_costs(
    exec: &mut DbExec<'_>,
    runs: &[Id],
) -> Result<HashMap<Id, RunCostTotals>, StoreError> {
    if runs.is_empty() {
        return Ok(HashMap::new());
    }
    let mut totals = HashMap::new();
    for chunk in batch_chunks(exec.dialect(), runs) {
        let ids: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        let mut q = exec.sql();
        q.push(
            "SELECT run_id, \
             CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost, \
             CAST(COALESCE(SUM(cache_savings_micro_usd), 0) AS BIGINT) AS savings, \
             CAST(COALESCE(SUM(CASE WHEN pricing_status = 'unpriced' THEN 1 ELSE 0 END), 0) AS BIGINT) AS unpriced, \
             MIN(provider_scope) AS scope \
             FROM usage_records WHERE ",
        )
        .where_space()
        .push("run_id ")
        .in_strings(&ids)
        .push(" GROUP BY run_id");
        for row in exec.fetch_all(q).await? {
            let run = row
                .get_str("run_id")?
                .parse::<Id>()
                .map_err(|_| corrupt("usage run_id"))?;
            let cost = row.get_i64("cost")?;
            let savings = row.get_i64("savings")?;
            let unpriced = row.get_i64("unpriced")?;
            let scope_text = row.get_opt_str("scope")?;
            totals.insert(
                run,
                RunCostTotals {
                    cost_micro_usd: saturating_non_negative_u64(cost),
                    cache_savings_micro_usd: saturating_non_negative_u64(savings),
                    unpriced_calls: saturating_non_negative_u64(unpriced),
                    provider_scope: scope_text.as_deref().and_then(ProviderScope::parse),
                },
            );
        }
    }
    Ok(totals)
}

/// Aggregates caller-scoped ledger cost totals per Bot.
///
/// SQLite always serves the schema 69 summary tables (they migrate on open).
/// PostgreSQL serves them only once `min_reader_version` reaches 69; until the
/// `Contract` backfill flips it, the legacy all-time ledger scan stays
/// authoritative for old Pods and fresh Expand-only schemas.
pub async fn bot_usage_costs(
    exec: &mut DbExec<'_>,
    acting_user: Id,
    bot_filter: Option<Id>,
    now_micros: i64,
) -> Result<HashMap<Id, BotCostTotals>, StoreError> {
    if usage_totals_readable(exec).await? {
        bot_usage_costs_from_totals(exec, acting_user, bot_filter, now_micros).await
    } else {
        bot_usage_costs_legacy(exec, acting_user, bot_filter, now_micros).await
    }
}

/// The schema 69 fast path: all-time cost and savings from
/// `bot_usage_cost_totals` plus the trailing 30 days of ledger rows for the
/// bounded week/month windows.
async fn bot_usage_costs_from_totals(
    exec: &mut DbExec<'_>,
    acting_user: Id,
    bot_filter: Option<Id>,
    now_micros: i64,
) -> Result<HashMap<Id, BotCostTotals>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    let week_cutoff = now_micros.saturating_sub(7 * DAY_MICROS);
    let month_cutoff = now_micros.saturating_sub(30 * DAY_MICROS);
    let dialect = exec.dialect();
    let mut q = exec.sql();
    q.push(
        "SELECT bot_id, total_cost_hi, total_cost_lo, cache_savings_hi, cache_savings_lo \
         FROM bot_usage_cost_totals WHERE ",
    )
    .where_space()
    .push("acting_user_id = ")
    .bind(acting_user);
    if let Some(bot) = bot_filter {
        q.push(" AND bot_id = ").bind(bot);
    }
    let mut totals = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("usage bot_id"))?;
        totals.insert(
            bot_id,
            BotCostTotals {
                total_cost_micro_usd: read_split_usage_u64(&row, "total_cost_hi", "total_cost_lo")?,
                cache_savings_micro_usd: read_split_usage_u64(
                    &row,
                    "cache_savings_hi",
                    "cache_savings_lo",
                )?,
                last_30_days_cost_micro_usd: 0,
                last_7_days_cost_micro_usd: 0,
                total_deployment_cost_micro_usd: 0,
                last_30_days_deployment_cost_micro_usd: 0,
                last_7_days_deployment_cost_micro_usd: 0,
            },
        );
    }
    let mut q = exec.sql();
    q.push("WITH bounds(now_at, cut_30, cut_7) AS (SELECT CAST(")
        .bind(now_micros)
        .push(" AS BIGINT), CAST(")
        .bind(month_cutoff)
        .push(" AS BIGINT), CAST(")
        .bind(week_cutoff)
        .push(" AS BIGINT)) SELECT bot_id");
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN created_at <= bounds.now_at AND created_at >= bounds.cut_30 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "month_cost",
        "month_cost_hi",
        "month_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN created_at <= bounds.now_at AND created_at >= bounds.cut_7 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "week_cost",
        "week_cost_hi",
        "week_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN provider_scope = 'deployment' AND created_at <= bounds.now_at AND created_at >= bounds.cut_30 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "month_dep_cost",
        "month_dep_cost_hi",
        "month_dep_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN provider_scope = 'deployment' AND created_at <= bounds.now_at AND created_at >= bounds.cut_7 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "week_dep_cost",
        "week_dep_cost_hi",
        "week_dep_cost_lo",
    );
    q.push(" FROM usage_records CROSS JOIN bounds WHERE ")
        .where_space()
        .push("acting_user_id = ")
        .bind(acting_user)
        .push(
            " AND bot_id IS NOT NULL AND created_at <= bounds.now_at \
             AND created_at >= bounds.cut_30",
        );
    if let Some(bot) = bot_filter {
        q.push(" AND bot_id = ").bind(bot);
    }
    q.push(" GROUP BY bot_id");
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("usage bot_id"))?;
        let month = read_saturating_sum(
            &row,
            dialect,
            "month_cost",
            "month_cost_hi",
            "month_cost_lo",
        )?;
        let week = read_saturating_sum(&row, dialect, "week_cost", "week_cost_hi", "week_cost_lo")?;
        let month_dep = read_saturating_sum(
            &row,
            dialect,
            "month_dep_cost",
            "month_dep_cost_hi",
            "month_dep_cost_lo",
        )?;
        let week_dep = read_saturating_sum(
            &row,
            dialect,
            "week_dep_cost",
            "week_dep_cost_hi",
            "week_dep_cost_lo",
        )?;
        if let Some(costs) = totals.get_mut(&bot_id) {
            costs.last_30_days_cost_micro_usd = month;
            costs.last_7_days_cost_micro_usd = week;
            costs.last_30_days_deployment_cost_micro_usd = month_dep;
            costs.last_7_days_deployment_cost_micro_usd = week_dep;
        } else {
            // A Bot with window rows but no summary row predates the schema 69
            // backfill (or the summary is being repaired); the bounded window
            // is the best exact evidence available.
            totals.insert(
                bot_id,
                BotCostTotals {
                    total_cost_micro_usd: month,
                    cache_savings_micro_usd: 0,
                    last_30_days_cost_micro_usd: month,
                    last_7_days_cost_micro_usd: week,
                    total_deployment_cost_micro_usd: month_dep,
                    last_30_days_deployment_cost_micro_usd: month_dep,
                    last_7_days_deployment_cost_micro_usd: week_dep,
                },
            );
        }
    }
    // Separate all-time Deployment hosted Model spend (in milli-credits) without
    // altering the schema-69 `bot_usage_cost_totals` table.
    let mut dep_q = exec.sql();
    dep_q.push("SELECT bot_id");
    push_saturating_sum(
        &mut dep_q,
        dialect,
        "CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "dep_total",
        "dep_total_hi",
        "dep_total_lo",
    );
    dep_q
        .push(" FROM usage_records WHERE ")
        .where_space()
        .push("acting_user_id = ")
        .bind(acting_user)
        .push(" AND bot_id IS NOT NULL AND provider_scope = 'deployment'");
    if let Some(bot) = bot_filter {
        dep_q.push(" AND bot_id = ").bind(bot);
    }
    dep_q.push(" GROUP BY bot_id");
    for row in exec.fetch_all(dep_q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("usage bot_id"))?;
        let dep_total =
            read_saturating_sum(&row, dialect, "dep_total", "dep_total_hi", "dep_total_lo")?;
        if let Some(costs) = totals.get_mut(&bot_id) {
            costs.total_deployment_cost_micro_usd = dep_total;
        }
    }
    Ok(totals)
}

/// The pre-schema-69 aggregate: one all-time scan of `usage_records`,
/// clamped non-negative and summed with the split-safe helpers.
async fn bot_usage_costs_legacy(
    exec: &mut DbExec<'_>,
    acting_user: Id,
    bot_filter: Option<Id>,
    now_micros: i64,
) -> Result<HashMap<Id, BotCostTotals>, StoreError> {
    const DAY_MICROS: i64 = 24 * 60 * 60 * 1_000_000;
    let week_cutoff = now_micros.saturating_sub(7 * DAY_MICROS);
    let month_cutoff = now_micros.saturating_sub(30 * DAY_MICROS);
    let dialect = exec.dialect();
    let mut q = exec.sql();
    q.push("WITH bounds(now_at, cut_30, cut_7) AS (SELECT CAST(")
        .bind(now_micros)
        .push(" AS BIGINT), CAST(")
        .bind(month_cutoff)
        .push(" AS BIGINT), CAST(")
        .bind(week_cutoff)
        .push(" AS BIGINT)) SELECT bot_id");
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "total_cost",
        "total_cost_hi",
        "total_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN cache_savings_micro_usd > 0 THEN cache_savings_micro_usd ELSE 0 END",
        "cache_savings",
        "cache_savings_hi",
        "cache_savings_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN created_at <= bounds.now_at AND created_at >= bounds.cut_30 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "month_cost",
        "month_cost_hi",
        "month_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN created_at <= bounds.now_at AND created_at >= bounds.cut_7 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "week_cost",
        "week_cost_hi",
        "week_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN provider_scope = 'deployment' AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "total_dep_cost",
        "total_dep_cost_hi",
        "total_dep_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN provider_scope = 'deployment' AND created_at <= bounds.now_at AND created_at >= bounds.cut_30 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "month_dep_cost",
        "month_dep_cost_hi",
        "month_dep_cost_lo",
    );
    push_saturating_sum(
        &mut q,
        dialect,
        "CASE WHEN provider_scope = 'deployment' AND created_at <= bounds.now_at AND created_at >= bounds.cut_7 AND cost_micro_usd > 0 THEN cost_micro_usd ELSE 0 END",
        "week_dep_cost",
        "week_dep_cost_hi",
        "week_dep_cost_lo",
    );
    q.push(" FROM usage_records CROSS JOIN bounds WHERE ")
        .where_space()
        .push("acting_user_id = ")
        .bind(acting_user)
        .push(" AND bot_id IS NOT NULL");
    if let Some(bot) = bot_filter {
        q.push(" AND bot_id = ").bind(bot);
    }
    q.push(" GROUP BY bot_id");
    let mut totals = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let bot_id = row
            .get_str("bot_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("usage bot_id"))?;
        totals.insert(
            bot_id,
            BotCostTotals {
                total_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "total_cost",
                    "total_cost_hi",
                    "total_cost_lo",
                )?,
                cache_savings_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "cache_savings",
                    "cache_savings_hi",
                    "cache_savings_lo",
                )?,
                last_30_days_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "month_cost",
                    "month_cost_hi",
                    "month_cost_lo",
                )?,
                last_7_days_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "week_cost",
                    "week_cost_hi",
                    "week_cost_lo",
                )?,
                total_deployment_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "total_dep_cost",
                    "total_dep_cost_hi",
                    "total_dep_cost_lo",
                )?,
                last_30_days_deployment_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "month_dep_cost",
                    "month_dep_cost_hi",
                    "month_dep_cost_lo",
                )?,
                last_7_days_deployment_cost_micro_usd: read_saturating_sum(
                    &row,
                    dialect,
                    "week_dep_cost",
                    "week_dep_cost_hi",
                    "week_dep_cost_lo",
                )?,
            },
        );
    }
    Ok(totals)
}

/// Reads the Space's monthly Member quota policy and optional Deployment default.
pub async fn quota_policy(exec: &mut DbExec<'_>) -> Result<StoredQuotaPolicy, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT default_monthly_limit_micro_usd, default_deployment_model, updated_at, updated_by \
         FROM space_quota_policy WHERE ",
    )
    .where_space()
    .push("policy_key = 'default'");
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(StoredQuotaPolicy::default());
    };
    let limit = row.get_opt_i64("default_monthly_limit_micro_usd")?;
    let dep_model = row.get_opt_str("default_deployment_model")?;
    let updated_at = row.get_i64("updated_at")?;
    let updated_by = row.get_opt_str("updated_by")?;
    Ok(StoredQuotaPolicy {
        default_monthly_limit_micro_usd: limit.and_then(|v| u64::try_from(v).ok()),
        default_deployment_model: dep_model
            .map(|s| s.parse::<Id>())
            .transpose()
            .map_err(|_| corrupt("quota default_deployment_model"))?,
        updated_at,
        updated_by: updated_by
            .map(|s| s.parse::<Id>())
            .transpose()
            .map_err(|_| corrupt("quota updated_by"))?,
    })
}

/// Saves the Space's monthly Member quota policy and optional Deployment default.
#[cfg(any(test, feature = "test-support"))]
pub async fn set_quota_policy(
    exec: &mut DbExec<'_>,
    policy: &StoredQuotaPolicy,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("space_quota_policy")
        .col("policy_key", "default")
        .col(
            "default_monthly_limit_micro_usd",
            policy.default_monthly_limit_micro_usd.map(u64_to_db_i64),
        )
        .col("default_deployment_model", policy.default_deployment_model)
        .col("updated_at", policy.updated_at)
        .col("updated_by", policy.updated_by)
        .finish()
        .on_conflict(&["policy_key"])
        .push(
            " DO UPDATE SET \
             default_monthly_limit_micro_usd = EXCLUDED.default_monthly_limit_micro_usd, \
             default_deployment_model = EXCLUDED.default_deployment_model, \
             updated_at = EXCLUDED.updated_at, \
             updated_by = EXCLUDED.updated_by",
        );
    exec.execute(q).await?;
    Ok(())
}

/// Applies one targeted `space_quota_policy` mutation inside an open write
/// transaction. Shared by command appends and standalone quota-policy updates.
pub async fn apply_quota_policy_write_in_tx(
    exec: &mut DbExec<'_>,
    write: &QuotaPolicyWrite,
) -> Result<(), StoreError> {
    match write {
        QuotaPolicyWrite::ClearDefaultDeploymentModel {
            updated_at,
            updated_by,
        } => {
            let mut q = exec.sql();
            q.push(
                "UPDATE space_quota_policy \
                 SET default_deployment_model = NULL, updated_at = ",
            )
            .bind(*updated_at)
            .push(", updated_by = ")
            .bind(*updated_by)
            .push(" WHERE ")
            .where_space()
            .push("policy_key = 'default' AND default_deployment_model IS NOT NULL");
            exec.execute(q).await?;
        }
        QuotaPolicyWrite::SetDefaultDeploymentModel {
            model,
            updated_at,
            updated_by,
        } => {
            let mut q = exec.sql();
            q.insert("space_quota_policy")
                .col("policy_key", "default")
                .col("default_monthly_limit_micro_usd", None::<i64>)
                .col("default_deployment_model", *model)
                .col("updated_at", *updated_at)
                .col("updated_by", *updated_by)
                .finish()
                .on_conflict(&["policy_key"])
                .push(
                    " DO UPDATE SET \
                     default_deployment_model = EXCLUDED.default_deployment_model, \
                     updated_at = EXCLUDED.updated_at, \
                     updated_by = EXCLUDED.updated_by",
                );
            exec.execute(q).await?;
        }
        QuotaPolicyWrite::SetDefaultMonthlyLimit {
            monthly_limit_micro_usd,
            updated_at,
            updated_by,
        } => {
            let mut q = exec.sql();
            q.insert("space_quota_policy")
                .col("policy_key", "default")
                .col(
                    "default_monthly_limit_micro_usd",
                    monthly_limit_micro_usd.map(u64_to_db_i64),
                )
                .col("default_deployment_model", None::<Id>)
                .col("updated_at", *updated_at)
                .col("updated_by", *updated_by)
                .finish()
                .on_conflict(&["policy_key"])
                .push(
                    " DO UPDATE SET \
                     default_monthly_limit_micro_usd = EXCLUDED.default_monthly_limit_micro_usd, \
                     updated_at = EXCLUDED.updated_at, \
                     updated_by = EXCLUDED.updated_by",
                );
            exec.execute(q).await?;
        }
    }
    Ok(())
}

/// Applies one targeted `space_quota_policy` update and records its command
/// result inside the caller's open write transaction.
///
/// Returns `Ok(Some(record))` when `command` was already recorded with a
/// matching fingerprint, leaving `space_quota_policy` untouched.
pub async fn set_quota_policy_with_command(
    exec: &mut DbExec<'_>,
    write: &QuotaPolicyWrite,
    command: Id,
    fingerprint: &str,
    result: &serde_json::Value,
) -> Result<Option<CommandRecord>, StoreError> {
    if let Some(record) = read_command_in_tx(exec, command).await? {
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        return Ok(Some(record));
    }
    apply_quota_policy_write_in_tx(exec, write).await?;
    insert_zero_seq_command_in_tx(exec, command, fingerprint, result).await?;
    Ok(None)
}

/// Lists all per-Member monthly quota overrides.
pub async fn member_quotas(exec: &mut DbExec<'_>) -> Result<Vec<StoredMemberQuota>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT user_id, mode, monthly_limit_micro_usd, updated_at, updated_by \
         FROM space_member_quotas",
    )
    .where_space_only()
    .push(" ORDER BY user_id ASC");
    let rows = exec.fetch_all(q).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let user_text = row.get_str("user_id")?;
        let mode_text = row.get_str("mode")?;
        let limit = row.get_opt_i64("monthly_limit_micro_usd")?;
        let updated_at = row.get_i64("updated_at")?;
        let updated_by_text = row.get_str("updated_by")?;
        out.push(StoredMemberQuota {
            user_id: user_text
                .parse::<Id>()
                .map_err(|_| corrupt("member quota user_id"))?,
            mode: parse_member_quota_mode(&mode_text),
            monthly_limit_micro_usd: limit.and_then(|v| u64::try_from(v).ok()),
            updated_at,
            updated_by: updated_by_text
                .parse::<Id>()
                .map_err(|_| corrupt("member quota updated_by"))?,
        });
    }
    Ok(out)
}

async fn upsert_member_quota(
    exec: &mut DbExec<'_>,
    quota: &StoredMemberQuota,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("space_member_quotas")
        .col("user_id", quota.user_id)
        .col("mode", member_quota_mode_as_str(quota.mode))
        .col(
            "monthly_limit_micro_usd",
            quota.monthly_limit_micro_usd.map(u64_to_db_i64),
        )
        .col("updated_at", quota.updated_at)
        .col("updated_by", quota.updated_by)
        .finish()
        .on_conflict(&["user_id"])
        .push(
            " DO UPDATE SET \
             mode = EXCLUDED.mode, \
             monthly_limit_micro_usd = EXCLUDED.monthly_limit_micro_usd, \
             updated_at = EXCLUDED.updated_at, \
             updated_by = EXCLUDED.updated_by",
        );
    exec.execute(q).await?;
    Ok(())
}

async fn delete_member_quota_row(exec: &mut DbExec<'_>, user: Id) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("DELETE FROM space_member_quotas WHERE ")
        .where_space()
        .push("user_id = ")
        .bind(user);
    exec.execute(q).await?;
    Ok(())
}

/// Applies one per-Member quota mutation inside an open write transaction.
pub async fn apply_member_quota_write_in_tx(
    exec: &mut DbExec<'_>,
    write: &MemberQuotaWrite,
) -> Result<(), StoreError> {
    match write {
        MemberQuotaWrite::Upsert(quota) => upsert_member_quota(exec, quota).await,
        MemberQuotaWrite::Delete { user } => delete_member_quota_row(exec, *user).await,
    }
}

/// Upserts one Member's monthly quota override.
#[cfg(any(test, feature = "test-support"))]
pub async fn set_member_quota(
    exec: &mut DbExec<'_>,
    quota: &StoredMemberQuota,
) -> Result<(), StoreError> {
    upsert_member_quota(exec, quota).await
}

/// Removes one Member's override so they inherit the Space default.
#[cfg(any(test, feature = "test-support"))]
pub async fn delete_member_quota(exec: &mut DbExec<'_>, user: Id) -> Result<(), StoreError> {
    delete_member_quota_row(exec, user).await
}

/// Applies one per-Member quota mutation and records its command result inside
/// the caller's open write transaction.
///
/// Returns `Ok(Some(record))` when `command` was already recorded with a
/// matching fingerprint, leaving `space_member_quotas` untouched.
pub async fn set_member_quota_with_command(
    exec: &mut DbExec<'_>,
    write: &MemberQuotaWrite,
    command: Id,
    fingerprint: &str,
    result: &serde_json::Value,
) -> Result<Option<CommandRecord>, StoreError> {
    if let Some(record) = read_command_in_tx(exec, command).await? {
        if record.fingerprint != fingerprint {
            return Err(StoreError::IdempotencyConflict(command));
        }
        return Ok(Some(record));
    }
    apply_member_quota_write_in_tx(exec, write).await?;
    insert_zero_seq_command_in_tx(exec, command, fingerprint, result).await?;
    Ok(None)
}

/// Lists Deployment ledger rows whose Control Plane debit has not yet confirmed.
pub async fn unsynced_deployment_usage(
    exec: &mut DbExec<'_>,
) -> Result<Vec<UsageRecordRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(USAGE_RECORD_COLUMNS)
        .push(" FROM usage_records")
        .indexed_by("usage_records_unsynced_deployment")
        .push(" WHERE ")
        .where_space()
        .push("provider_scope = 'deployment' AND deployment_synced = 0 ORDER BY created_at ASC, id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(usage_record_from_row).collect()
}

/// Returns whether any Model or Hosted Compute ledger row still awaits its
/// Control Plane debit.
pub async fn unsynced_deployment_pending(exec: &mut DbExec<'_>) -> Result<bool, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT EXISTS(SELECT 1 FROM usage_records")
        .indexed_by("usage_records_unsynced_deployment")
        .push(" WHERE ")
        .where_space()
        .push(
            "provider_scope = 'deployment' AND deployment_synced = 0) \
             OR EXISTS(SELECT 1 FROM compute_usage_records",
        )
        .indexed_by("compute_usage_unsynced_deployment")
        .push(" WHERE ")
        .where_space()
        .push("billing_scope = 'deployment' AND deployment_synced = 0)");
    exec.fetch_bool(q).await.map_err(StoreError::from)
}

/// Sums local Deployment ledger costs whose Control Plane debit has not yet
/// confirmed, optionally narrowed to one User (Acting User for Models and
/// Computer owner for Hosted Compute).
pub async fn unsynced_deployment_spend_micro_usd(
    exec: &mut DbExec<'_>,
    user: Option<Id>,
) -> Result<u64, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT CAST(COALESCE((SELECT SUM(cost_micro_usd) FROM usage_records")
        .indexed_by("usage_records_unsynced_deployment")
        .push(" WHERE ")
        .where_space()
        .push("provider_scope = 'deployment' AND deployment_synced = 0");
    if let Some(user_id) = user {
        q.push(" AND acting_user_id = ").bind(user_id);
    }
    q.push(
        "), 0) AS BIGINT) + CAST(COALESCE((SELECT SUM(cost_micro_usd) FROM compute_usage_records",
    )
    .indexed_by("compute_usage_unsynced_deployment")
    .push(" WHERE ")
    .where_space()
    .push("billing_scope = 'deployment' AND deployment_synced = 0");
    if let Some(user_id) = user {
        q.push(" AND owner_user_id = ").bind(user_id);
    }
    q.push("), 0) AS BIGINT)");
    let total = exec.fetch_i64(q).await?;
    Ok(saturating_non_negative_u64(total))
}

/// Marks one Deployment ledger row synced after the Control Plane confirms its debit.
pub async fn mark_deployment_usage_synced(exec: &mut DbExec<'_>, id: Id) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE usage_records SET deployment_synced = 1 WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

/// Records one immutable Hosted Compute ledger row idempotently.
pub async fn record_compute_usage(
    exec: &mut DbExec<'_>,
    row: &ComputeUsageRecordRow,
) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.insert("compute_usage_records")
        .col("id", row.id)
        .col("idempotency_key", row.idempotency_key.as_str())
        .col("created_at", row.created_at)
        .col("month_key", row.month_key.as_str())
        .col("day_key", row.day_key.as_str())
        .col("owner_user_id", row.owner_user_id)
        .col("computer_id", row.computer_id)
        .col("computer_name", row.computer_name.as_str())
        .col("is_default", DbVal::I32(Some(i32::from(row.is_default))))
        .col("session_id", row.session_id.as_str())
        .col("slice_index", u64_to_db_i64(row.slice_index))
        .col("duration_seconds", u64_to_db_i64(row.duration_seconds))
        .col("billing_scope", row.billing_scope.as_str())
        .col(
            "rate_micro_usd_per_hour",
            u64_to_db_i64(row.rate_micro_usd_per_hour),
        )
        .col("cost_micro_usd", u64_to_db_i64(row.cost_micro_usd))
        .col(
            "deployment_synced",
            DbVal::I32(Some(i32::from(row.deployment_synced))),
        )
        .finish()
        .on_conflict(&["idempotency_key"])
        .push(" DO NOTHING");
    exec.execute(q).await?;
    Ok(())
}

/// Aggregates Hosted Compute cost, billed seconds, and distinct session count
/// per Computer owner directly in SQL.
pub async fn compute_totals_by_member(
    exec: &mut DbExec<'_>,
    since: Option<i64>,
) -> Result<HashMap<Id, neha_record::billing::MemberComputeTotals>, StoreError> {
    let mut q = exec.sql();
    q.push(
        "SELECT owner_user_id, \
         CAST(COALESCE(SUM(cost_micro_usd), 0) AS BIGINT) AS cost, \
         CAST(COALESCE(SUM(duration_seconds), 0) AS BIGINT) AS seconds, \
         CAST(COUNT(DISTINCT session_id) AS BIGINT) AS sessions \
         FROM compute_usage_records",
    );
    if let Some(since) = since {
        q.push(" WHERE ")
            .where_space()
            .push("created_at >= ")
            .bind(since);
    } else {
        q.where_space_only();
    }
    q.push(" GROUP BY owner_user_id");
    let mut totals = HashMap::new();
    for row in exec.fetch_all(q).await? {
        let user = row
            .get_str("owner_user_id")?
            .parse::<Id>()
            .map_err(|_| corrupt("compute usage owner_user_id"))?;
        totals.insert(
            user,
            neha_record::billing::MemberComputeTotals {
                cost_micro_usd: saturating_non_negative_u64(row.get_i64("cost")?),
                seconds: saturating_non_negative_u64(row.get_i64("seconds")?),
                sessions: saturating_non_negative_u64(row.get_i64("sessions")?),
            },
        );
    }
    Ok(totals)
}

/// Lists Hosted Compute ledger rows since a bound, optionally for one owner.
pub async fn compute_usage_records(
    exec: &mut DbExec<'_>,
    since: Option<i64>,
    owner: Option<Id>,
) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COMPUTE_USAGE_RECORD_COLUMNS)
        .push(" FROM compute_usage_records WHERE ")
        .where_space()
        .push("1 = 1");
    if let Some(since) = since {
        q.push(" AND created_at >= ").bind(since);
    }
    if let Some(owner) = owner {
        q.push(" AND owner_user_id = ").bind(owner);
    }
    q.push(" ORDER BY created_at ASC, id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(compute_usage_record_from_row).collect()
}

/// Lists Hosted Compute ledger rows whose Control Plane debit has not yet confirmed.
pub async fn unsynced_compute_usage(
    exec: &mut DbExec<'_>,
) -> Result<Vec<ComputeUsageRecordRow>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT ")
        .push(COMPUTE_USAGE_RECORD_COLUMNS)
        .push(" FROM compute_usage_records")
        .indexed_by("compute_usage_unsynced_deployment")
        .push(" WHERE ")
        .where_space()
        .push("billing_scope = 'deployment' AND deployment_synced = 0 ORDER BY created_at ASC, id ASC");
    let rows = exec.fetch_all(q).await?;
    rows.iter().map(compute_usage_record_from_row).collect()
}

/// Marks one Hosted Compute ledger row synced after the Control Plane confirms its debit.
pub async fn mark_compute_usage_synced(exec: &mut DbExec<'_>, id: Id) -> Result<(), StoreError> {
    let mut q = exec.sql();
    q.push("UPDATE compute_usage_records SET deployment_synced = 1 WHERE ")
        .where_space()
        .push("id = ")
        .bind(id);
    exec.execute(q).await?;
    Ok(())
}

async fn read_command_in_tx(
    exec: &mut DbExec<'_>,
    command: Id,
) -> Result<Option<CommandRecord>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT fingerprint, last_seq, result FROM commands WHERE ")
        .where_space()
        .push("command_id = ")
        .bind(command);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let fingerprint = row.get_str("fingerprint")?;
    let last = row.get_i64("last_seq")?;
    let last_seq = Seq::from_i64(last).ok_or_else(|| corrupt("command cursor"))?;
    let stored = row.get_opt_str("result")?;
    let result = stored
        .map(|text| serde_json::from_str(&text).map_err(|_| corrupt("command result is not JSON")))
        .transpose()?;
    Ok(Some(CommandRecord {
        fingerprint,
        last_seq,
        result,
    }))
}

async fn insert_zero_seq_command_in_tx(
    exec: &mut DbExec<'_>,
    command: Id,
    fingerprint: &str,
    result: &serde_json::Value,
) -> Result<(), StoreError> {
    let stored = serde_json::to_string(result).map_err(|_| corrupt("command result"))?;
    let mut q = exec.sql();
    q.insert("commands")
        .col("command_id", command)
        .col("fingerprint", fingerprint)
        .col("first_seq", 0_i64)
        .col("last_seq", 0_i64)
        .col("result", stored)
        .col("created_at", neha::time::Timestamp::now().as_microseconds())
        .finish();
    exec.execute(q).await?;
    Ok(())
}
