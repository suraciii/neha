//! The `neha usage` and `neha quota` command families.

use std::collections::HashMap;

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{
    CommandCall, MemberQuotaMode, MemberUsageRow, QuotaStatusResult, SpaceQuotaDefaultSet,
    SpaceQuotaGetResult, SpaceQuotaMemberSet, UsagePeriod, UsageQueryScope, UsageSummaryRequest,
    UsageSummaryResult,
};
use neha::usage::{
    ProviderScope, UsageKindFilter, format_credits_remaining_with_unit, format_credits_with_unit,
    format_micro_usd, parse_usd_to_micro_usd,
};
use neha_record::billing::safe_provider_label;

use super::{compute_credits_usage_text, compute_usage_text, escape_text, format_duration};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum UsageCommand {
    /// Show your own usage, cost, cache savings, and monthly Space quota status.
    Me {
        /// Time window: today, 7d, month, 30d, or all.
        #[arg(long, default_value = "month", value_parser = parse_period)]
        period: UsagePeriod,
        /// Which usage families to report: all, model, or compute.
        #[arg(long, value_enum, default_value_t = UsageKind::All)]
        kind: UsageKind,
        /// Narrow to one Bot by id or exact name.
        #[arg(long)]
        bot: Option<String>,
        /// Print raw JSON instead of tables.
        #[arg(long)]
        json: bool,
    },
    /// Show Space-provided usage, Deployment credits, and per-Member spend (Admins only).
    Space {
        /// Time window: today, 7d, month, 30d, or all.
        #[arg(long, default_value = "month", value_parser = parse_period)]
        period: UsagePeriod,
        /// Which usage families to report: all, model, or compute.
        #[arg(long, value_enum, default_value_t = UsageKind::All)]
        kind: UsageKind,
        /// Print raw JSON instead of tables.
        #[arg(long)]
        json: bool,
    },
}

/// Which usage family a report shows.
///
/// The Space owns the filter itself; this mirror only lets the command line
/// name it and decide which tables to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum UsageKind {
    /// Model and Hosted Compute usage together.
    #[default]
    All,
    /// Model usage only.
    Model,
    /// Hosted Compute usage only.
    Compute,
}

impl UsageKind {
    /// The request filter this display choice sends.
    pub(super) fn filter(self) -> UsageKindFilter {
        match self {
            Self::All => UsageKindFilter::All,
            Self::Model => UsageKindFilter::Model,
            Self::Compute => UsageKindFilter::Compute,
        }
    }

    /// The query value the Deployment usage API accepts for this family.
    pub(super) fn as_query(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Model => "model",
            Self::Compute => "compute",
        }
    }
}

#[derive(Subcommand)]
pub(super) enum QuotaCommand {
    /// Show the Space's monthly Member quota policy (Admins) or your own status (Members).
    Show {
        /// Print raw JSON instead of tables.
        #[arg(long)]
        json: bool,
    },
    /// Configure the Space's default monthly Member spending limit (Owner only).
    Default {
        #[command(subcommand)]
        action: QuotaDefaultAction,
    },
    /// Configure one Member's monthly spending limit override.
    Member {
        #[command(subcommand)]
        action: QuotaMemberAction,
    },
}

#[derive(Subcommand)]
pub(super) enum QuotaDefaultAction {
    /// Set the Space default monthly Member limit in USD.
    Set {
        /// Monthly limit in USD (e.g. 20 or 50.00; 0 blocks Space Models by default).
        #[arg(long, value_name = "USD")]
        limit: String,
    },
    /// Clear the Space default monthly Member limit (unlimited by default).
    Clear,
}

#[derive(Subcommand)]
pub(super) enum QuotaMemberAction {
    /// Set or clear one User's monthly spending limit override.
    Set {
        /// User identifier or exact display name.
        user: String,
        /// Explicit monthly limit in USD (e.g. 50 or 0).
        #[arg(long, value_name = "USD", conflicts_with_all = ["unlimited", "default"])]
        limit: Option<String>,
        /// Exempt this User from monthly Space spending limits.
        #[arg(long, conflicts_with_all = ["limit", "default"])]
        unlimited: bool,
        /// Remove the override so this User inherits the Space default limit.
        #[arg(long, conflicts_with_all = ["limit", "unlimited"])]
        default: bool,
    },
}

pub(super) fn parse_period(value: &str) -> Result<UsagePeriod> {
    match value {
        "today" => Ok(UsagePeriod::Today),
        "7d" | "days_7" => Ok(UsagePeriod::Days7),
        "month" => Ok(UsagePeriod::Month),
        "30d" | "days_30" => Ok(UsagePeriod::Days30),
        "all" => Ok(UsagePeriod::All),
        other => bail!("unknown period {other:?}; use today, 7d, month, 30d, or all"),
    }
}

pub(super) async fn usage(command: UsageCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        UsageCommand::Me {
            period,
            kind,
            bot,
            json,
        } => {
            let bot_id = match bot.as_deref() {
                Some(reference) => Some(resolve_bot(&credential, reference).await?),
                None => None,
            };
            let summary: UsageSummaryResult = client::command_typed(
                &credential,
                CommandCall::UsageSummary(UsageSummaryRequest {
                    scope: UsageQueryScope::Me,
                    period,
                    kind: kind.filter(),
                    bot: bot_id,
                }),
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&summary)?)?
                );
                return Ok(());
            }
            print!("{}", usage_summary_text(&summary, false, kind));
        }
        UsageCommand::Space { period, kind, json } => {
            let summary: UsageSummaryResult = client::command_typed(
                &credential,
                CommandCall::UsageSummary(UsageSummaryRequest {
                    scope: UsageQueryScope::Space,
                    period,
                    kind: kind.filter(),
                    bot: None,
                }),
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::to_value(&summary)?)?
                );
                return Ok(());
            }
            print!("{}", usage_summary_text(&summary, true, kind));
        }
    }
    Ok(())
}

pub(super) async fn quota(command: QuotaCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        QuotaCommand::Show { json } => {
            match client::command_typed::<SpaceQuotaGetResult>(
                &credential,
                CommandCall::SpaceQuotaGet,
            )
            .await
            {
                Ok(view) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::to_value(&view)?)?
                        );
                        return Ok(());
                    }
                    print_space_quota(&view);
                }
                Err(_) => {
                    let view: QuotaStatusResult =
                        client::command_typed(&credential, CommandCall::QuotaStatus).await?;
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::to_value(&view)?)?
                        );
                        return Ok(());
                    }
                    print_member_quota_status(&view);
                }
            }
        }
        QuotaCommand::Default { action } => {
            let monthly_limit_micro_usd = match action {
                QuotaDefaultAction::Set { limit } => Some(
                    parse_usd_to_micro_usd(&limit)
                        .map_err(|e| anyhow::anyhow!("invalid --limit: {e}"))?,
                ),
                QuotaDefaultAction::Clear => None,
            };
            let view: SpaceQuotaGetResult = client::command_typed(
                &credential,
                CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
                    monthly_limit_micro_usd,
                }),
            )
            .await?;
            match view.default_monthly_limit_micro_usd {
                Some(limit) => println!(
                    "Space default monthly Member limit set to {} ({}).",
                    format_micro_usd(limit),
                    view.month_key
                ),
                None => println!("Space default monthly Member limit cleared (unlimited)."),
            }
        }
        QuotaCommand::Member {
            action:
                QuotaMemberAction::Set {
                    user,
                    limit,
                    unlimited,
                    default,
                },
        } => {
            let (mode, monthly_limit_micro_usd) = if default {
                (MemberQuotaMode::Default, None)
            } else if unlimited {
                (MemberQuotaMode::Unlimited, None)
            } else if let Some(raw_limit) = limit {
                let micro = parse_usd_to_micro_usd(&raw_limit)
                    .map_err(|e| anyhow::anyhow!("invalid --limit: {e}"))?;
                (MemberQuotaMode::Custom, Some(micro))
            } else {
                bail!("pass one of --limit <USD>, --unlimited, or --default");
            };
            let user_id = resolve_user(&credential, &user).await?;
            let view: SpaceQuotaGetResult = client::command_typed(
                &credential,
                CommandCall::SpaceQuotaMemberSet(SpaceQuotaMemberSet {
                    user: user_id,
                    mode,
                    monthly_limit_micro_usd,
                }),
            )
            .await?;
            if let Some(member) = view.members.iter().find(|m| m.user_id == user_id) {
                let effective = member
                    .effective_limit_micro_usd
                    .map(format_micro_usd)
                    .unwrap_or_else(|| "unlimited".to_owned());
                println!(
                    "Updated {} ({}): {:?}, effective monthly limit {}.",
                    escape_text(&member.display_name),
                    member.user_id,
                    member.mode,
                    effective
                );
            } else {
                println!("Updated quota for User {user_id}.");
            }
        }
    }
    Ok(())
}

async fn resolve_bot(credential: &Credential, reference: &str) -> Result<Id> {
    if let Ok(id) = reference.parse::<Id>() {
        return Ok(id);
    }
    let bots: Vec<neha_space::commands::responses::BotListEntry> =
        client::command_typed(credential, CommandCall::BotList).await?;
    let matching: Vec<_> = bots
        .iter()
        .filter(|bot| bot.bot.name == reference)
        .collect();
    match matching.as_slice() {
        [bot] => Ok(bot.bot.id),
        [] => bail!("no Bot is named {reference:?}"),
        _ => bail!("Bot name {reference:?} is ambiguous; pass its Bot id"),
    }
}

async fn resolve_user(credential: &Credential, reference: &str) -> Result<Id> {
    if let Ok(id) = reference.parse::<Id>() {
        return Ok(id);
    }
    let users: Vec<neha_record::state::UserView> =
        client::command_typed(credential, CommandCall::UserList).await?;
    let matching: Vec<_> = users
        .iter()
        .filter(|user| user.display_name == reference)
        .collect();
    match matching.as_slice() {
        [user] => Ok(user.id),
        [] => bail!("no User is named {reference:?}"),
        _ => {
            let names = matching
                .iter()
                .map(|u| format!("{} ({})", u.display_name, u.id))
                .collect::<Vec<_>>()
                .join(", ");
            bail!("User name {reference:?} is ambiguous; pass a User id: {names}")
        }
    }
}

fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// Renders one usage report for a terminal.
///
/// `kind` decides which families reach the page: a Model report leaves out
/// every Hosted Compute figure, a Compute report leaves out every Model
/// figure, and All shows both with their split under the total.
fn usage_summary_text(summary: &UsageSummaryResult, space_scope: bool, kind: UsageKind) -> String {
    let show_models = kind != UsageKind::Compute;
    let show_compute = kind != UsageKind::Model;
    let has_compute = summary.compute_seconds > 0
        || summary.compute_sessions > 0
        || summary.compute_cost_micro_usd > 0;
    let free_compute = summary.compute_rate_micro_usd_per_hour == 0;
    // A free Compute period needs only the Hosted Compute line. An unpriced
    // Model call is not free and must still qualify the monetary total.
    let runtime_only = summary.total_cost_micro_usd == 0
        && show_compute
        && free_compute
        && summary.compute_seconds > 0
        && summary.call_count == 0;
    let uses_credits = summary
        .compute_billed_in_credits
        .unwrap_or_else(|| summary.deployment_credit.is_some());
    let has_deployment = summary.deployment_cost_micro_usd > 0
        || summary
            .by_model
            .iter()
            .any(|row| row.provider_scope == ProviderScope::Deployment);
    let deployment_only_models = has_deployment
        && summary.space_owned_cost_micro_usd == 0
        && summary.personal_cost_micro_usd == 0
        && summary
            .by_model
            .iter()
            .all(|row| row.provider_scope == ProviderScope::Deployment);
    let mut out = format!(
        "{} Usage ({:?})\n",
        if space_scope { "Space" } else { "Personal" },
        summary.period
    );
    if !runtime_only {
        if uses_credits || has_deployment {
            let hosted_models = if show_models {
                summary.deployment_cost_micro_usd
            } else {
                0
            };
            let hosted_compute = if show_compute && uses_credits {
                summary.compute_cost_micro_usd
            } else {
                0
            };
            let byok_compute = if show_compute && !uses_credits {
                summary.compute_cost_micro_usd
            } else {
                0
            };
            let hosted_total = hosted_models.saturating_add(hosted_compute);
            let byok_models = if show_models {
                if space_scope {
                    summary.space_owned_cost_micro_usd
                } else {
                    summary
                        .space_owned_cost_micro_usd
                        .saturating_add(summary.personal_cost_micro_usd)
                }
            } else {
                0
            };
            let byok_total = byok_models.saturating_add(byok_compute);
            let byok_calls = summary
                .by_model
                .iter()
                .filter(|row| row.provider_scope != ProviderScope::Deployment)
                .fold((0u64, 0u64), |(c, u), row| {
                    (
                        c.saturating_add(row.calls),
                        u.saturating_add(row.unpriced_calls),
                    )
                });
            if hosted_total > 0
                || (uses_credits && byok_total == 0 && byok_calls.0 == 0)
                || deployment_only_models
            {
                out.push_str(&format!(
                    "  Hosted Credits: {}\n",
                    format_credits_with_unit(hosted_total)
                ));
                if show_models && show_compute && has_compute && uses_credits {
                    out.push_str(&format!(
                        "    Models {} · Computers {}\n",
                        format_credits_with_unit(hosted_models),
                        if free_compute && hosted_compute == 0 {
                            format_duration(summary.compute_seconds)
                        } else {
                            format_credits_with_unit(hosted_compute)
                        }
                    ));
                }
            }
            if byok_total > 0 || byok_calls.0 > 0 {
                let byok_text = if byok_calls.0 > 0 {
                    covered(byok_total, byok_calls)
                } else {
                    format_micro_usd(byok_total)
                };
                out.push_str(&format!("  BYOK estimate: {byok_text}\n"));
            }
        } else {
            let total = if show_models {
                covered(
                    summary.total_cost_micro_usd,
                    (summary.call_count, summary.unpriced_calls),
                )
            } else {
                format_micro_usd(summary.total_cost_micro_usd)
            };
            out.push_str(&format!("  Total cost:    {total}\n"));
            // The split only earns its line once Hosted Compute contributes; a
            // Models-only report would otherwise repeat the total.
            if show_models && show_compute && has_compute {
                out.push_str(&format!(
                    "    Models {} · Computers {}\n",
                    covered(
                        summary.model_cost_micro_usd,
                        (summary.call_count, summary.unpriced_calls)
                    ),
                    compute_amount(
                        summary.compute_cost_micro_usd,
                        summary.compute_seconds,
                        free_compute
                    )
                ));
            }
        }
    }
    if show_models && !runtime_only {
        let deployment = scope_coverage(summary, ProviderScope::Deployment);
        let space = scope_coverage(summary, ProviderScope::Space);
        if space_scope {
            out.push_str(&format!(
                "    Deployment: {}  Space Providers: {}\n",
                if uses_credits || has_deployment {
                    format_credits_with_unit(summary.deployment_cost_micro_usd)
                } else {
                    covered(summary.deployment_cost_micro_usd, deployment)
                },
                covered(summary.space_owned_cost_micro_usd, space),
            ));
        } else if uses_credits || has_deployment {
            let personal = scope_coverage(summary, ProviderScope::Personal);
            if summary.deployment_cost_micro_usd > 0 || deployment.0 > 0 {
                out.push_str(&format!(
                    "    Hosted Models:  {}\n",
                    format_credits_with_unit(summary.deployment_cost_micro_usd)
                ));
            }
            if summary.space_owned_cost_micro_usd > 0 || space.0 > 0 {
                out.push_str(&format!(
                    "    Space Models:   {}\n",
                    covered(summary.space_owned_cost_micro_usd, space)
                ));
            }
            if summary.personal_cost_micro_usd > 0 || personal.0 > 0 {
                out.push_str(&format!(
                    "    Personal:       {}\n",
                    covered(summary.personal_cost_micro_usd, personal)
                ));
            }
        } else {
            let personal = scope_coverage(summary, ProviderScope::Personal);
            let provided = (
                summary.call_count.saturating_sub(personal.0),
                summary.unpriced_calls.saturating_sub(personal.1),
            );
            out.push_str(&format!(
                "    Space-provided: {}  (Deployment: {}, Space: {})\n",
                covered(summary.space_provided_cost_micro_usd, provided),
                covered(summary.deployment_cost_micro_usd, deployment),
                covered(summary.space_owned_cost_micro_usd, space),
            ));
            out.push_str(&format!(
                "    Personal:       {}\n",
                covered(summary.personal_cost_micro_usd, personal)
            ));
        }
        if uses_credits {
            let byok_savings = summary
                .cache_savings_micro_usd
                .saturating_sub(summary.deployment_cache_savings_micro_usd);
            let savings_text = format_mixed_amount(
                summary.deployment_cache_savings_micro_usd,
                byok_savings,
                0,
                0,
            );
            out.push_str(&format!("  Cache savings: {savings_text}\n"));
        } else {
            out.push_str(&format!(
                "  Cache savings: {}\n",
                format_micro_usd(summary.cache_savings_micro_usd)
            ));
        }
        out.push_str(&format!(
            "  Tokens:        {}  (in {}, cache read {}, out {})\n",
            format_tokens(summary.usage.budgeted()),
            format_tokens(summary.usage.uncached_input),
            format_tokens(summary.usage.cache_read),
            format_tokens(summary.usage.output),
        ));
        out.push_str(&format!(
            "  Runs / Calls:  {} runs, {} calls\n",
            summary.run_count, summary.call_count
        ));
        if summary.unpriced_calls > 0 {
            out.push_str(&format!(
                "  Note:          {} call(s) lacked Model pricing; their cost is not included.\n",
                summary.unpriced_calls
            ));
        }
    }
    if show_compute && (has_compute || kind == UsageKind::Compute) {
        // Runtime alone means genuinely unbilled; a recorded historical
        // charge stays visible even after the rate changes to Free.
        let cost = (summary.compute_rate_micro_usd_per_hour > 0
            || summary.compute_cost_micro_usd > 0)
            .then_some(summary.compute_cost_micro_usd);
        out.push_str(&format!(
            "  Hosted Compute: {}\n",
            if uses_credits {
                compute_credits_usage_text(summary.compute_seconds, summary.compute_sessions, cost)
            } else {
                compute_usage_text(summary.compute_seconds, summary.compute_sessions, cost)
            }
        ));
    }
    if let Some(quota) = &summary.my_quota {
        let limit = quota
            .limit_micro_usd
            .map(format_micro_usd)
            .unwrap_or_else(|| "unlimited".to_owned());
        out.push_str(&format!(
            "  Monthly quota ({}): {} / {} (resets {})\n",
            quota.month_key,
            format_micro_usd(quota.spent_micro_usd),
            limit,
            quota.resets_at
        ));
    }
    if let Some(credit) = &summary.deployment_credit {
        let state = if credit.global_paused {
            "paused by operator"
        } else if credit.suspended {
            "suspended"
        } else if credit.exhausted {
            "exhausted"
        } else {
            "active"
        };
        out.push_str(&format!(
            "  Account credits: {} remaining ({} spent / {} granted) [{}]\n",
            format_credits_remaining_with_unit(credit.remaining_micro_usd),
            format_credits_with_unit(credit.spent_micro_usd),
            format_credits_with_unit(credit.granted_micro_usd),
            state
        ));
        // The credit is one balance: this split only finds the figure again
        // once both families are on the page and Hosted Compute has spent.
        if show_models && show_compute && credit.compute_spent_micro_usd > 0 {
            out.push_str(&format!(
                "    Models {} · Computers {}\n",
                format_credits_with_unit(credit.model_spent_micro_usd),
                format_credits_with_unit(credit.compute_spent_micro_usd)
            ));
        }
    }
    if show_models && !summary.unpriced_space_models.is_empty() {
        out.push_str(
            "  Warning: unpriced Space Models (blocked for Members with a monthly limit until priced or marked Free $0):\n",
        );
        for hint in &summary.unpriced_space_models {
            out.push_str(&format!(
                "    - {} ({})\n",
                escape_text(&hint.model_name),
                escape_text(&safe_provider_label(&hint.provider_name))
            ));
        }
    }
    if !summary.by_member.is_empty() {
        // A departed Member needs no identity in the bill: one anonymous total
        // keeps their charges exact without printing names, roles, limits, or a
        // monthly figure the period query cannot attribute. Only the server's
        // explicit flag moves a row here; an older answer without one stays
        // named.
        let (former, named): (Vec<_>, Vec<_>) = summary
            .by_member
            .iter()
            .partition(|row| row.former == Some(true));
        let totals = former_totals(&former);
        out.push_str("\nBy Member:\n");
        out.push_str(&match kind {
            UsageKind::All => format!(
                "  {:<24} {:<8} {:<12} {:<12} {:<12} {:<12} {:<12}\n",
                "MEMBER", "ROLE", "MODELS", "COMPUTERS", "TOTAL", "MONTH", "LIMIT"
            ),
            UsageKind::Model => format!(
                "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                "MEMBER", "ROLE", "MODELS", "MONTH", "LIMIT"
            ),
            UsageKind::Compute => format!(
                "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                "MEMBER", "ROLE", "COMPUTERS", "MONTH", "LIMIT"
            ),
        });
        for &row in &named {
            out.push_str(&member_row(
                row,
                kind,
                summary.period,
                free_compute,
                uses_credits,
            ));
        }
        if !former.is_empty() {
            out.push_str(&former_member_row(
                &totals,
                former.len(),
                kind,
                free_compute,
                uses_credits,
            ));
        }
    }
    if show_models && !summary.by_model.is_empty() {
        out.push_str("\nBy Model:\n");
        out.push_str(&format!(
            "  {:<12} {:<28} {:<8} {:<10} {:<12}\n",
            "SCOPE", "MODEL", "CALLS", "TOKENS", "COST"
        ));
        let labels = model_row_labels(summary);
        for (row, label) in summary.by_model.iter().zip(&labels) {
            let cost = if row.provider_scope == ProviderScope::Deployment {
                format_credits_with_unit(row.cost_micro_usd)
            } else {
                format_cost_coverage(row.cost_micro_usd, row.unpriced_calls, row.calls)
            };
            out.push_str(&format!(
                "  {:<12} {:<28} {:<8} {:<10} {:<12}\n",
                row.provider_scope.as_str(),
                label,
                row.calls,
                format_tokens(row.usage.budgeted()),
                cost
            ));
        }
    }
    if show_models && !summary.by_bot.is_empty() {
        out.push_str("\nBy Bot:\n");
        out.push_str(&format!(
            "  {:<24} {:<8} {:<10} {:<12}\n",
            "BOT", "RUNS", "TOKENS", "COST"
        ));
        let labels = entity_row_labels(
            summary
                .by_bot
                .iter()
                .map(|row| (row.bot_name.as_str(), row.deleted, row.bot_id)),
        );
        for (row, label) in summary.by_bot.iter().zip(&labels) {
            let byok = row
                .cost_micro_usd
                .saturating_sub(row.deployment_cost_micro_usd);
            let cost = if row.deployment_cost_micro_usd > 0 {
                let byok_calls = if byok == 0 && row.unpriced_calls > 0 {
                    row.unpriced_calls
                } else {
                    row.calls
                };
                format_mixed_amount(
                    row.deployment_cost_micro_usd,
                    byok,
                    row.unpriced_calls,
                    byok_calls,
                )
            } else if deployment_only_models && row.cost_micro_usd == 0 && row.unpriced_calls == 0 {
                format_credits_with_unit(0)
            } else {
                format_cost_coverage(row.cost_micro_usd, row.unpriced_calls, row.calls)
            };
            out.push_str(&format!(
                "  {:<24} {:<8} {:<10} {:<12}\n",
                label,
                row.runs,
                format_tokens(row.usage.budgeted()),
                cost
            ));
        }
    }
    if show_models && !summary.by_origin.is_empty() {
        out.push_str("\nBy Call Kind:\n");
        out.push_str(&format!(
            "  {:<14} {:<8} {:<10} {:<12}\n",
            "KIND", "CALLS", "TOKENS", "COST"
        ));
        for row in &summary.by_origin {
            let byok = row
                .cost_micro_usd
                .saturating_sub(row.deployment_cost_micro_usd);
            let cost = if row.deployment_cost_micro_usd > 0 {
                let byok_calls = if byok == 0 && row.unpriced_calls > 0 {
                    row.unpriced_calls
                } else {
                    row.calls
                };
                format_mixed_amount(
                    row.deployment_cost_micro_usd,
                    byok,
                    row.unpriced_calls,
                    byok_calls,
                )
            } else if deployment_only_models && row.cost_micro_usd == 0 && row.unpriced_calls == 0 {
                format_credits_with_unit(0)
            } else {
                format_cost_coverage(row.cost_micro_usd, row.unpriced_calls, row.calls)
            };
            out.push_str(&format!(
                "  {:<14} {:<8} {:<10} {:<12}\n",
                row.kind.as_str(),
                row.calls,
                format_tokens(row.usage.budgeted()),
                cost
            ));
        }
    }
    if show_compute && !summary.by_computer.is_empty() {
        out.push_str("\nBy Computer:\n");
        let show_cost =
            !free_compute || summary.by_computer.iter().any(|row| row.cost_micro_usd > 0);
        let cost_heading = if show_cost { "COST" } else { "" };
        // A Member's own report cannot own another Member's Computer, so only
        // the Space report has an Owner column to name.
        if space_scope {
            out.push_str(&format!(
                "  {:<24} {:<20} {:<8} {:<10} {:<8} {:<12}\n",
                "COMPUTER", "OWNER", "DEFAULT", "RUNTIME", "SESSIONS", cost_heading
            ));
        } else {
            out.push_str(&format!(
                "  {:<24} {:<8} {:<10} {:<8} {:<12}\n",
                "COMPUTER", "DEFAULT", "RUNTIME", "SESSIONS", cost_heading
            ));
        }
        let labels = entity_row_labels(
            summary
                .by_computer
                .iter()
                .map(|row| (row.computer_name.as_str(), row.deleted, row.computer_id)),
        );
        for (row, label) in summary.by_computer.iter().zip(&labels) {
            let cost = if show_cost {
                if uses_credits {
                    format_credits_with_unit(row.cost_micro_usd)
                } else {
                    format_micro_usd(row.cost_micro_usd)
                }
            } else {
                String::new()
            };
            if space_scope {
                // A Computer's owner is an identity, not a byte of usage: a
                // summary that carries none says so instead of guessing.
                let owner = row
                    .owner_name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .map(escape_text)
                    .unwrap_or_else(|| "-".to_owned());
                out.push_str(&format!(
                    "  {:<24} {:<20} {:<8} {:<10} {:<8} {:<12}\n",
                    label,
                    owner,
                    if row.is_default { "yes" } else { "-" },
                    format_duration(row.seconds),
                    row.sessions,
                    cost,
                ));
            } else {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<10} {:<8} {:<12}\n",
                    label,
                    if row.is_default { "yes" } else { "-" },
                    format_duration(row.seconds),
                    row.sessions,
                    cost,
                ));
            }
        }
    }
    out
}

/// Formats a recorded cost together with its pricing coverage.
///
/// Calls whose Model has no price contribute nothing to the total, so a bare
/// `$0.00` would claim the work was free. A fully unpriced group reads
/// Unknown; a partly unpriced one keeps the recorded amount and a plus
/// suffix. The exact micro-USD values stay on the JSON report.
fn format_cost_coverage(micro_usd: u64, unpriced_calls: u64, calls: u64) -> String {
    if calls > 0 && unpriced_calls > 0 && unpriced_calls >= calls && micro_usd == 0 {
        return "Unknown".to_owned();
    }
    if unpriced_calls > 0 {
        return format!("{}+", format_micro_usd(micro_usd));
    }
    format_micro_usd(micro_usd)
}

/// Formats a row that may contain both hosted Credits and BYOK USD estimates
/// without ever summing incompatible units together.
fn format_mixed_amount(
    credits_milli: u64,
    byok_micro_usd: u64,
    unpriced_calls: u64,
    calls: u64,
) -> String {
    let has_credits = credits_milli > 0;
    let has_byok = byok_micro_usd > 0 || unpriced_calls > 0;
    match (has_credits, has_byok) {
        (true, false) => format_credits_with_unit(credits_milli),
        (false, true) => format_cost_coverage(byok_micro_usd, unpriced_calls, calls),
        (true, true) => format!(
            "{} · {}",
            format_credits_with_unit(credits_milli),
            format_cost_coverage(byok_micro_usd, unpriced_calls, calls)
        ),
        (false, false) => "0 credits".to_owned(),
    }
}

/// Formats a cost with the `(calls, unpriced calls)` coverage of its rows.
fn covered(micro_usd: u64, (calls, unpriced_calls): (u64, u64)) -> String {
    format_cost_coverage(micro_usd, unpriced_calls, calls)
}

/// Formats a Compute amount: runtime while the rate is Free and nothing was
/// charged, otherwise the recorded cost. A historical charge is never hidden.
fn compute_amount(cost_micro_usd: u64, seconds: u64, free: bool) -> String {
    if free && cost_micro_usd == 0 {
        format_duration(seconds)
    } else {
        format_micro_usd(cost_micro_usd)
    }
}

/// The Model calls and unpriced calls one Provider scope contributed.
fn scope_coverage(summary: &UsageSummaryResult, scope: ProviderScope) -> (u64, u64) {
    summary
        .by_model
        .iter()
        .filter(|row| row.provider_scope == scope)
        .fold((0, 0), |(calls, unpriced), row| {
            (
                calls.saturating_add(row.calls),
                unpriced.saturating_add(row.unpriced_calls),
            )
        })
}

/// Disambiguates repeated labels with the shortest common id tail.
///
/// Ids are ASCII UUIDs, so a short byte slice is safe. Each repeated label
/// takes the shortest tail that differs from its peers; a tail never reaches
/// the full identifier, and rows that still collide get a stable number. Rows
/// whose id the server withheld are numbered when the label itself repeats.
fn disambiguate(keys: &[String], labels: &[String], ids: &[Option<Id>]) -> Vec<String> {
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, key) in keys.iter().enumerate() {
        groups.entry(key.as_str()).or_default().push(index);
    }
    let ids: Vec<Option<String>> = ids.iter().map(|id| id.map(|id| id.to_string())).collect();
    let mut labels = labels.to_vec();
    for indices in groups.values().filter(|indices| indices.len() > 1) {
        let (identified, unnamed): (Vec<usize>, Vec<usize>) = indices
            .iter()
            .copied()
            .partition(|&index| ids[index].is_some());
        if !identified.is_empty() {
            let mut seen = HashMap::new();
            for &index in &identified {
                let id = ids[index].as_deref().expect("an id");
                let width = (4..id.len())
                    .find(|&width| {
                        identified.iter().all(|&other| {
                            other == index
                                || id_tail(ids[other].as_deref().expect("an id"), width)
                                    != id_tail(id, width)
                        })
                    })
                    .unwrap_or_else(|| id.len().saturating_sub(1));
                let label = format!("{} · {}", labels[index], id_tail(id, width));
                let count = seen.entry(label.clone()).or_insert(0usize);
                *count += 1;
                labels[index] = if *count == 1 {
                    label
                } else {
                    format!("{label} ({count})")
                };
            }
        }
        if unnamed.len() > 1 {
            for (position, &index) in unnamed.iter().enumerate() {
                labels[index] = format!("{} ({})", labels[index], position + 1);
            }
        }
    }
    labels
}

/// The last `width` bytes of an ASCII UUID.
fn id_tail(id: &str, width: usize) -> &str {
    &id[id.len().saturating_sub(width)..]
}

/// Labels every Model row. A repeated Model in one scope first names its safe
/// Provider snapshot; rows that still share a label take the shortest tail.
fn model_row_labels(summary: &UsageSummaryResult) -> Vec<String> {
    let mut counts = HashMap::new();
    for row in &summary.by_model {
        *counts
            .entry((row.provider_scope.as_str(), row.model_name.as_str()))
            .or_insert(0usize) += 1;
    }
    let mut keys = Vec::with_capacity(summary.by_model.len());
    let mut labels = Vec::with_capacity(summary.by_model.len());
    for row in &summary.by_model {
        let model = escape_text(&row.model_name);
        let provider = safe_provider_label(&row.provider_name);
        let repeated = counts[&(row.provider_scope.as_str(), row.model_name.as_str())] > 1;
        let label = if repeated
            && !provider.is_empty()
            && !provider.eq_ignore_ascii_case(row.provider_scope.as_str())
        {
            format!("{model} · {}", escape_text(&provider))
        } else {
            model
        };
        keys.push(format!("{}\0{label}", row.provider_scope.as_str()));
        labels.push(label);
    }
    let ids: Vec<Option<Id>> = summary.by_model.iter().map(|row| row.provider_id).collect();
    disambiguate(&keys, &labels, &ids)
}

/// Labels Bot or Computer rows, keeping a deleted marker part of the name that
/// repeats.
fn entity_row_labels<'a>(rows: impl Iterator<Item = (&'a str, bool, Option<Id>)>) -> Vec<String> {
    let rows: Vec<(String, Option<Id>)> = rows
        .map(|(name, deleted, id)| {
            let mut label = escape_text(name);
            if deleted {
                label.push_str(" (deleted)");
            }
            (label, id)
        })
        .collect();
    let (labels, ids): (Vec<String>, Vec<Option<Id>>) = rows.into_iter().unzip();
    disambiguate(&labels, &labels, &ids)
}

/// A Member's current-month spend, qualified only when the report period is
/// that same month and the period's unpriced calls actually cover it.
fn member_month(row: &MemberUsageRow, period: UsagePeriod) -> String {
    if period == UsagePeriod::Month {
        format_cost_coverage(row.month_spent_micro_usd, row.unpriced_calls, row.calls)
    } else {
        format_micro_usd(row.month_spent_micro_usd)
    }
}

/// The summed charges of the departed Members one table row replaces.
#[derive(Default)]
struct FormerMemberTotals {
    space_models: u64,
    deployment_models: u64,
    computers: u64,
    total: u64,
    seconds: u64,
    calls: u64,
    unpriced_calls: u64,
}

fn former_totals(rows: &[&MemberUsageRow]) -> FormerMemberTotals {
    rows.iter()
        .fold(FormerMemberTotals::default(), |mut totals, row| {
            totals.space_models = totals.space_models.saturating_add(row.space_cost_micro_usd);
            totals.deployment_models = totals
                .deployment_models
                .saturating_add(row.deployment_cost_micro_usd);
            totals.computers = totals.computers.saturating_add(row.compute_cost_micro_usd);
            totals.total = totals.total.saturating_add(row.period_spent_micro_usd);
            totals.seconds = totals.seconds.saturating_add(row.compute_seconds);
            totals.calls = totals.calls.saturating_add(row.calls);
            totals.unpriced_calls = totals.unpriced_calls.saturating_add(row.unpriced_calls);
            totals
        })
}

fn former_label(count: usize) -> String {
    format!("Former members ({count})")
}

/// Formats one Member's effective monthly limit, naming the unlimited case.
fn member_limit(row: &MemberUsageRow) -> String {
    row.effective_limit_micro_usd
        .map(format_micro_usd)
        .unwrap_or_else(|| "unlimited".to_owned())
}

/// One named Member row for the selected usage family.
fn member_row(
    row: &MemberUsageRow,
    kind: UsageKind,
    period: UsagePeriod,
    free: bool,
    uses_credits: bool,
) -> String {
    let name = escape_text(&row.display_name);
    let role = format!("{:?}", row.role).to_lowercase();
    let models = if row.deployment_cost_micro_usd > 0 {
        let byok_calls = if row.space_cost_micro_usd == 0 && row.unpriced_calls > 0 {
            row.unpriced_calls
        } else {
            row.calls
        };
        format_mixed_amount(
            row.deployment_cost_micro_usd,
            row.space_cost_micro_usd,
            row.unpriced_calls,
            byok_calls,
        )
    } else {
        covered(row.space_cost_micro_usd, (row.calls, row.unpriced_calls))
    };
    let computers = if uses_credits {
        if free && row.compute_cost_micro_usd == 0 {
            format_duration(row.compute_seconds)
        } else {
            format_credits_with_unit(row.compute_cost_micro_usd)
        }
    } else {
        compute_amount(row.compute_cost_micro_usd, row.compute_seconds, free)
    };
    let total =
        if row.deployment_cost_micro_usd > 0 || (uses_credits && row.compute_cost_micro_usd > 0) {
            let credits = row
                .deployment_cost_micro_usd
                .saturating_add(if uses_credits {
                    row.compute_cost_micro_usd
                } else {
                    0
                });
            let byok = row.space_cost_micro_usd.saturating_add(if uses_credits {
                0
            } else {
                row.compute_cost_micro_usd
            });
            let byok_calls = if row.space_cost_micro_usd == 0 && row.unpriced_calls > 0 {
                row.unpriced_calls
            } else {
                row.calls
            };
            format_mixed_amount(credits, byok, row.unpriced_calls, byok_calls)
        } else {
            covered(row.period_spent_micro_usd, (row.calls, row.unpriced_calls))
        };
    let month = member_month(row, period);
    let limit = member_limit(row);
    match kind {
        UsageKind::All => format!(
            "  {name:<24} {role:<8} {models:<12} {computers:<12} {total:<12} {month:<12} {limit:<12}\n",
        ),
        UsageKind::Model => {
            format!("  {name:<24} {role:<8} {models:<12} {month:<12} {limit:<12}\n")
        }
        UsageKind::Compute => {
            format!("  {name:<24} {role:<8} {computers:<12} {month:<12} {limit:<12}\n",)
        }
    }
}

/// One anonymous row for the departed Members' exact summed charges.
fn former_member_row(
    totals: &FormerMemberTotals,
    members: usize,
    kind: UsageKind,
    free: bool,
    uses_credits: bool,
) -> String {
    let models = if totals.deployment_models > 0 {
        let byok_calls = if totals.space_models == 0 && totals.unpriced_calls > 0 {
            totals.unpriced_calls
        } else {
            totals.calls
        };
        format_mixed_amount(
            totals.deployment_models,
            totals.space_models,
            totals.unpriced_calls,
            byok_calls,
        )
    } else {
        covered(totals.space_models, (totals.calls, totals.unpriced_calls))
    };
    let computers = if uses_credits {
        if free && totals.computers == 0 {
            format_duration(totals.seconds)
        } else {
            format_credits_with_unit(totals.computers)
        }
    } else {
        compute_amount(totals.computers, totals.seconds, free)
    };
    let total = if totals.deployment_models > 0 || (uses_credits && totals.computers > 0) {
        let credits = totals.deployment_models.saturating_add(if uses_credits {
            totals.computers
        } else {
            0
        });
        let byok =
            totals
                .space_models
                .saturating_add(if uses_credits { 0 } else { totals.computers });
        let byok_calls = if totals.space_models == 0 && totals.unpriced_calls > 0 {
            totals.unpriced_calls
        } else {
            totals.calls
        };
        format_mixed_amount(credits, byok, totals.unpriced_calls, byok_calls)
    } else {
        covered(totals.total, (totals.calls, totals.unpriced_calls))
    };
    match kind {
        UsageKind::All => format!(
            "  {:<24} {:<8} {models:<12} {computers:<12} {total:<12} {:<12} {:<12}\n",
            former_label(members),
            "",
            "",
            ""
        ),
        UsageKind::Model => format!(
            "  {:<24} {:<8} {models:<12} {:<12} {:<12}\n",
            former_label(members),
            "",
            "",
            ""
        ),
        UsageKind::Compute => format!(
            "  {:<24} {:<8} {computers:<12} {:<12} {:<12}\n",
            former_label(members),
            "",
            "",
            ""
        ),
    }
}

fn print_space_quota(view: &SpaceQuotaGetResult) {
    let default_limit = view
        .default_monthly_limit_micro_usd
        .map(format_micro_usd)
        .unwrap_or_else(|| "unlimited".to_owned());
    println!(
        "Space Monthly Quotas ({}; resets {})",
        view.month_key, view.resets_at
    );
    println!("  Default Member limit: {default_limit}");
    if let Some(credit) = &view.deployment_credit {
        println!(
            "  Account credits:      {} remaining ({} spent / {} granted)",
            format_credits_remaining_with_unit(credit.remaining_micro_usd),
            format_credits_with_unit(credit.spent_micro_usd),
            format_credits_with_unit(credit.granted_micro_usd),
        );
    }
    if !view.unpriced_space_models.is_empty() {
        println!(
            "  Warning: {} runnable Space Model(s) have no pricing set (blocked for Members with a monthly limit until priced or marked Free $0).",
            view.unpriced_space_models.len()
        );
    }
    if !view.members.is_empty() {
        println!("\nMembers:");
        println!(
            "  {:<38} {:<20} {:<8} {:<10} {:<12} {:<12}",
            "ID", "NAME", "ROLE", "MODE", "MONTH SPENT", "LIMIT"
        );
        for row in &view.members {
            let limit = row
                .effective_limit_micro_usd
                .map(format_micro_usd)
                .unwrap_or_else(|| "unlimited".to_owned());
            println!(
                "  {:<38} {:<20} {:<8} {:<10} {:<12} {:<12}",
                row.user_id,
                escape_text(&row.display_name),
                format!("{:?}", row.role).to_lowercase(),
                format!("{:?}", row.mode).to_lowercase(),
                format_micro_usd(row.month_spent_micro_usd),
                limit
            );
        }
    }
}

fn print_member_quota_status(view: &QuotaStatusResult) {
    let limit = view
        .member
        .limit_micro_usd
        .map(format_micro_usd)
        .unwrap_or_else(|| "unlimited".to_owned());
    println!(
        "Your Monthly Space Quota ({}; resets {})",
        view.member.month_key, view.member.resets_at
    );
    println!(
        "  Spent: {} / {} ({:?})",
        format_micro_usd(view.member.spent_micro_usd),
        limit,
        view.member.mode
    );
    if let Some(credit) = &view.deployment_credit {
        println!(
            "  Account credits: {} remaining ({} spent / {} granted)",
            format_credits_remaining_with_unit(credit.remaining_micro_usd),
            format_credits_with_unit(credit.spent_micro_usd),
            format_credits_with_unit(credit.granted_micro_usd),
        );
    }
}

#[cfg(test)]
mod tests {
    use neha::id::Id;
    use neha::surface::UsageSummaryResult;
    use neha::usage::ProviderScope;
    use serde_json::json;

    use super::{
        UsageKind, compute_amount, entity_row_labels, format_cost_coverage, model_row_labels,
        usage_summary_text,
    };

    /// One report with both Model and Hosted Compute usage, so a `kind`
    /// filter has something to leave out.
    fn summary() -> UsageSummaryResult {
        serde_json::from_value(json!({
            "scope": "me",
            "period": "month",
            "total_cost_micro_usd": 5_200_000,
            "model_cost_micro_usd": 1_000_000,
            "compute_cost_micro_usd": 4_200_000,
            "compute_seconds": 45_300,
            "compute_sessions": 8,
            "compute_rate_micro_usd_per_hour": 60_000,
            "cache_savings_micro_usd": 0,
            "usage": {
                "uncached_input": 10,
                "cache_read": 20,
                "cache_write": 0,
                "output": 30,
                "reasoning": 0
            },
            "run_count": 2,
            "call_count": 2,
            "unpriced_calls": 0,
            "space_provided_cost_micro_usd": 5_200_000,
            "space_owned_cost_micro_usd": 0,
            "deployment_cost_micro_usd": 5_200_000,
            "personal_cost_micro_usd": 0,
            "daily": [],
            "by_model": [{
                "provider_scope": "deployment",
                "provider_name": "Deployment",
                "model_name": "test-model",
                "calls": 1,
                "usage": {
                    "uncached_input": 10,
                    "cache_read": 20,
                    "cache_write": 0,
                    "output": 30,
                    "reasoning": 0
                },
                "cost_micro_usd": 1_000_000,
                "cache_savings_micro_usd": 0,
                "unpriced_calls": 0
            }],
            "by_bot": [],
            "by_origin": [{
                "kind": "chat",
                "calls": 2,
                "usage": {
                    "uncached_input": 10,
                    "cache_read": 20,
                    "cache_write": 0,
                    "output": 30,
                    "reasoning": 0
                },
                "cost_micro_usd": 1_000_000,
                "unpriced_calls": 0
            }],
            "by_computer": [{
                "computer_name": "Space Computer",
                "is_default": true,
                "deleted": false,
                "sessions": 8,
                "seconds": 45_300,
                "cost_micro_usd": 4_200_000
            }]
        }))
        .expect("a usage summary")
    }

    /// One Space report with Member and Computer breakdowns and a Deployment
    /// credit that Hosted Compute has partly spent.
    fn space_summary() -> UsageSummaryResult {
        let base = serde_json::to_value(summary()).expect("a usage summary");
        let mut value = base.as_object().cloned().expect("a usage object");
        value.insert("scope".to_owned(), json!("space"));
        value.insert(
            "by_member".to_owned(),
            json!([{
                "user_id": "01900000-0000-7000-8000-000000000001",
                "display_name": "Ada",
                "role": "owner",
                "month_spent_micro_usd": 5_000_000,
                "period_spent_micro_usd": 5_000_000,
                "space_cost_micro_usd": 0,
                "deployment_cost_micro_usd": 1_000_000,
                "compute_cost_micro_usd": 4_000_000,
                "compute_seconds": 45_300,
                "compute_sessions": 8,
                "usage": {
                    "uncached_input": 10,
                    "cache_read": 20,
                    "cache_write": 0,
                    "output": 30,
                    "reasoning": 0
                },
                "calls": 1,
                "unpriced_calls": 0,
                "mode": "custom",
                "effective_limit_micro_usd": 20_000_000,
                "exhausted": false
            }]),
        );
        value.insert(
            "by_computer".to_owned(),
            json!([
                {
                    "computer_name": "Space Computer",
                    "is_default": true,
                    "deleted": false,
                    "sessions": 8,
                    "seconds": 45_300,
                    "cost_micro_usd": 4_200_000,
                    "owner_name": "Ada",
                },
                {
                    "computer_name": "Laptop",
                    "is_default": false,
                    "deleted": true,
                    "sessions": 1,
                    "seconds": 60,
                    "cost_micro_usd": 1_000,
                }
            ]),
        );
        value.insert(
            "deployment_credit".to_owned(),
            json!({
                "granted_micro_usd": 10_000_000,
                "spent_micro_usd": 5_000_000,
                "model_spent_micro_usd": 1_000_000,
                "compute_spent_micro_usd": 4_000_000,
                "remaining_micro_usd": 5_000_000,
                "suspended": false,
                "global_paused": false,
                "low_credit": false,
                "exhausted": false,
            }),
        );

        serde_json::from_value(serde_json::Value::Object(value)).expect("a Space usage summary")
    }

    #[test]
    fn a_usage_report_follows_its_kind() {
        let summary = summary();

        let all = usage_summary_text(&summary, false, UsageKind::All);
        assert!(all.contains("Hosted Credits: 5,200 credits"), "{all}");
        assert!(all.contains("BYOK estimate: $4.20"), "{all}");
        assert!(
            all.contains("Hosted Compute: 12h 35m · 8 sessions · $4.20"),
            "{all}"
        );
        assert!(all.contains("By Model:"), "{all}");
        assert!(all.contains("By Call Kind:"), "{all}");
        assert!(all.contains("By Computer:"), "{all}");
        assert!(all.contains("Space Computer"), "{all}");

        let compute = usage_summary_text(&summary, false, UsageKind::Compute);
        assert!(
            compute.contains("Hosted Compute: 12h 35m · 8 sessions · $4.20"),
            "{compute}"
        );
        assert!(compute.contains("By Computer:"), "{compute}");
        assert!(!compute.contains("Tokens:"), "{compute}");
        assert!(!compute.contains("By Model:"), "{compute}");
        assert!(!compute.contains("By Call Kind:"), "{compute}");

        let models = usage_summary_text(&summary, false, UsageKind::Model);
        assert!(models.contains("By Model:"), "{models}");
        assert!(!models.contains("Hosted Compute:"), "{models}");
        assert!(!models.contains("By Computer:"), "{models}");
    }

    #[test]
    fn a_free_deployment_shows_compute_time_without_a_cost() {
        let mut summary = summary();
        summary.compute_rate_micro_usd_per_hour = 0;
        summary.compute_cost_micro_usd = 0;
        summary.by_computer[0].cost_micro_usd = 0;

        let report = usage_summary_text(&summary, false, UsageKind::All);
        let line = report
            .lines()
            .find(|line| line.contains("Hosted Compute:"))
            .expect("a Hosted Compute line");
        assert_eq!(line, "  Hosted Compute: 12h 35m · 8 sessions");
    }

    #[test]
    fn a_space_report_splits_member_spend_and_names_computer_owners() {
        let summary = space_summary();

        let report = usage_summary_text(&summary, true, UsageKind::All);
        let member = report
            .lines()
            .find(|line| line.contains("Ada") && line.contains("owner"))
            .expect("a Member row");
        assert!(member.contains("1,000 credits"), "{member}");
        assert!(member.contains("4,000 credits"), "{member}");
        assert!(member.contains("5,000 credits"), "{member}");
        assert!(member.contains("$20.00"), "{member}");
        assert!(
            report.contains("    Models 1,000 credits · Computers 4,000 credits"),
            "{report}"
        );
        assert!(
            report
                .lines()
                .any(|line| line.contains("Space Computer") && line.contains("Ada")),
            "a Computer row names its owner:\n{report}"
        );
        // A summary without an owner degrades instead of inventing one.
        assert!(
            report
                .lines()
                .any(|line| line.contains("Laptop (deleted)") && line.contains(" - ")),
            "an ownerless Computer row:\n{report}"
        );
    }

    #[test]
    fn a_compute_report_leaves_member_models_out() {
        let summary = space_summary();

        let report = usage_summary_text(&summary, true, UsageKind::Compute);
        let header = report
            .lines()
            .find(|line| line.contains("MEMBER"))
            .expect("a Member header");
        assert!(header.contains("COMPUTERS"), "{header}");
        assert!(!header.contains("MODELS"), "{header}");

        let report = usage_summary_text(&summary, true, UsageKind::Model);
        let header = report
            .lines()
            .find(|line| line.contains("MEMBER"))
            .expect("a Member header");
        assert!(header.contains("MODELS"), "{header}");
        assert!(!header.contains("COMPUTERS"), "{header}");
    }

    fn id(suffix: &str) -> Id {
        format!("01900000-0000-7000-8000-{suffix:0>12}")
            .parse()
            .expect("a canonical UUID")
    }

    #[test]
    fn unpriced_costs_never_read_as_free() {
        assert_eq!(format_cost_coverage(0, 2, 2), "Unknown");
        assert_eq!(format_cost_coverage(2_500_000, 1, 3), "$2.50+");
        assert_eq!(format_cost_coverage(4_200, 0, 1), "$0.0042");
        let mut summary = summary();
        summary.total_cost_micro_usd = 0;
        summary.model_cost_micro_usd = 0;
        summary.deployment_cost_micro_usd = 0;
        summary.space_provided_cost_micro_usd = 0;
        summary.unpriced_calls = 1;
        summary.call_count = 1;
        summary.by_model[0].provider_scope = ProviderScope::Space;
        summary.by_model[0].cost_micro_usd = 0;
        summary.by_model[0].unpriced_calls = 1;
        let report = usage_summary_text(&summary, false, UsageKind::Model);
        assert!(report.contains("Total cost:    Unknown"), "{report}");
    }

    #[test]
    fn free_compute_and_credit_splits_follow_the_visible_families() {
        assert_eq!(compute_amount(0, 45_300, true), "12h 35m");
        assert_eq!(compute_amount(1_000, 60, true), "$0.0010");
        let mut summary = summary();
        summary.compute_rate_micro_usd_per_hour = 0;
        summary.compute_cost_micro_usd = 0;
        summary.by_computer[0].cost_micro_usd = 0;
        summary.total_cost_micro_usd = 0;
        summary.model_cost_micro_usd = 0;
        summary.unpriced_calls = 0;
        summary.call_count = 0;
        summary.by_model.clear();
        summary.by_origin.clear();
        let report = usage_summary_text(&summary, false, UsageKind::All);
        assert!(report.contains("Hosted Compute: 12h 35m"), "{report}");
        assert!(
            !report.contains("Total cost:") && !report.contains("COST"),
            "{report}"
        );
        let row = report
            .lines()
            .find(|line| line.contains("Space Computer"))
            .expect("a Computer row");
        assert_eq!(row.matches("12h 35m").count(), 1, "{row}");
        let summary = space_summary();
        assert!(
            usage_summary_text(&summary, true, UsageKind::All)
                .contains("Models 1,000 credits · Computers 4,000 credits")
        );
        assert!(
            !usage_summary_text(&summary, true, UsageKind::Model)
                .contains("Models 1,000 credits · Computers")
        );
        assert!(
            !usage_summary_text(&summary, true, UsageKind::Compute)
                .contains("Models 1,000 credits")
        );
    }

    #[test]
    fn model_labels_use_the_safe_snapshot_and_shortest_tail() {
        let raw = "https://user:s3cret@api.example.invalid/v1?token=abc";
        let mut summary = summary();
        let mut live = summary.by_model[0].clone();
        live.provider_name = raw.to_owned();
        live.model_name = "shared".to_owned();
        live.provider_id = Some(id("01ab12"));
        let mut twin = live.clone();
        twin.provider_id = Some(id("02ab12"));
        summary.by_model = vec![live.clone(), twin.clone()];
        let labels = model_row_labels(&summary);
        assert_eq!(labels[0], "shared · api.example.invalid · 1ab12");
        assert_eq!(labels[1], "shared · api.example.invalid · 2ab12");
        twin.provider_id = None;
        summary.by_model = vec![live, twin];
        let labels = model_row_labels(&summary);
        assert_eq!(labels[0], "shared · api.example.invalid · ab12");
        assert_eq!(labels[1], "shared · api.example.invalid");
        let mut personal = summary.by_model[0].clone();
        personal.provider_scope = ProviderScope::Personal;
        personal.provider_name = "Personal Provider".to_owned();
        summary.by_model = vec![summary.by_model[0].clone(), personal];
        assert!(
            model_row_labels(&summary)
                .iter()
                .all(|label| label == "shared")
        );
        summary.unpriced_space_models = serde_json::from_value(json!([{
            "model_id": "01900000-0000-7000-8000-0000000000aa",
            "provider_id": "01900000-0000-7000-8000-0000000000bb",
            "provider_name": raw,
            "model_name": "unpriced"
        }]))
        .expect("an unpriced hint");
        let report = usage_summary_text(&summary, false, UsageKind::Model);
        assert!(
            report.contains("unpriced (api.example.invalid)"),
            "{report}"
        );
        assert!(
            !report.contains("s3cret") && !report.contains("token=abc"),
            "{report}"
        );
    }

    #[test]
    fn repeated_entity_names_take_a_tail_or_a_number() {
        let rows = [
            ("Twin", false, Some(id("b001"))),
            ("Twin", false, Some(id("b002"))),
            ("Twin", true, None),
            ("Twin", true, None),
        ];
        let labels = entity_row_labels(
            rows.iter()
                .map(|(name, deleted, id)| (*name, *deleted, *id)),
        );
        assert_eq!(labels[0], "Twin · b001");
        assert_eq!(labels[1], "Twin · b002");
        assert_eq!(labels[2], "Twin (deleted) (1)");
        assert_eq!(labels[3], "Twin (deleted) (2)");

        let wide = [
            ("Twin", false, Some(id("0000ab12cd34"))),
            ("Twin", false, Some(id("0001ab12cd34"))),
        ];
        let labels = entity_row_labels(
            wide.iter()
                .map(|(name, deleted, id)| (*name, *deleted, *id)),
        );
        assert_eq!(labels[0], "Twin · 0ab12cd34");
        assert_eq!(labels[1], "Twin · 1ab12cd34");
    }

    #[test]
    fn former_members_fold_into_one_anonymous_row() {
        let mut summary = space_summary();
        summary.deployment_credit = None;
        let base = &summary.by_member[0];
        let member = |name: &str,
                      former: Option<bool>,
                      (period, compute): (u64, u64),
                      (calls, unpriced): (u64, u64)| {
            let mut row = base.clone();
            row.user_id = Id::new();
            row.display_name = name.to_owned();
            row.former = former;
            row.period_spent_micro_usd = period;
            row.month_spent_micro_usd = period * 3;
            row.space_cost_micro_usd = period.saturating_sub(compute);
            row.deployment_cost_micro_usd = 0;
            row.compute_cost_micro_usd = compute;
            row.compute_seconds = 3_600;
            row.calls = calls;
            row.unpriced_calls = unpriced;
            row
        };
        summary.by_member = vec![
            member("Ada", None, (200_000, 0), (1, 0)),
            member("Grace", Some(true), (3_000_000, 1_000_000), (2, 0)),
            member("Linus", Some(true), (2_000_000, 0), (1, 1)),
        ];
        let report = usage_summary_text(&summary, true, UsageKind::All);
        let former = report
            .lines()
            .find(|line| line.contains("Former members"))
            .expect("a former Members row");
        assert!(former.contains("Former members (2)"), "{former}");
        assert!(
            former.contains("$4.00+") && former.contains("$1.00") && former.contains("$5.00+"),
            "{former}"
        );
        assert!(
            !report.contains("Grace") && !report.contains("Linus"),
            "{report}"
        );
        assert!(
            report.contains("Ada"),
            "an absent flag stays named:\n{report}"
        );
        assert!(
            !former.contains("owner") && !former.contains("$9.00") && !former.contains("$20.00"),
            "{former}"
        );

        let mut free = summary.clone();
        free.compute_rate_micro_usd_per_hour = 0;
        for row in &mut free.by_member {
            row.compute_cost_micro_usd = 0;
        }
        let report = usage_summary_text(&free, true, UsageKind::All);
        let former = report
            .lines()
            .find(|line| line.contains("Former members"))
            .expect("a former Members row");
        assert!(
            former.contains("2h") && !former.contains("$0.00"),
            "{former}"
        );
    }
}
