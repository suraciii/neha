//! Usage analytics and Space Member monthly quota commands.

use std::collections::HashMap;

use neha::id::Id;
use neha::surface::{
    MemberQuotaMode, QuotaStatusResult, SpaceQuotaDefaultSet, SpaceQuotaGetResult,
    SpaceQuotaMemberSet, UsageQueryScope, UsageSummaryRequest,
};

use super::authority::require_still_administers;
use crate::error::ApiError;
use crate::identity::Account;
use neha_record::billing::{
    StoredMemberQuota, StoredQuotaPolicy, UsageSummaryQuery, aggregate_usage_summary_from_sql,
    build_member_usage_rows, model_period_spend_by_member, period_start_micros,
    resolve_member_quota_status, unpriced_space_models,
};
use neha_record_sql::store::{MemberQuotaWrite, QuotaPolicyWrite};

use super::{AccountsEnv, Outcome, existing_outcome, json_error, replay_owned, store_error};

/// Wakes this Space's Hosted Computers because a Member's monthly limit moved.
///
/// A lowered cap, or a new override, can stop a running Computer at once; the
/// Worker manager re-checks admission instead of waiting for its next slice.
fn notify_member_limit_changed(context: &AccountsEnv<'_>) {
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        worker.notify_billing_change();
    }
}

async fn load_account_credit(
    context: &AccountsEnv<'_>,
    user_id: Id,
) -> Option<neha::surface::AccountCreditSummary> {
    let (space_id, delegated) = context.billing.delegated_models(context.core.space_id)?;
    let subject = match context.core.identity.delegated_subject(user_id).await {
        Ok(subject) => subject,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.subject_lookup_failed",
                %space_id,
                %user_id,
                error = %error,
                "cannot resolve delegated subject for Account Deployment credit summary"
            );
            return None;
        }
    };
    match delegated.account_credit(space_id, subject).await {
        Ok(credit) => credit,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.account_credit_read_failed",
                %space_id,
                error = %error,
                "cannot read Account Deployment credit summary"
            );
            None
        }
    }
}

/// Returns usage and cost analytics for either the caller (`personal`) or the
/// Space (`space`, Owner/Admin only, excluding all Personal Provider usage).
pub(super) async fn usage_summary(
    context: &AccountsEnv<'_>,
    account: &Account,
    arguments: UsageSummaryRequest,
) -> Result<Outcome, ApiError> {
    if arguments.scope == UsageQueryScope::Space && !account.is_admin {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin views Space-wide usage",
        ));
    }
    if arguments.scope == UsageQueryScope::Space
        && let Some(bot_id) = arguments.bot
    {
        let visible = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .bots
                .get(&bot_id)
                .is_some_and(|bot| bot.access.allows(bot.owner, account.id))
        };
        if !visible {
            return Err(ApiError::not_found("no such Bot"));
        }
    }
    let now = context.core.expiry.clock().now();
    let since = period_start_micros(arguments.period, now);
    let multi_space = context
        .billing
        .delegated_models(context.core.space_id)
        .is_some();
    let include_space_compute = !multi_space;
    let (user_filter, exclude_personal, exclude_deployment, include_compute) = match arguments.scope
    {
        UsageQueryScope::Me => (
            Some(account.id),
            false,
            false,
            arguments.kind.includes_compute(),
        ),
        UsageQueryScope::Space => (
            None,
            true,
            multi_space,
            arguments.kind.includes_compute() && include_space_compute,
        ),
    };
    let ledger = context.core.store.usage();
    let aggregates = ledger
        .usage_summary_aggregates(UsageSummaryQuery {
            acting_user: user_filter,
            since_micros: since,
            exclude_personal,
            exclude_deployment,
            bot: arguments.bot,
            include_model: arguments.kind.includes_model(),
            include_compute,
            include_member_breakdown: arguments.scope == UsageQueryScope::Space,
        })
        .await
        .map_err(store_error)?;
    let compute_policy = match context.computers.compute_meter {
        Some(meter) => meter.policy().await,
        None => neha::usage::ComputePolicy::free(),
    };
    let policy = ledger.quota_policy().await.map_err(store_error)?;
    let member_overrides = ledger.member_quotas().await.map_err(store_error)?;
    let month_key = now.utc_month_key();
    let month_spend_by_member = if arguments.scope == UsageQueryScope::Space {
        ledger
            .all_members_month_space_spend(month_key, include_space_compute)
            .await
            .map_err(store_error)?
    } else {
        let spent = ledger
            .member_month_space_spend(account.id, month_key, include_space_compute)
            .await
            .map_err(store_error)?;
        HashMap::from([(account.id, spent)])
    };
    let my_spent = month_spend_by_member.get(&account.id).copied().unwrap_or(0);
    let my_override = member_overrides
        .iter()
        .find(|row| row.user_id == account.id);
    let my_quota = Some(resolve_member_quota_status(
        now,
        &policy,
        my_override,
        my_spent,
    ));
    let deployment_credit = if arguments.scope == UsageQueryScope::Me {
        load_account_credit(context, account.id).await
    } else {
        None
    };

    // Match provider_list visibility without a catalog lookup for local-only
    // bills. If the catalog is unavailable, keep the snapshots but omit ids.
    let hosted = if aggregates
        .model
        .as_ref()
        .is_some_and(|model| model.deployment_calls > 0)
    {
        crate::model::deployment::load_deployment_catalog(
            context.billing.delegated_models(context.core.space_id),
            Some((context.core.identity, account.id)),
        )
        .await
    } else {
        None
    };
    let mut result = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        aggregate_usage_summary_from_sql(
            arguments.scope,
            arguments.period,
            arguments.kind,
            account.id,
            &aggregates,
            &state,
            hosted
                .as_ref()
                .map_or(&[], |catalog| catalog.providers.as_slice()),
            &policy,
            &member_overrides,
            &month_spend_by_member,
            my_quota,
            deployment_credit,
            compute_policy,
            now,
        )
    };
    result.compute_billed_in_credits = Some(multi_space);
    Outcome::read(result)
}

/// Returns the caller's lightweight quota status and Space Deployment credit summary.
pub(super) async fn quota_status(
    context: &AccountsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let now = context.core.expiry.clock().now();
    let month_key = now.utc_month_key();
    let ledger = context.core.store.usage();
    let policy = ledger.quota_policy().await.map_err(store_error)?;
    let overrides = ledger.member_quotas().await.map_err(store_error)?;
    let include_compute = context
        .billing
        .delegated_models(context.core.space_id)
        .is_none();
    let spent = ledger
        .member_month_space_spend(account.id, month_key, include_compute)
        .await
        .map_err(store_error)?;
    let my_quota = resolve_member_quota_status(
        now,
        &policy,
        overrides.iter().find(|row| row.user_id == account.id),
        spent,
    );
    let deployment_credit = load_account_credit(context, account.id).await;
    let allow_personal_providers = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .allow_personal_providers();
    let hosted_compute_paused = match context.computers.compute_meter {
        Some(meter) => meter.policy().await.paused,
        None => false,
    };
    let result = QuotaStatusResult {
        member: my_quota,
        deployment_credit,
        allow_personal_providers,
        hosted_compute_paused,
    };
    Outcome::read(result)
}

async fn build_space_quota_result(
    context: &AccountsEnv<'_>,
    policy: &StoredQuotaPolicy,
    overrides: &[StoredMemberQuota],
) -> Result<SpaceQuotaGetResult, ApiError> {
    let now = context.core.expiry.clock().now();
    let month_key = now.utc_month_key();
    let include_compute = context
        .billing
        .delegated_models(context.core.space_id)
        .is_none();
    let ledger = context.core.store.usage();
    let month_spend = ledger
        .all_members_month_space_spend(month_key.clone(), include_compute)
        .await
        .map_err(store_error)?;
    let compute_by_member = if include_compute {
        ledger
            .compute_totals_by_member(Some(now.utc_month_start().as_microseconds()))
            .await
            .map_err(store_error)?
    } else {
        HashMap::new()
    };
    let period_map = model_period_spend_by_member(&month_spend, &compute_by_member);
    let deployment_credit = None;
    let (mut members, unpriced) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            build_member_usage_rows(
                &state,
                policy,
                overrides,
                &month_spend,
                &compute_by_member,
                &period_map,
                now,
            ),
            unpriced_space_models(&state),
        )
    };
    // The Quota editor lists only current Members. A departed Member's spend
    // stays in the period report, but there is no roster row to edit.
    members.retain(|row| row.former.is_none());
    Ok(SpaceQuotaGetResult {
        default_monthly_limit_micro_usd: policy.default_monthly_limit_micro_usd,
        month_key,
        resets_at: now.utc_next_month_start(),
        members,
        deployment_credit,
        unpriced_space_models: unpriced,
    })
}

/// Returns the Space's monthly quota policy, per-Member overrides, and Space credit status.
pub(super) async fn space_quota_get(
    context: &AccountsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    if !account.is_admin {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin views Space quota settings",
        ));
    }
    let ledger = context.core.store.usage();
    let policy = ledger.quota_policy().await.map_err(store_error)?;
    let overrides = ledger.member_quotas().await.map_err(store_error)?;
    let result = build_space_quota_result(context, &policy, &overrides).await?;
    Outcome::read(result)
}

/// Sets or clears the Space's default monthly Member spend limit (Space Owner only).
pub(super) async fn space_quota_default_set(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SpaceQuotaDefaultSet,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let owns = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .get(&account.id)
        .is_some_and(|user| user.role.owns());
    if !owns {
        return Err(ApiError::forbidden(
            "only the Space Owner sets the default monthly Member limit",
        ));
    }
    let updated_at = context.core.expiry.clock().now().as_microseconds();
    let ledger = context.core.store.usage();
    let mut policy = ledger.quota_policy().await.map_err(store_error)?;
    policy.default_monthly_limit_micro_usd = arguments.monthly_limit_micro_usd;
    policy.updated_at = updated_at;
    policy.updated_by = Some(account.id);
    let overrides = ledger.member_quotas().await.map_err(store_error)?;
    let quota_result = build_space_quota_result(context, &policy, &overrides).await?;
    let result = serde_json::to_value(quota_result).map_err(json_error)?;
    if let Some(record) = ledger
        .set_quota_policy_with_command(
            QuotaPolicyWrite::SetDefaultMonthlyLimit {
                monthly_limit_micro_usd: arguments.monthly_limit_micro_usd,
                updated_at,
                updated_by: Some(account.id),
            },
            command_id,
            fingerprint,
            account.id,
            result.clone(),
        )
        .await
        .map_err(store_error)?
    {
        return existing_outcome(context.core.store, command_id, record).await;
    }
    notify_member_limit_changed(context);
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Sets or clears one Member's monthly limit override.
/// Space Owners may edit any User; Space Admins may edit Members only.
pub(super) async fn space_quota_member_set(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: SpaceQuotaMemberSet,
) -> Result<Outcome, ApiError> {
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin changes Member spending limits",
    )?;
    let (caller_owns, target_administers) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let caller_owns = state
            .users
            .get(&account.id)
            .is_some_and(|user| user.role.owns());
        let target = state
            .users
            .get(&arguments.user)
            .ok_or_else(|| ApiError::not_found("no such User"))?;
        (caller_owns, target.role.administers())
    };
    if !caller_owns && target_administers {
        return Err(ApiError::forbidden(
            "only the Space Owner changes an Owner's or Admin's monthly limit",
        ));
    }
    let now = context.core.expiry.clock().now().as_microseconds();
    let write = match arguments.mode {
        MemberQuotaMode::Default => MemberQuotaWrite::Delete {
            user: arguments.user,
        },
        MemberQuotaMode::Unlimited => MemberQuotaWrite::Upsert(StoredMemberQuota {
            user_id: arguments.user,
            mode: MemberQuotaMode::Unlimited,
            monthly_limit_micro_usd: None,
            updated_at: now,
            updated_by: account.id,
        }),
        MemberQuotaMode::Custom => {
            let Some(limit) = arguments.monthly_limit_micro_usd else {
                return Err(ApiError::invalid_argument(
                    "a custom Member limit requires a monthly_limit_micro_usd value",
                ));
            };
            MemberQuotaWrite::Upsert(StoredMemberQuota {
                user_id: arguments.user,
                mode: MemberQuotaMode::Custom,
                monthly_limit_micro_usd: Some(limit),
                updated_at: now,
                updated_by: account.id,
            })
        }
    };
    let ledger = context.core.store.usage();
    let policy = ledger.quota_policy().await.map_err(store_error)?;
    let mut overrides = ledger.member_quotas().await.map_err(store_error)?;
    overrides.retain(|row| row.user_id != arguments.user);
    if let MemberQuotaWrite::Upsert(ref quota) = write {
        overrides.push(quota.clone());
    }
    let quota_result = build_space_quota_result(context, &policy, &overrides).await?;
    let result = serde_json::to_value(quota_result).map_err(json_error)?;
    if let Some(record) = ledger
        .set_member_quota_with_command(write, command_id, fingerprint, account.id, result.clone())
        .await
        .map_err(store_error)?
    {
        return existing_outcome(context.core.store, command_id, record).await;
    }
    notify_member_limit_changed(context);
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
