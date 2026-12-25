//! Model usage aggregation: provider labels, per-Member totals, and the
//! usage summary built from projected Runs or from SQL aggregates.

use std::collections::{BTreeMap, HashMap, HashSet};

use neha::id::Id;
use neha::role::Role;
use neha::surface::{
    AccountCreditSummary, BotUsageRow, DailyUsagePoint, MemberQuotaMode, MemberQuotaStatus,
    MemberUsageRow, ModelUsageRow, OriginUsageRow, UnpricedModelHint, UsagePeriod, UsageQueryScope,
    UsageSummaryResult,
};
use neha::time::Timestamp;
use neha::usage::{
    ComputePolicy, ComputerUsageRow, PricingStatus, ProviderScope, Usage, UsageCallKind,
    UsageKindFilter,
};

use super::{
    ComputeUsageRecordRow, StoredMemberQuota, StoredQuotaPolicy, UsageRecordRow,
    resolve_member_quota_status,
};
use crate::state::State;

/// Finds runnable Space-owned Models (`tools == true`) that currently have no pricing configured.
#[must_use]
pub fn unpriced_space_models(state: &State) -> Vec<UnpricedModelHint> {
    let mut hints = Vec::new();
    for model in state.models.values() {
        if !model.tools {
            continue;
        }
        let Some(provider) = state.providers.get(&model.provider) else {
            continue;
        };
        if provider.owner.is_some() {
            continue;
        }
        if model.pricing.is_none() {
            hints.push(UnpricedModelHint {
                model_id: model.id,
                provider_id: provider.id,
                provider_name: provider_label(provider),
                model_name: model.name.clone(),
            });
        }
    }
    hints.sort_by(|a, b| {
        a.provider_name
            .cmp(&b.provider_name)
            .then_with(|| a.model_name.cmp(&b.model_name))
    });
    hints
}

/// Readable, credential-free display label for a Space or Personal Provider.
///
/// A friendly name wins over a catalog vendor, and an unnamed Provider
/// contributes its endpoint's host. The ledger snapshots this label, so it
/// must never carry URL credentials.
#[must_use]
pub fn provider_label(provider: &crate::state::ProviderView) -> String {
    let label = provider
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            provider
                .vendor
                .as_deref()
                .filter(|vendor| !vendor.is_empty())
        })
        .or_else(|| {
            provider
                .metadata_vendor
                .as_deref()
                .filter(|vendor| !vendor.is_empty())
        })
        .unwrap_or(provider.base_url.as_str());
    safe_provider_label(label)
}

/// Returns a Provider label that is safe to snapshot, report, and print.
///
/// A URL or bare endpoint label (an unnamed Provider falls back to its
/// address) reduces to its host and port, so userinfo, path, query, and
/// fragment never reach the immutable ledger, a usage report, or a terminal.
/// Any other label is kept, with a recognized credential masked. Reports pass
/// historical snapshots through the same rule because those rows predate it.
#[must_use]
pub fn safe_provider_label(label: &str) -> String {
    let label = label.trim();
    // A slash in a friendly name (AC/DC) is not by itself an endpoint.
    let authority = label
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or_default();
    let acronym_pair = label.split_once('/').is_some_and(|(left, right)| {
        !left.is_empty()
            && !right.is_empty()
            && left
                .bytes()
                .chain(right.bytes())
                .all(|b| b.is_ascii_uppercase())
    });
    let address = label.contains("://")
        || label.starts_with("//")
        || (authority.contains(':') && authority.contains('@'))
        || (authority != label
            && (authority.contains(['.', ':', '['])
                || authority.eq_ignore_ascii_case("localhost")
                || label.contains('=')
                || (!label.contains(char::is_whitespace) && !acronym_pair)));
    if !address {
        return neha::redact::mask(label);
    }
    // Intranet authorities need not be dotted. An invalid address must not
    // fall back to the original string: its query may still be a credential.
    let candidate = if label.contains("://") {
        label.to_owned()
    } else {
        format!("https://{}", label.trim_start_matches("//"))
    };
    url::Url::parse(&candidate)
        .ok()
        .and_then(|url| {
            let host = url.host_str()?;
            Some(
                url.port()
                    .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")),
            )
        })
        .unwrap_or_else(|| "Provider".to_owned())
}

/// Returns the Provider id a usage report may name for one ledger row.
///
/// The ledger snapshots the label with every call, while the id is a live
/// reference: it is only reported for a source the caller can still see in
/// the Space directory. A removed Personal or Space Provider keeps its
/// snapshot label, usage, and cost in history without naming an identifier
/// that no longer resolves, and a Personal Provider is never named to anyone
/// but its owner. Only Deployment Providers in the current catalog qualify.
#[must_use]
pub fn visible_provider_id(
    row: &UsageRecordRow,
    caller_id: Id,
    state: &State,
    hosted: &[crate::state::ProviderView],
) -> Option<Id> {
    visible_provider_id_for(
        row.provider_scope,
        row.provider_id,
        caller_id,
        state,
        hosted,
    )
}

fn visible_provider_id_for(
    provider_scope: ProviderScope,
    provider_id: Id,
    caller_id: Id,
    state: &State,
    hosted: &[crate::state::ProviderView],
) -> Option<Id> {
    match provider_scope {
        ProviderScope::Personal => state
            .providers
            .get(&provider_id)
            .filter(|provider| provider.owner == Some(caller_id))
            .map(|_| provider_id),
        ProviderScope::Space => state
            .providers
            .get(&provider_id)
            .filter(|provider| provider.owner.is_none())
            .map(|_| provider_id),
        ProviderScope::Deployment => hosted.iter().find(|p| p.id == provider_id).map(|p| p.id),
    }
}

/// One Member's Hosted Compute usage over a query window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemberComputeTotals {
    /// Recorded cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Billed seconds.
    pub seconds: u64,
    /// Distinct billed sessions.
    pub sessions: u64,
}

/// Filters for one SQL-aggregated `usage_summary` read.
///
/// `include_model` and `include_compute` follow the requested usage family;
/// `include_member_breakdown` is set for the Space-wide view, whose report
/// carries each Member's Model period spend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageSummaryQuery {
    /// Restrict Model rows to one Acting User (`Me` scope).
    pub acting_user: Option<Id>,
    /// Lower bound on ledger creation time, in Unix microseconds.
    pub since_micros: Option<i64>,
    /// Exclude Personal Provider rows (`Space` scope).
    pub exclude_personal: bool,
    /// Exclude Account-funded Deployment Provider rows (`Space` scope on multi-Space).
    pub exclude_deployment: bool,
    /// Restrict Model rows to one Bot (`usage_summary` Bot filter).
    pub bot: Option<Id>,
    /// Include the Model usage family.
    pub include_model: bool,
    /// Include the Hosted Compute usage family.
    pub include_compute: bool,
    /// Include each Member's Model period spend.
    pub include_member_breakdown: bool,
}

/// SQL-aggregated Model usage for one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageModelAggregate {
    /// Model call rows in the period.
    pub calls: u64,
    /// Sum of every Model row's normalized usage.
    pub usage: Usage,
    /// Total Model cost, in micro-USD.
    pub cost_micro_usd: u64,
    /// Total prompt cache savings, in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Prompt cache savings on Deployment Providers (in milli-credits).
    pub deployment_cache_savings_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Distinct non-null Run ids across the Model rows.
    pub runs: u64,
    /// Model calls answered by a Deployment Provider (used to decide whether
    /// the Deployment catalog is needed to resolve visible Provider ids).
    pub deployment_calls: u64,
    /// Model cost charged to Personal Providers.
    pub personal_cost_micro_usd: u64,
    /// Model cost charged to Space Providers.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers.
    pub deployment_cost_micro_usd: u64,
    /// Per-day Model aggregates, ordered by day key.
    pub daily: Vec<UsageDayAggregate>,
    /// Per-call-kind Model aggregates.
    pub by_origin: Vec<UsageOriginAggregate>,
    /// Per-`(provider_scope, provider_id, provider_name, model_name)` groups;
    /// the report cleans and merges Provider labels in Rust.
    pub by_model: Vec<UsageModelGroupAggregate>,
    /// Per-`(bot_id, acting_user_id)` groups for Bot folding in Rust.
    pub by_bot: Vec<UsageBotGroupAggregate>,
    /// Per-Acting-User Model period aggregates for the Space-wide view.
    pub by_member: Vec<UsageMemberAggregate>,
}

/// SQL-aggregated Model usage for one UTC day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDayAggregate {
    /// UTC day key (`YYYY-MM-DD`).
    pub day: String,
    /// Model calls made that day.
    pub calls: u64,
    /// Sum of `uncached_input + cache_read + cache_write + output`.
    pub tokens: u64,
    /// Calls that day whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Total Model cost that day.
    pub cost_micro_usd: u64,
    /// Model cost charged to Personal Providers that day.
    pub personal_cost_micro_usd: u64,
    /// Model cost charged to Space Providers that day.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers that day.
    pub deployment_cost_micro_usd: u64,
}

/// SQL-aggregated Model usage for one call kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageOriginAggregate {
    /// The call kind (chat, group, automation, board task, subagent, compaction).
    pub call_kind: UsageCallKind,
    /// Calls of this kind.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Cost charged to Deployment Providers (in milli-credits).
    pub deployment_cost_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Model usage for one Provider snapshot and Model name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageModelGroupAggregate {
    /// Provider ownership scope.
    pub provider_scope: ProviderScope,
    /// Provider identifier.
    pub provider_id: Id,
    /// Provider label snapshot as stored on the ledger row.
    pub provider_name: String,
    /// Model API name snapshot.
    pub model_name: String,
    /// Calls in this group.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Total cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Model usage for one `(bot_id, acting_user_id)` group.
///
/// Rows meet here so Rust can apply the live Bot visibility policy and fold
/// private Bots into one anonymous bucket without loading individual calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageBotGroupAggregate {
    /// Bot identifier, if the calls belonged to a Bot.
    pub bot_id: Option<Id>,
    /// Acting User attributed to the calls.
    pub acting_user_id: Id,
    /// Earliest Bot name snapshot in this group.
    pub bot_name: Option<String>,
    /// Calls in this group.
    pub calls: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Cost charged to Deployment Providers (in milli-credits).
    pub deployment_cost_micro_usd: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
    /// Distinct non-null Run ids in this group.
    pub runs: u64,
}

/// SQL-aggregated Model period spend for one Acting User.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageMemberAggregate {
    /// The Acting User.
    pub acting_user_id: Id,
    /// Total Model cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Model cost charged to Space Providers.
    pub space_cost_micro_usd: u64,
    /// Model cost charged to Deployment Providers.
    pub deployment_cost_micro_usd: u64,
    /// Sum of normalized usage.
    pub usage: Usage,
    /// Calls in the period.
    pub calls: u64,
    /// Calls whose cost is unpriced.
    pub unpriced_calls: u64,
}

/// SQL-aggregated Hosted Compute usage for one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageComputeAggregate {
    /// Total Hosted Compute cost, in micro-USD.
    pub cost_micro_usd: u64,
    /// Total billed seconds.
    pub seconds: u64,
    /// Distinct live session identifiers across the filtered slices.
    pub sessions: u64,
    /// Per-day Hosted Compute aggregates.
    pub daily: Vec<UsageComputeDayAggregate>,
    /// Per-Compute-owner totals, including each owner's distinct sessions.
    pub by_member: HashMap<Id, MemberComputeTotals>,
    /// Per-Computer totals with the latest billing snapshot.
    pub by_computer: Vec<UsageComputerAggregate>,
}

/// SQL-aggregated Hosted Compute usage for one UTC day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageComputeDayAggregate {
    /// UTC day key (`YYYY-MM-DD`).
    pub day: String,
    /// Hosted Compute cost that day.
    pub cost_micro_usd: u64,
    /// Billed seconds that day.
    pub seconds: u64,
}

/// SQL-aggregated Hosted Compute usage for one Computer with its latest
/// `(created_at, id)` snapshot and OR of `is_default` across the period.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageComputerAggregate {
    /// The Computer.
    pub computer_id: Id,
    /// Snapshot name from the latest billing row.
    pub computer_name: String,
    /// Snapshot owner from the latest billing row.
    pub owner_user_id: Id,
    /// Whether any billing row in the period marked a Default Computer.
    pub is_default: bool,
    /// Distinct session identifiers.
    pub sessions: u64,
    /// Total billed seconds.
    pub seconds: u64,
    /// Total cost in micro-USD.
    pub cost_micro_usd: u64,
}

/// The SQL-aggregated inputs of one `usage_summary` query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSummaryAggregates {
    /// The Model family, present when the query included Models.
    pub model: Option<UsageModelAggregate>,
    /// The Hosted Compute family, present when the query included Compute.
    pub compute: Option<UsageComputeAggregate>,
}

/// Aggregates Hosted Compute ledger rows by Computer owner.
#[must_use]
pub fn compute_totals_by_member(
    rows: &[ComputeUsageRecordRow],
) -> HashMap<Id, MemberComputeTotals> {
    let mut totals: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut sessions: HashMap<Id, HashSet<&str>> = HashMap::new();
    for row in rows {
        let total = totals.entry(row.owner_user_id).or_default();
        total.cost_micro_usd = total.cost_micro_usd.saturating_add(row.cost_micro_usd);
        total.seconds = total.seconds.saturating_add(row.duration_seconds);
        sessions
            .entry(row.owner_user_id)
            .or_default()
            .insert(row.session_id.as_str());
    }
    for (user, sessions) in sessions {
        if let Some(total) = totals.get_mut(&user) {
            total.sessions = sessions.len() as u64;
        }
    }
    totals
}

/// Builds the Model-only period totals consumed by [`build_member_usage_rows`].
///
/// `month_spend_by_member` already counts Hosted Compute (it is the Member
/// quota authority for both families), while the row builder adds the Compute
/// total back to the period figure. Subtracting the Compute share here keeps
/// each Member's reported period spend equal to Model + Compute.
#[must_use]
pub fn model_period_spend_by_member(
    month_spend_by_member: &HashMap<Id, u64>,
    compute_by_member: &HashMap<Id, MemberComputeTotals>,
) -> HashMap<Id, (u64, u64, u64, Usage, u64, u64)> {
    month_spend_by_member
        .iter()
        .map(|(user, spent)| {
            let compute = compute_by_member.get(user).copied().unwrap_or_default();
            (
                *user,
                (
                    spent.saturating_sub(compute.cost_micro_usd),
                    0,
                    0,
                    Usage::default(),
                    0,
                    0,
                ),
            )
        })
        .collect()
}

struct BotAccumulator {
    name: String,
    deleted: bool,
    runs: u64,
    calls: u64,
    usage: Usage,
    cost_micro_usd: u64,
    deployment_cost_micro_usd: u64,
    unpriced_calls: u64,
}

struct ComputerAccumulator {
    name: String,
    owner_user_id: Id,
    is_default: bool,
    sessions: u64,
    seconds: u64,
    cost_micro_usd: u64,
}

struct UsageSummaryTotals {
    model_cost_micro_usd: u64,
    cache_savings_micro_usd: u64,
    deployment_cache_savings_micro_usd: u64,
    usage: Usage,
    distinct_runs: u64,
    call_count: u64,
    unpriced_calls: u64,
    space_owned_cost_micro_usd: u64,
    deployment_cost_micro_usd: u64,
    personal_cost_micro_usd: u64,
    compute_cost_micro_usd: u64,
    compute_seconds: u64,
    compute_sessions: u64,
}

struct UsageSummaryContext<'a> {
    scope: UsageQueryScope,
    period: UsagePeriod,
    state: &'a State,
    policy: &'a StoredQuotaPolicy,
    member_overrides: &'a [StoredMemberQuota],
    month_spend_by_member: &'a HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<AccountCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
}

struct UsageSummaryMaps {
    totals: UsageSummaryTotals,
    daily_map: BTreeMap<String, DailyUsagePoint>,
    model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow>,
    bot_map: HashMap<Option<Id>, BotAccumulator>,
    origin_map: HashMap<UsageCallKind, OriginUsageRow>,
    member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)>,
    compute_by_member: HashMap<Id, MemberComputeTotals>,
    computer_map: HashMap<Id, ComputerAccumulator>,
}

fn finish_usage_summary(
    context: UsageSummaryContext<'_>,
    maps: UsageSummaryMaps,
) -> UsageSummaryResult {
    let UsageSummaryContext {
        scope,
        period,
        state,
        policy,
        member_overrides,
        month_spend_by_member,
        my_quota,
        deployment_credit,
        compute_policy,
        now,
    } = context;
    let UsageSummaryMaps {
        totals,
        daily_map,
        model_map,
        bot_map,
        origin_map,
        member_period_map,
        compute_by_member,
        computer_map,
    } = maps;
    let mut by_computer: Vec<(Id, ComputerUsageRow)> = computer_map
        .into_iter()
        .map(|(computer_id, agg)| {
            let view = state.computers.get(&computer_id);
            // Only a Space-wide view needs to attribute a Computer to its
            // owner; the caller's own usage already identifies them.
            let owner = (scope == UsageQueryScope::Space)
                .then(|| state.users.get(&agg.owner_user_id))
                .flatten()
                .map(|user| (user.id, user.display_name.clone()));
            (
                computer_id,
                ComputerUsageRow {
                    computer_id: view.is_some().then_some(computer_id),
                    computer_name: view.map_or(agg.name, |view| view.name.clone()),
                    is_default: view.map_or(agg.is_default, |view| view.space),
                    deleted: view.is_none(),
                    sessions: agg.sessions,
                    seconds: agg.seconds,
                    cost_micro_usd: agg.cost_micro_usd,
                    owner_user_id: owner.as_ref().map(|(user, _)| *user),
                    owner_name: owner.map(|(_, name)| name),
                },
            )
        })
        .collect();
    // A deleted Computer hides its id but still sorts by it, so two same-named
    // deleted Computers keep one stable order.
    by_computer.sort_by(|(a_id, a), (b_id, b)| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.seconds.cmp(&a.seconds))
            .then_with(|| a.computer_name.cmp(&b.computer_name))
            .then_with(|| a_id.cmp(b_id))
    });
    let by_computer: Vec<ComputerUsageRow> = by_computer.into_iter().map(|(_, row)| row).collect();
    let model_cost_micro_usd = totals.model_cost_micro_usd;
    let total_cost_micro_usd = model_cost_micro_usd.saturating_add(totals.compute_cost_micro_usd);

    let mut by_model: Vec<(Id, ModelUsageRow)> = model_map
        .into_iter()
        .map(|((_, provider_id, _, _), row)| (provider_id, row))
        .collect();
    // A withheld Provider id still sorts by the real one, so same-named
    // removed sources keep one stable order without exposing the id.
    by_model.sort_by(|(a_id, a), (b_id, b)| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.usage.budgeted().cmp(&a.usage.budgeted()))
            .then_with(|| a.model_name.cmp(&b.model_name))
            .then_with(|| a.provider_name.cmp(&b.provider_name))
            .then_with(|| a.provider_scope.as_str().cmp(b.provider_scope.as_str()))
            .then_with(|| a_id.cmp(b_id))
    });
    let by_model: Vec<ModelUsageRow> = by_model.into_iter().map(|(_, row)| row).collect();

    let mut by_bot: Vec<BotUsageRow> = bot_map
        .into_iter()
        .map(|(bot_id, agg)| BotUsageRow {
            bot_id,
            bot_name: agg.name,
            deleted: agg.deleted,
            runs: agg.runs,
            calls: agg.calls,
            usage: agg.usage,
            cost_micro_usd: agg.cost_micro_usd,
            deployment_cost_micro_usd: agg.deployment_cost_micro_usd,
            unpriced_calls: agg.unpriced_calls,
        })
        .collect();
    by_bot.sort_by(|a, b| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.usage.budgeted().cmp(&a.usage.budgeted()))
            .then_with(|| a.bot_name.cmp(&b.bot_name))
            .then_with(|| a.bot_id.cmp(&b.bot_id))
    });

    let mut by_origin: Vec<OriginUsageRow> = origin_map.into_values().collect();
    by_origin.sort_by(|a, b| {
        b.cost_micro_usd
            .cmp(&a.cost_micro_usd)
            .then_with(|| b.calls.cmp(&a.calls))
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
    });

    let by_member = if scope == UsageQueryScope::Space {
        build_member_usage_rows(
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            &compute_by_member,
            &member_period_map,
            now,
        )
    } else {
        Vec::new()
    };

    let unpriced = if scope == UsageQueryScope::Space {
        unpriced_space_models(state)
    } else {
        Vec::new()
    };

    UsageSummaryResult {
        scope,
        period,
        total_cost_micro_usd,
        model_cost_micro_usd,
        compute_cost_micro_usd: totals.compute_cost_micro_usd,
        compute_seconds: totals.compute_seconds,
        compute_sessions: totals.compute_sessions,
        compute_rate_micro_usd_per_hour: compute_policy.rate_micro_usd_per_hour,
        hosted_compute_paused: compute_policy.paused,
        compute_billed_in_credits: None,
        cache_savings_micro_usd: totals.cache_savings_micro_usd,
        deployment_cache_savings_micro_usd: totals.deployment_cache_savings_micro_usd,
        usage: totals.usage,
        run_count: totals.distinct_runs,
        call_count: totals.call_count,
        unpriced_calls: totals.unpriced_calls,
        space_provided_cost_micro_usd: totals
            .space_owned_cost_micro_usd
            .saturating_add(totals.deployment_cost_micro_usd),
        space_owned_cost_micro_usd: totals.space_owned_cost_micro_usd,
        deployment_cost_micro_usd: totals.deployment_cost_micro_usd,
        personal_cost_micro_usd: totals.personal_cost_micro_usd,
        daily: daily_map.into_values().collect(),
        by_model,
        by_bot,
        by_origin,
        by_computer,
        by_member,
        unpriced_space_models: unpriced,
        my_quota,
        deployment_credit,
    }
}

/// Aggregates ledger rows into a `UsageSummaryResult`.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn aggregate_usage_summary(
    scope: UsageQueryScope,
    period: UsagePeriod,
    kind: UsageKindFilter,
    caller_id: Id,
    rows: &[UsageRecordRow],
    compute_rows: &[ComputeUsageRecordRow],
    state: &State,
    hosted: &[crate::state::ProviderView],
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<AccountCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
) -> UsageSummaryResult {
    let mut total_cost_micro_usd = 0u64;
    let mut cache_savings_micro_usd = 0u64;
    let mut deployment_cache_savings_micro_usd = 0u64;
    let mut usage = Usage::default();
    let mut distinct_runs: HashSet<Id> = HashSet::new();
    let mut call_count = 0u64;
    let mut unpriced_calls = 0u64;
    let mut space_owned_cost_micro_usd = 0u64;
    let mut deployment_cost_micro_usd = 0u64;
    let mut personal_cost_micro_usd = 0u64;

    struct BotAggregate {
        name: String,
        deleted: bool,
        runs: HashSet<Id>,
        calls: u64,
        usage: Usage,
        cost_micro_usd: u64,
        deployment_cost_micro_usd: u64,
        unpriced_calls: u64,
    }

    let mut daily_map: BTreeMap<String, DailyUsagePoint> = BTreeMap::new();
    // The id keeps two Providers that share a name and Model apart, while the
    // snapshotted label and Model name keep each row faithful to the ledger
    // as it was written (including across a rename).
    let mut model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow> = HashMap::new();
    let mut bot_map: HashMap<Option<Id>, BotAggregate> = HashMap::new();
    let mut origin_map: HashMap<UsageCallKind, OriginUsageRow> = HashMap::new();
    let mut member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)> = HashMap::new();

    let model_rows: &[UsageRecordRow] = if kind.includes_model() { rows } else { &[] };
    for row in model_rows {
        if scope == UsageQueryScope::Space && row.provider_scope == ProviderScope::Personal {
            continue;
        }
        call_count = call_count.saturating_add(1);
        usage += row.usage;
        total_cost_micro_usd = total_cost_micro_usd.saturating_add(row.cost_micro_usd);
        cache_savings_micro_usd =
            cache_savings_micro_usd.saturating_add(row.cache_savings_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            unpriced_calls = unpriced_calls.saturating_add(1);
        }
        if let Some(run_id) = row.run_id {
            distinct_runs.insert(run_id);
        }
        match row.provider_scope {
            ProviderScope::Personal => {
                personal_cost_micro_usd =
                    personal_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Space => {
                space_owned_cost_micro_usd =
                    space_owned_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Deployment => {
                deployment_cost_micro_usd =
                    deployment_cost_micro_usd.saturating_add(row.cost_micro_usd);
                deployment_cache_savings_micro_usd =
                    deployment_cache_savings_micro_usd.saturating_add(row.cache_savings_micro_usd);
            }
        }

        let day = daily_map
            .entry(row.day_key.clone())
            .or_insert_with(|| DailyUsagePoint {
                day: row.day_key.clone(),
                cost_micro_usd: 0,
                personal_cost_micro_usd: 0,
                space_cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
                unpriced_calls: 0,
            });
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
        day.tokens = day.tokens.saturating_add(row.usage.budgeted());
        day.calls = day.calls.saturating_add(1);
        if row.pricing_status == PricingStatus::Unpriced {
            day.unpriced_calls = day.unpriced_calls.saturating_add(1);
        }
        match row.provider_scope {
            ProviderScope::Personal => {
                day.personal_cost_micro_usd = day
                    .personal_cost_micro_usd
                    .saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Space => {
                day.space_cost_micro_usd =
                    day.space_cost_micro_usd.saturating_add(row.cost_micro_usd);
            }
            ProviderScope::Deployment => {
                day.deployment_cost_micro_usd = day
                    .deployment_cost_micro_usd
                    .saturating_add(row.cost_micro_usd);
            }
        }

        // A snapshot written before labels were credential-free may carry a
        // URL with userinfo or query tokens; reports scrub it on read too.
        let provider_name = safe_provider_label(&row.provider_name);
        let model_entry = model_map
            .entry((
                row.provider_scope,
                row.provider_id,
                provider_name.clone(),
                row.model_name.clone(),
            ))
            .or_insert_with(|| ModelUsageRow {
                provider_scope: row.provider_scope,
                provider_id: visible_provider_id(row, caller_id, state, hosted),
                provider_name,
                model_name: row.model_name.clone(),
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                cache_savings_micro_usd: 0,
                unpriced_calls: 0,
            });
        model_entry.calls = model_entry.calls.saturating_add(1);
        model_entry.usage += row.usage;
        model_entry.cost_micro_usd = model_entry
            .cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        model_entry.cache_savings_micro_usd = model_entry
            .cache_savings_micro_usd
            .saturating_add(row.cache_savings_micro_usd);
        if row.pricing_status == PricingStatus::Unpriced {
            model_entry.unpriced_calls = model_entry.unpriced_calls.saturating_add(1);
        }

        // In Space-wide views, never disclose the name or ID of another
        // Member's Bot that the calling Admin cannot see (`OwnerOnly` or
        // `Named` without the caller); fold those calls into one anonymous
        // aggregate bucket so totals stay exact without leaking Bot names.
        let (bot_key, fallback_label, is_deleted) = match row.bot_id {
            Some(bot_id) => match state.bots.get(&bot_id) {
                Some(bot) => {
                    if scope == UsageQueryScope::Space && !bot.access.allows(bot.owner, caller_id) {
                        (None, "Private Bots".to_owned(), false)
                    } else {
                        (Some(bot_id), bot.name.clone(), false)
                    }
                }
                None => {
                    if scope == UsageQueryScope::Space && row.acting_user_id != caller_id {
                        (None, "Private Bots".to_owned(), false)
                    } else {
                        (
                            Some(bot_id),
                            row.bot_name
                                .clone()
                                .unwrap_or_else(|| "Deleted Bot".to_owned()),
                            true,
                        )
                    }
                }
            },
            None => (None, "Unknown".to_owned(), true),
        };
        let bot_entry = bot_map.entry(bot_key).or_insert_with(|| BotAggregate {
            name: fallback_label,
            deleted: is_deleted,
            runs: HashSet::new(),
            calls: 0,
            usage: Usage::default(),
            cost_micro_usd: 0,
            deployment_cost_micro_usd: 0,
            unpriced_calls: 0,
        });
        if let Some(run_id) = row.run_id {
            bot_entry.runs.insert(run_id);
        }
        bot_entry.calls = bot_entry.calls.saturating_add(1);
        bot_entry.usage += row.usage;
        bot_entry.cost_micro_usd = bot_entry.cost_micro_usd.saturating_add(row.cost_micro_usd);
        if row.provider_scope == ProviderScope::Deployment {
            bot_entry.deployment_cost_micro_usd = bot_entry
                .deployment_cost_micro_usd
                .saturating_add(row.cost_micro_usd);
        }
        if row.pricing_status == PricingStatus::Unpriced {
            bot_entry.unpriced_calls = bot_entry.unpriced_calls.saturating_add(1);
        }

        let origin_entry = origin_map
            .entry(row.call_kind)
            .or_insert_with(|| OriginUsageRow {
                kind: row.call_kind,
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                unpriced_calls: 0,
            });
        origin_entry.calls = origin_entry.calls.saturating_add(1);
        origin_entry.usage += row.usage;
        origin_entry.cost_micro_usd = origin_entry
            .cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        if row.provider_scope == ProviderScope::Deployment {
            origin_entry.deployment_cost_micro_usd = origin_entry
                .deployment_cost_micro_usd
                .saturating_add(row.cost_micro_usd);
        }
        if row.pricing_status == PricingStatus::Unpriced {
            origin_entry.unpriced_calls = origin_entry.unpriced_calls.saturating_add(1);
        }

        if scope == UsageQueryScope::Space {
            let member = member_period_map
                .entry(row.acting_user_id)
                .or_insert_with(|| (0, 0, 0, Usage::default(), 0, 0));
            member.0 = member.0.saturating_add(row.cost_micro_usd);
            match row.provider_scope {
                ProviderScope::Space => member.1 = member.1.saturating_add(row.cost_micro_usd),
                ProviderScope::Deployment => member.2 = member.2.saturating_add(row.cost_micro_usd),
                ProviderScope::Personal => {}
            }
            member.3 += row.usage;
            member.4 = member.4.saturating_add(1);
            if row.pricing_status == PricingStatus::Unpriced {
                member.5 = member.5.saturating_add(1);
            }
        }
    }

    // Hosted Compute counts either as its own family (`Compute`) or together
    // with Models (`All`). The Model-only view keeps every compute field zero.
    let compute_rows: &[ComputeUsageRecordRow] = if kind.includes_compute() {
        compute_rows
    } else {
        &[]
    };
    let mut compute_cost_micro_usd = 0u64;
    let mut compute_seconds = 0u64;
    let mut compute_session_ids: HashSet<&str> = HashSet::new();
    let mut compute_by_member: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut compute_member_sessions: HashMap<Id, HashSet<&str>> = HashMap::new();
    struct ComputerAggregate {
        name: String,
        snapshot_created_at: i64,
        owner_user_id: Id,
        is_default: bool,
        sessions: HashSet<String>,
        seconds: u64,
        cost_micro_usd: u64,
    }
    let mut computer_map: HashMap<Id, ComputerAggregate> = HashMap::new();
    for row in compute_rows {
        compute_cost_micro_usd = compute_cost_micro_usd.saturating_add(row.cost_micro_usd);
        compute_seconds = compute_seconds.saturating_add(row.duration_seconds);
        compute_session_ids.insert(row.session_id.as_str());
        let member = compute_by_member.entry(row.owner_user_id).or_default();
        member.cost_micro_usd = member.cost_micro_usd.saturating_add(row.cost_micro_usd);
        member.seconds = member.seconds.saturating_add(row.duration_seconds);
        compute_member_sessions
            .entry(row.owner_user_id)
            .or_default()
            .insert(row.session_id.as_str());

        let day = daily_map
            .entry(row.day_key.clone())
            .or_insert_with(|| DailyUsagePoint {
                day: row.day_key.clone(),
                cost_micro_usd: 0,
                personal_cost_micro_usd: 0,
                space_cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                compute_cost_micro_usd: 0,
                compute_seconds: 0,
                tokens: 0,
                calls: 0,
                unpriced_calls: 0,
            });
        day.cost_micro_usd = day.cost_micro_usd.saturating_add(row.cost_micro_usd);
        day.compute_cost_micro_usd = day
            .compute_cost_micro_usd
            .saturating_add(row.cost_micro_usd);
        day.compute_seconds = day.compute_seconds.saturating_add(row.duration_seconds);

        let computer = computer_map
            .entry(row.computer_id)
            .or_insert_with(|| ComputerAggregate {
                name: row.computer_name.clone(),
                snapshot_created_at: row.created_at,
                owner_user_id: row.owner_user_id,
                is_default: row.is_default,
                sessions: HashSet::new(),
                seconds: 0,
                cost_micro_usd: 0,
            });
        if row.created_at >= computer.snapshot_created_at {
            computer.name.clone_from(&row.computer_name);
            computer.owner_user_id = row.owner_user_id;
            computer.snapshot_created_at = row.created_at;
        }
        computer.is_default = computer.is_default || row.is_default;
        computer.sessions.insert(row.session_id.clone());
        computer.seconds = computer.seconds.saturating_add(row.duration_seconds);
        computer.cost_micro_usd = computer.cost_micro_usd.saturating_add(row.cost_micro_usd);
    }
    for (user, sessions) in compute_member_sessions {
        if let Some(totals) = compute_by_member.get_mut(&user) {
            totals.sessions = sessions.len() as u64;
        }
    }
    let totals = UsageSummaryTotals {
        model_cost_micro_usd: total_cost_micro_usd,
        cache_savings_micro_usd,
        deployment_cache_savings_micro_usd,
        usage,
        distinct_runs: distinct_runs.len() as u64,
        call_count,
        unpriced_calls,
        space_owned_cost_micro_usd,
        deployment_cost_micro_usd,
        personal_cost_micro_usd,
        compute_cost_micro_usd,
        compute_seconds,
        compute_sessions: compute_session_ids.len() as u64,
    };
    let bot_map = bot_map
        .into_iter()
        .map(|(bot_id, agg)| {
            (
                bot_id,
                BotAccumulator {
                    name: agg.name,
                    deleted: agg.deleted,
                    runs: agg.runs.len() as u64,
                    calls: agg.calls,
                    usage: agg.usage,
                    cost_micro_usd: agg.cost_micro_usd,
                    deployment_cost_micro_usd: agg.deployment_cost_micro_usd,
                    unpriced_calls: agg.unpriced_calls,
                },
            )
        })
        .collect();
    let computer_map = computer_map
        .into_iter()
        .map(|(computer_id, agg)| {
            (
                computer_id,
                ComputerAccumulator {
                    name: agg.name,
                    owner_user_id: agg.owner_user_id,
                    is_default: agg.is_default,
                    sessions: agg.sessions.len() as u64,
                    seconds: agg.seconds,
                    cost_micro_usd: agg.cost_micro_usd,
                },
            )
        })
        .collect();
    finish_usage_summary(
        UsageSummaryContext {
            scope,
            period,
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            my_quota,
            deployment_credit,
            compute_policy,
            now,
        },
        UsageSummaryMaps {
            totals,
            daily_map,
            model_map,
            bot_map,
            origin_map,
            member_period_map,
            compute_by_member,
            computer_map,
        },
    )
}

/// Aggregates SQL-pushed `usage_summary` groups into a `UsageSummaryResult`.
///
/// The SQL layer has summed every dimension; this function only cleans and
/// merges Provider labels, folds private Bots through live Hot visibility, and
/// finishes the Member, Computer, and ordering rules.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn aggregate_usage_summary_from_sql(
    scope: UsageQueryScope,
    period: UsagePeriod,
    kind: UsageKindFilter,
    caller_id: Id,
    aggregates: &UsageSummaryAggregates,
    state: &State,
    hosted: &[crate::state::ProviderView],
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    my_quota: Option<MemberQuotaStatus>,
    deployment_credit: Option<AccountCreditSummary>,
    compute_policy: ComputePolicy,
    now: Timestamp,
) -> UsageSummaryResult {
    let model = if kind.includes_model() {
        aggregates.model.as_ref()
    } else {
        None
    };
    let compute = if kind.includes_compute() {
        aggregates.compute.as_ref()
    } else {
        None
    };

    let mut daily_map: BTreeMap<String, DailyUsagePoint> = BTreeMap::new();
    let mut model_map: HashMap<(ProviderScope, Id, String, String), ModelUsageRow> = HashMap::new();
    let mut bot_map: HashMap<Option<Id>, BotAccumulator> = HashMap::new();
    let mut origin_map: HashMap<UsageCallKind, OriginUsageRow> = HashMap::new();
    let mut member_period_map: HashMap<Id, (u64, u64, u64, Usage, u64, u64)> = HashMap::new();
    let mut compute_by_member: HashMap<Id, MemberComputeTotals> = HashMap::new();
    let mut computer_map: HashMap<Id, ComputerAccumulator> = HashMap::new();
    let mut totals = UsageSummaryTotals {
        model_cost_micro_usd: 0,
        cache_savings_micro_usd: 0,
        deployment_cache_savings_micro_usd: 0,
        usage: Usage::default(),
        distinct_runs: 0,
        call_count: 0,
        unpriced_calls: 0,
        space_owned_cost_micro_usd: 0,
        deployment_cost_micro_usd: 0,
        personal_cost_micro_usd: 0,
        compute_cost_micro_usd: 0,
        compute_seconds: 0,
        compute_sessions: 0,
    };

    if let Some(model) = model {
        totals.model_cost_micro_usd = model.cost_micro_usd;
        totals.cache_savings_micro_usd = model.cache_savings_micro_usd;
        totals.deployment_cache_savings_micro_usd = model.deployment_cache_savings_micro_usd;
        totals.usage = model.usage;
        totals.distinct_runs = model.runs;
        totals.call_count = model.calls;
        totals.unpriced_calls = model.unpriced_calls;
        totals.personal_cost_micro_usd = model.personal_cost_micro_usd;
        totals.space_owned_cost_micro_usd = model.space_cost_micro_usd;
        totals.deployment_cost_micro_usd = model.deployment_cost_micro_usd;

        for point in &model.daily {
            daily_map.insert(
                point.day.clone(),
                DailyUsagePoint {
                    day: point.day.clone(),
                    cost_micro_usd: point.cost_micro_usd,
                    personal_cost_micro_usd: point.personal_cost_micro_usd,
                    space_cost_micro_usd: point.space_cost_micro_usd,
                    deployment_cost_micro_usd: point.deployment_cost_micro_usd,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: point.tokens,
                    calls: point.calls,
                    unpriced_calls: point.unpriced_calls,
                },
            );
        }

        for group in &model.by_origin {
            origin_map.insert(
                group.call_kind,
                OriginUsageRow {
                    kind: group.call_kind,
                    calls: group.calls,
                    usage: group.usage,
                    cost_micro_usd: group.cost_micro_usd,
                    deployment_cost_micro_usd: group.deployment_cost_micro_usd,
                    unpriced_calls: group.unpriced_calls,
                },
            );
        }

        for group in &model.by_model {
            let provider_name = safe_provider_label(&group.provider_name);
            let model_entry = model_map
                .entry((
                    group.provider_scope,
                    group.provider_id,
                    provider_name.clone(),
                    group.model_name.clone(),
                ))
                .or_insert_with(|| ModelUsageRow {
                    provider_scope: group.provider_scope,
                    provider_id: visible_provider_id_for(
                        group.provider_scope,
                        group.provider_id,
                        caller_id,
                        state,
                        hosted,
                    ),
                    provider_name,
                    model_name: group.model_name.clone(),
                    calls: 0,
                    usage: Usage::default(),
                    cost_micro_usd: 0,
                    cache_savings_micro_usd: 0,
                    unpriced_calls: 0,
                });
            model_entry.calls = model_entry.calls.saturating_add(group.calls);
            model_entry.usage += group.usage;
            model_entry.cost_micro_usd = model_entry
                .cost_micro_usd
                .saturating_add(group.cost_micro_usd);
            model_entry.cache_savings_micro_usd = model_entry
                .cache_savings_micro_usd
                .saturating_add(group.cache_savings_micro_usd);
            model_entry.unpriced_calls = model_entry
                .unpriced_calls
                .saturating_add(group.unpriced_calls);
        }

        for group in &model.by_bot {
            let (bot_key, fallback_label, is_deleted) = match group.bot_id {
                Some(bot_id) => match state.bots.get(&bot_id) {
                    Some(bot) => {
                        if scope == UsageQueryScope::Space
                            && !bot.access.allows(bot.owner, caller_id)
                        {
                            (None, "Private Bots".to_owned(), false)
                        } else {
                            (Some(bot_id), bot.name.clone(), false)
                        }
                    }
                    None => {
                        if scope == UsageQueryScope::Space && group.acting_user_id != caller_id {
                            (None, "Private Bots".to_owned(), false)
                        } else {
                            (
                                Some(bot_id),
                                group
                                    .bot_name
                                    .clone()
                                    .unwrap_or_else(|| "Deleted Bot".to_owned()),
                                true,
                            )
                        }
                    }
                },
                None => (None, "Unknown".to_owned(), true),
            };
            let bot_entry = bot_map.entry(bot_key).or_insert_with(|| BotAccumulator {
                name: fallback_label,
                deleted: is_deleted,
                runs: 0,
                calls: 0,
                usage: Usage::default(),
                cost_micro_usd: 0,
                deployment_cost_micro_usd: 0,
                unpriced_calls: 0,
            });
            bot_entry.runs = bot_entry.runs.saturating_add(group.runs);
            bot_entry.calls = bot_entry.calls.saturating_add(group.calls);
            bot_entry.usage += group.usage;
            bot_entry.cost_micro_usd = bot_entry
                .cost_micro_usd
                .saturating_add(group.cost_micro_usd);
            bot_entry.deployment_cost_micro_usd = bot_entry
                .deployment_cost_micro_usd
                .saturating_add(group.deployment_cost_micro_usd);
            bot_entry.unpriced_calls = bot_entry
                .unpriced_calls
                .saturating_add(group.unpriced_calls);
        }

        if scope == UsageQueryScope::Space {
            for group in &model.by_member {
                member_period_map.insert(
                    group.acting_user_id,
                    (
                        group.cost_micro_usd,
                        group.space_cost_micro_usd,
                        group.deployment_cost_micro_usd,
                        group.usage,
                        group.calls,
                        group.unpriced_calls,
                    ),
                );
            }
        }
    }

    if let Some(compute) = compute {
        totals.compute_cost_micro_usd = compute.cost_micro_usd;
        totals.compute_seconds = compute.seconds;
        totals.compute_sessions = compute.sessions;
        compute_by_member = compute.by_member.clone();
        for point in &compute.daily {
            let day = daily_map
                .entry(point.day.clone())
                .or_insert_with(|| DailyUsagePoint {
                    day: point.day.clone(),
                    cost_micro_usd: 0,
                    personal_cost_micro_usd: 0,
                    space_cost_micro_usd: 0,
                    deployment_cost_micro_usd: 0,
                    compute_cost_micro_usd: 0,
                    compute_seconds: 0,
                    tokens: 0,
                    calls: 0,
                    unpriced_calls: 0,
                });
            day.cost_micro_usd = day.cost_micro_usd.saturating_add(point.cost_micro_usd);
            day.compute_cost_micro_usd = day
                .compute_cost_micro_usd
                .saturating_add(point.cost_micro_usd);
            day.compute_seconds = day.compute_seconds.saturating_add(point.seconds);
        }
        for computer in &compute.by_computer {
            computer_map.insert(
                computer.computer_id,
                ComputerAccumulator {
                    name: computer.computer_name.clone(),
                    owner_user_id: computer.owner_user_id,
                    is_default: computer.is_default,
                    sessions: computer.sessions,
                    seconds: computer.seconds,
                    cost_micro_usd: computer.cost_micro_usd,
                },
            );
        }
    }

    finish_usage_summary(
        UsageSummaryContext {
            scope,
            period,
            state,
            policy,
            member_overrides,
            month_spend_by_member,
            my_quota,
            deployment_credit,
            compute_policy,
            now,
        },
        UsageSummaryMaps {
            totals,
            daily_map,
            model_map,
            bot_map,
            origin_map,
            member_period_map,
            compute_by_member,
            computer_map,
        },
    )
}

/// Builds Space Member usage + quota rows for both `usage_summary(space)` and `space_quota_get`.
#[must_use]
pub fn build_member_usage_rows(
    state: &State,
    policy: &StoredQuotaPolicy,
    member_overrides: &[StoredMemberQuota],
    month_spend_by_member: &HashMap<Id, u64>,
    compute_by_member: &HashMap<Id, MemberComputeTotals>,
    period_by_member: &HashMap<Id, (u64, u64, u64, Usage, u64, u64)>,
    now: Timestamp,
) -> Vec<MemberUsageRow> {
    let overrides: HashMap<Id, &StoredMemberQuota> = member_overrides
        .iter()
        .map(|row| (row.user_id, row))
        .collect();
    let mut rows = Vec::new();
    for user in state.users.values() {
        let month_spent = month_spend_by_member.get(&user.id).copied().unwrap_or(0);
        let (period_spent, space_cost, dep_cost, member_usage, calls, unpriced_calls) =
            period_by_member
                .get(&user.id)
                .copied()
                .unwrap_or((0, 0, 0, Usage::default(), 0, 0));
        let compute = compute_by_member.get(&user.id).copied().unwrap_or_default();
        let status =
            resolve_member_quota_status(now, policy, overrides.get(&user.id).copied(), month_spent);
        rows.push(MemberUsageRow {
            user_id: user.id,
            display_name: user.display_name.clone(),
            role: user.role,
            former: None,
            month_spent_micro_usd: month_spent,
            period_spent_micro_usd: period_spent.saturating_add(compute.cost_micro_usd),
            space_cost_micro_usd: space_cost,
            deployment_cost_micro_usd: dep_cost,
            compute_cost_micro_usd: compute.cost_micro_usd,
            compute_seconds: compute.seconds,
            compute_sessions: compute.sessions,
            usage: member_usage,
            calls,
            unpriced_calls,
            mode: status.mode,
            effective_limit_micro_usd: status.limit_micro_usd,
            exhausted: status.exhausted,
        });
    }
    // Also surface former members who had spend in the selected period so totals reconcile.
    let mut former_members: Vec<Id> = period_by_member.keys().copied().collect();
    for uid in compute_by_member.keys() {
        if !period_by_member.contains_key(uid) {
            former_members.push(*uid);
        }
    }
    for uid in former_members {
        if state.users.contains_key(&uid) {
            continue;
        }
        let month_spent = month_spend_by_member.get(&uid).copied().unwrap_or(0);
        let (period_spent, space_cost, dep_cost, member_usage, calls, unpriced_calls) =
            period_by_member
                .get(&uid)
                .copied()
                .unwrap_or((0, 0, 0, Usage::default(), 0, 0));
        let compute = compute_by_member.get(&uid).copied().unwrap_or_default();
        rows.push(MemberUsageRow {
            user_id: uid,
            display_name: "Former member".to_owned(),
            role: Role::Member,
            former: Some(true),
            month_spent_micro_usd: month_spent,
            period_spent_micro_usd: period_spent.saturating_add(compute.cost_micro_usd),
            space_cost_micro_usd: space_cost,
            deployment_cost_micro_usd: dep_cost,
            compute_cost_micro_usd: compute.cost_micro_usd,
            compute_seconds: compute.seconds,
            compute_sessions: compute.sessions,
            usage: member_usage,
            calls,
            unpriced_calls,
            mode: MemberQuotaMode::Default,
            effective_limit_micro_usd: None,
            exhausted: false,
        });
    }
    rows.sort_by(|a, b| {
        b.month_spent_micro_usd
            .cmp(&a.month_spent_micro_usd)
            .then_with(|| a.display_name.cmp(&b.display_name))
            .then_with(|| a.user_id.cmp(&b.user_id))
    });
    rows
}
