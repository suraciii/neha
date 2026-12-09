//! The `neha usage` and `neha quota` command families.

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{
    CommandCall, MemberQuotaMode, QuotaStatusResult, SpaceQuotaDefaultSet, SpaceQuotaGetResult,
    SpaceQuotaMemberSet, UsagePeriod, UsageQueryScope, UsageSummaryRequest, UsageSummaryResult,
};
use neha::usage::{format_micro_usd, parse_usd_to_micro_usd};

use super::{escape_text, id_of, text_of};
use crate::client::{self, Credential};

#[derive(Subcommand)]
pub(super) enum UsageCommand {
    /// Show your own usage, cost, cache savings, and monthly Space quota status.
    Me {
        /// Time window: today, 7d, month, 30d, or all.
        #[arg(long, default_value = "month", value_parser = parse_period)]
        period: UsagePeriod,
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
        /// Print raw JSON instead of tables.
        #[arg(long)]
        json: bool,
    },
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
        UsageCommand::Me { period, bot, json } => {
            let bot_id = match bot.as_deref() {
                Some(reference) => Some(resolve_bot(&credential, reference).await?),
                None => None,
            };
            let raw = client::command(
                &credential,
                CommandCall::UsageSummary(UsageSummaryRequest {
                    scope: UsageQueryScope::Me,
                    period,
                    bot: bot_id,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&raw)?);
                return Ok(());
            }
            let summary: UsageSummaryResult =
                serde_json::from_value(raw).context("cannot decode usage summary")?;
            print_usage_summary(&summary, false);
        }
        UsageCommand::Space { period, json } => {
            let raw = client::command(
                &credential,
                CommandCall::UsageSummary(UsageSummaryRequest {
                    scope: UsageQueryScope::Space,
                    period,
                    bot: None,
                }),
            )
            .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&raw)?);
                return Ok(());
            }
            let summary: UsageSummaryResult =
                serde_json::from_value(raw).context("cannot decode Space usage summary")?;
            print_usage_summary(&summary, true);
        }
    }
    Ok(())
}

pub(super) async fn quota(command: QuotaCommand) -> Result<()> {
    let credential = Credential::load()?;
    match command {
        QuotaCommand::Show { json } => {
            match client::command(&credential, CommandCall::SpaceQuotaGet).await {
                Ok(raw) => {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&raw)?);
                        return Ok(());
                    }
                    let view: SpaceQuotaGetResult =
                        serde_json::from_value(raw).context("cannot decode Space quota view")?;
                    print_space_quota(&view);
                }
                Err(_) => {
                    let raw = client::command(&credential, CommandCall::QuotaStatus).await?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&raw)?);
                        return Ok(());
                    }
                    let view: QuotaStatusResult =
                        serde_json::from_value(raw).context("cannot decode quota status")?;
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
            let raw = client::command(
                &credential,
                CommandCall::SpaceQuotaDefaultSet(SpaceQuotaDefaultSet {
                    monthly_limit_micro_usd,
                }),
            )
            .await?;
            let view: SpaceQuotaGetResult =
                serde_json::from_value(raw).context("cannot decode Space quota view")?;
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
            let raw = client::command(
                &credential,
                CommandCall::SpaceQuotaMemberSet(SpaceQuotaMemberSet {
                    user: user_id,
                    mode,
                    monthly_limit_micro_usd,
                }),
            )
            .await?;
            let view: SpaceQuotaGetResult =
                serde_json::from_value(raw).context("cannot decode Space quota view")?;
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
    let bots = client::command(credential, CommandCall::BotList).await?;
    let matching: Vec<_> = bots
        .as_array()
        .context("no Bots in the answer")?
        .iter()
        .filter(|bot| bot["name"].as_str() == Some(reference))
        .collect();
    match matching.as_slice() {
        [bot] => id_of(bot, "id"),
        [] => bail!("no Bot is named {reference:?}"),
        _ => bail!("Bot name {reference:?} is ambiguous; pass its Bot id"),
    }
}

async fn resolve_user(credential: &Credential, reference: &str) -> Result<Id> {
    if let Ok(id) = reference.parse::<Id>() {
        return Ok(id);
    }
    let users = client::command(credential, CommandCall::UserList).await?;
    let matching: Vec<_> = users
        .as_array()
        .context("no Users in the answer")?
        .iter()
        .filter(|user| user["display_name"].as_str() == Some(reference))
        .collect();
    match matching.as_slice() {
        [user] => id_of(user, "id"),
        [] => bail!("no User is named {reference:?}"),
        _ => {
            let names = matching
                .iter()
                .filter_map(|u| {
                    Some(format!(
                        "{} ({})",
                        text_of(u, "display_name").ok()?,
                        id_of(u, "id").ok()?
                    ))
                })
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

fn print_usage_summary(summary: &UsageSummaryResult, space_scope: bool) {
    println!(
        "{} Usage ({:?})",
        if space_scope { "Space" } else { "Personal" },
        summary.period
    );
    println!(
        "  Total cost:    {}",
        format_micro_usd(summary.total_cost_micro_usd)
    );
    if !space_scope {
        println!(
            "    Space-provided: {}  (Deployment: {}, Space: {})",
            format_micro_usd(summary.space_provided_cost_micro_usd),
            format_micro_usd(summary.deployment_cost_micro_usd),
            format_micro_usd(summary.space_owned_cost_micro_usd),
        );
        println!(
            "    Personal:       {}",
            format_micro_usd(summary.personal_cost_micro_usd)
        );
    } else {
        println!(
            "    Deployment: {}  Space Providers: {}",
            format_micro_usd(summary.deployment_cost_micro_usd),
            format_micro_usd(summary.space_owned_cost_micro_usd),
        );
    }
    println!(
        "  Cache savings: {}",
        format_micro_usd(summary.cache_savings_micro_usd)
    );
    println!(
        "  Tokens:        {}  (in {}, cache read {}, out {})",
        format_tokens(summary.usage.budgeted()),
        format_tokens(summary.usage.uncached_input),
        format_tokens(summary.usage.cache_read),
        format_tokens(summary.usage.output),
    );
    println!(
        "  Runs / Calls:  {} runs, {} calls",
        summary.run_count, summary.call_count
    );
    if summary.unpriced_calls > 0 {
        println!(
            "  Note:          {} call(s) lacked Model pricing and recorded $0.00.",
            summary.unpriced_calls
        );
    }
    if let Some(quota) = &summary.my_quota {
        let limit = quota
            .limit_micro_usd
            .map(format_micro_usd)
            .unwrap_or_else(|| "unlimited".to_owned());
        println!(
            "  Monthly quota ({}): {} / {} (resets {})",
            quota.month_key,
            format_micro_usd(quota.spent_micro_usd),
            limit,
            quota.resets_at
        );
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
        println!(
            "  Deployment credit: {} remaining ({} spent / {} granted) [{}]",
            format_micro_usd(credit.remaining_micro_usd),
            format_micro_usd(credit.spent_micro_usd),
            format_micro_usd(credit.granted_micro_usd),
            state
        );
    }
    if !summary.unpriced_space_models.is_empty() {
        println!(
            "  Warning: unpriced Space Models (blocked for Members with a monthly limit until priced or marked Free $0):"
        );
        for hint in &summary.unpriced_space_models {
            println!(
                "    - {} ({})",
                escape_text(&hint.model_name),
                escape_text(&hint.provider_name)
            );
        }
    }
    if !summary.by_member.is_empty() {
        println!("\nBy Member:");
        println!(
            "  {:<24} {:<8} {:<12} {:<12} {:<12}",
            "MEMBER", "ROLE", "PERIOD", "MONTH", "LIMIT"
        );
        for row in &summary.by_member {
            let limit = row
                .effective_limit_micro_usd
                .map(format_micro_usd)
                .unwrap_or_else(|| "unlimited".to_owned());
            println!(
                "  {:<24} {:<8} {:<12} {:<12} {:<12}",
                escape_text(&row.display_name),
                format!("{:?}", row.role).to_lowercase(),
                format_micro_usd(row.period_spent_micro_usd),
                format_micro_usd(row.month_spent_micro_usd),
                limit
            );
        }
    }
    if !summary.by_model.is_empty() {
        println!("\nBy Model:");
        println!(
            "  {:<12} {:<28} {:<8} {:<10} {:<12}",
            "SCOPE", "MODEL", "CALLS", "TOKENS", "COST"
        );
        for row in &summary.by_model {
            println!(
                "  {:<12} {:<28} {:<8} {:<10} {:<12}",
                row.provider_scope.as_str(),
                escape_text(&row.model_name),
                row.calls,
                format_tokens(row.usage.budgeted()),
                format_micro_usd(row.cost_micro_usd)
            );
        }
    }
    if !summary.by_bot.is_empty() {
        println!("\nBy Bot:");
        println!(
            "  {:<24} {:<8} {:<10} {:<12}",
            "BOT", "RUNS", "TOKENS", "COST"
        );
        for row in &summary.by_bot {
            let label = if row.deleted {
                format!("{} (deleted)", escape_text(&row.bot_name))
            } else {
                escape_text(&row.bot_name)
            };
            println!(
                "  {:<24} {:<8} {:<10} {:<12}",
                label,
                row.runs,
                format_tokens(row.usage.budgeted()),
                format_micro_usd(row.cost_micro_usd)
            );
        }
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
            "  Deployment credit:    {} remaining ({} spent / {} granted)",
            format_micro_usd(credit.remaining_micro_usd),
            format_micro_usd(credit.spent_micro_usd),
            format_micro_usd(credit.granted_micro_usd),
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
            "  Space Deployment credit: {} remaining ({} spent / {} granted)",
            format_micro_usd(credit.remaining_micro_usd),
            format_micro_usd(credit.spent_micro_usd),
            format_micro_usd(credit.granted_micro_usd),
        );
    }
}
