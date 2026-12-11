//! The `neha usage` and `neha quota` command families.

use anyhow::{Result, bail};
use clap::Subcommand;
use neha::id::Id;
use neha::surface::{
    CommandCall, MemberQuotaMode, QuotaStatusResult, SpaceQuotaDefaultSet, SpaceQuotaGetResult,
    SpaceQuotaMemberSet, UsagePeriod, UsageQueryScope, UsageSummaryRequest, UsageSummaryResult,
};
use neha::usage::{UsageKindFilter, format_micro_usd, parse_usd_to_micro_usd};

use super::{compute_usage_text, escape_text, format_duration};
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
    let users: Vec<neha_space::state::UserView> =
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
    let mut out = format!(
        "{} Usage ({:?})\n  Total cost:    {}\n",
        if space_scope { "Space" } else { "Personal" },
        summary.period,
        format_micro_usd(summary.total_cost_micro_usd)
    );
    // The split only earns its line once Hosted Compute contributes; a
    // Models-only report would otherwise repeat the total.
    if show_compute && (summary.compute_cost_micro_usd > 0 || summary.compute_sessions > 0) {
        if show_models {
            out.push_str(&format!(
                "    Models {} · Computers {}\n",
                format_micro_usd(summary.model_cost_micro_usd),
                format_micro_usd(summary.compute_cost_micro_usd)
            ));
        } else {
            out.push_str(&format!(
                "    Computers {}\n",
                format_micro_usd(summary.compute_cost_micro_usd)
            ));
        }
    }
    if show_models {
        if space_scope {
            out.push_str(&format!(
                "    Deployment: {}  Space Providers: {}\n",
                format_micro_usd(summary.deployment_cost_micro_usd),
                format_micro_usd(summary.space_owned_cost_micro_usd),
            ));
        } else {
            out.push_str(&format!(
                "    Space-provided: {}  (Deployment: {}, Space: {})\n",
                format_micro_usd(summary.space_provided_cost_micro_usd),
                format_micro_usd(summary.deployment_cost_micro_usd),
                format_micro_usd(summary.space_owned_cost_micro_usd),
            ));
            out.push_str(&format!(
                "    Personal:       {}\n",
                format_micro_usd(summary.personal_cost_micro_usd)
            ));
        }
        out.push_str(&format!(
            "  Cache savings: {}\n",
            format_micro_usd(summary.cache_savings_micro_usd)
        ));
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
                "  Note:          {} call(s) lacked Model pricing and recorded $0.00.\n",
                summary.unpriced_calls
            ));
        }
    }
    if show_compute && (has_compute || kind == UsageKind::Compute) {
        let cost =
            (summary.compute_rate_micro_usd_per_hour > 0).then_some(summary.compute_cost_micro_usd);
        out.push_str(&format!(
            "  Hosted Compute: {}\n",
            compute_usage_text(summary.compute_seconds, summary.compute_sessions, cost)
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
            "  Deployment credit: {} remaining ({} spent / {} granted) [{}]\n",
            format_micro_usd(credit.remaining_micro_usd),
            format_micro_usd(credit.spent_micro_usd),
            format_micro_usd(credit.granted_micro_usd),
            state
        ));
        // The credit is one balance: this split only finds the figure again
        // once Hosted Compute has spent some of it.
        if credit.compute_spent_micro_usd > 0 {
            out.push_str(&format!(
                "    Models {} · Computers {}\n",
                format_micro_usd(credit.model_spent_micro_usd),
                format_micro_usd(credit.compute_spent_micro_usd)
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
                escape_text(&hint.provider_name)
            ));
        }
    }
    if !summary.by_member.is_empty() {
        out.push_str("\nBy Member:\n");
        match kind {
            UsageKind::All => {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<12} {:<12} {:<12} {:<12} {:<12}\n",
                    "MEMBER", "ROLE", "MODELS", "COMPUTERS", "TOTAL", "MONTH", "LIMIT"
                ));
                for row in &summary.by_member {
                    out.push_str(&format!(
                        "  {:<24} {:<8} {:<12} {:<12} {:<12} {:<12} {:<12}\n",
                        escape_text(&row.display_name),
                        format!("{:?}", row.role).to_lowercase(),
                        format_micro_usd(
                            row.period_spent_micro_usd
                                .saturating_sub(row.compute_cost_micro_usd)
                        ),
                        format_micro_usd(row.compute_cost_micro_usd),
                        format_micro_usd(row.period_spent_micro_usd),
                        format_micro_usd(row.month_spent_micro_usd),
                        member_limit(row),
                    ));
                }
            }
            UsageKind::Model => {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                    "MEMBER", "ROLE", "MODELS", "MONTH", "LIMIT"
                ));
                for row in &summary.by_member {
                    out.push_str(&format!(
                        "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                        escape_text(&row.display_name),
                        format!("{:?}", row.role).to_lowercase(),
                        format_micro_usd(
                            row.period_spent_micro_usd
                                .saturating_sub(row.compute_cost_micro_usd)
                        ),
                        format_micro_usd(row.month_spent_micro_usd),
                        member_limit(row),
                    ));
                }
            }
            UsageKind::Compute => {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                    "MEMBER", "ROLE", "COMPUTERS", "MONTH", "LIMIT"
                ));
                for row in &summary.by_member {
                    out.push_str(&format!(
                        "  {:<24} {:<8} {:<12} {:<12} {:<12}\n",
                        escape_text(&row.display_name),
                        format!("{:?}", row.role).to_lowercase(),
                        format_micro_usd(row.compute_cost_micro_usd),
                        format_micro_usd(row.month_spent_micro_usd),
                        member_limit(row),
                    ));
                }
            }
        }
    }
    if show_models && !summary.by_model.is_empty() {
        out.push_str("\nBy Model:\n");
        out.push_str(&format!(
            "  {:<12} {:<28} {:<8} {:<10} {:<12}\n",
            "SCOPE", "MODEL", "CALLS", "TOKENS", "COST"
        ));
        for row in &summary.by_model {
            out.push_str(&format!(
                "  {:<12} {:<28} {:<8} {:<10} {:<12}\n",
                row.provider_scope.as_str(),
                escape_text(&row.model_name),
                row.calls,
                format_tokens(row.usage.budgeted()),
                format_micro_usd(row.cost_micro_usd)
            ));
        }
    }
    if show_models && !summary.by_bot.is_empty() {
        out.push_str("\nBy Bot:\n");
        out.push_str(&format!(
            "  {:<24} {:<8} {:<10} {:<12}\n",
            "BOT", "RUNS", "TOKENS", "COST"
        ));
        for row in &summary.by_bot {
            let label = if row.deleted {
                format!("{} (deleted)", escape_text(&row.bot_name))
            } else {
                escape_text(&row.bot_name)
            };
            out.push_str(&format!(
                "  {:<24} {:<8} {:<10} {:<12}\n",
                label,
                row.runs,
                format_tokens(row.usage.budgeted()),
                format_micro_usd(row.cost_micro_usd)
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
            out.push_str(&format!(
                "  {:<14} {:<8} {:<10} {:<12}\n",
                row.kind.as_str(),
                row.calls,
                format_tokens(row.usage.budgeted()),
                format_micro_usd(row.cost_micro_usd)
            ));
        }
    }
    if show_compute && !summary.by_computer.is_empty() {
        out.push_str("\nBy Computer:\n");
        // A Member's own report cannot own another Member's Computer, so only
        // the Space report has an Owner column to name.
        if space_scope {
            out.push_str(&format!(
                "  {:<24} {:<20} {:<8} {:<10} {:<8} {:<12}\n",
                "COMPUTER", "OWNER", "DEFAULT", "RUNTIME", "SESSIONS", "COST"
            ));
        } else {
            out.push_str(&format!(
                "  {:<24} {:<8} {:<10} {:<8} {:<12}\n",
                "COMPUTER", "DEFAULT", "RUNTIME", "SESSIONS", "COST"
            ));
        }
        for row in &summary.by_computer {
            let label = if row.deleted {
                format!("{} (deleted)", escape_text(&row.computer_name))
            } else {
                escape_text(&row.computer_name)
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
                    format_micro_usd(row.cost_micro_usd),
                ));
            } else {
                out.push_str(&format!(
                    "  {:<24} {:<8} {:<10} {:<8} {:<12}\n",
                    label,
                    if row.is_default { "yes" } else { "-" },
                    format_duration(row.seconds),
                    row.sessions,
                    format_micro_usd(row.cost_micro_usd),
                ));
            }
        }
    }
    out
}

/// Formats one Member's effective monthly limit, naming the unlimited case.
fn member_limit(row: &neha::surface::MemberUsageRow) -> String {
    row.effective_limit_micro_usd
        .map(format_micro_usd)
        .unwrap_or_else(|| "unlimited".to_owned())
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

#[cfg(test)]
mod tests {
    use neha::surface::UsageSummaryResult;
    use serde_json::json;

    use super::{UsageKind, usage_summary_text};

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
        assert!(all.contains("Models $1.00 · Computers $4.20"), "{all}");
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
        assert!(member.contains("$1.00"), "{member}");
        assert!(member.contains("$4.00"), "{member}");
        assert!(member.contains("$5.00"), "{member}");
        assert!(member.contains("$20.00"), "{member}");
        assert!(
            report.contains("    Models $1.00 · Computers $4.00"),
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
}
