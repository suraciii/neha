//! Replay of deferred Deployment and Hosted Compute usage debits, and the
//! per-Space markers that track which Spaces still hold unsynced rows.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use neha::id::Id;
use neha::time::Timestamp;

use super::{
    BillingNotifier, ComputeBillingScope, ComputeUsageDebit, DelegatedModels, DeploymentUsageDebit,
    SubjectResolver,
};
use crate::store::RecordBackend;

/// Tracks Spaces whose Deployment usage debits were deferred so each Space
/// reconciles its own unsynced rows independently on its next Deployment call.
static UNSYNCED_DEPLOYMENT_SPACES: LazyLock<Mutex<HashSet<Id>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

pub fn mark_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.insert(space_id);
}

pub fn has_space_unsynced(space_id: Id) -> bool {
    let set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.contains(&space_id)
}

pub fn clear_space_unsynced(space_id: Id) {
    let mut set = UNSYNCED_DEPLOYMENT_SPACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set.remove(&space_id);
}

/// Replays every deferred Deployment debit for one Space: both the Model usage
/// ledger and the Hosted Compute usage ledger.
///
/// A Space restarts with its in-memory deferred markers empty, so each seam
/// (Model quota admission, Hosted Compute admission) must replay whichever
/// family it did not write itself. Both replays are idempotent.
pub async fn reconcile_all_unsynced_deployment_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    subjects: Option<&dyn SubjectResolver>,
    worker_runtime: Option<&dyn BillingNotifier>,
) {
    reconcile_unsynced_deployment_usage(store, delegated, space_id, subjects, worker_runtime).await;
    reconcile_unsynced_compute_usage(store, delegated, space_id, subjects).await;
}

/// Replays any Deployment usage ledger rows whose Control Plane debit had to be deferred.
pub async fn reconcile_unsynced_deployment_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    subjects: Option<&dyn SubjectResolver>,
    worker_runtime: Option<&dyn BillingNotifier>,
) {
    let rows = match store.unsynced_deployment_usage().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.reconcile_read_failed",
                %space_id,
                error = %error,
                "cannot read unsynced Deployment usage rows"
            );
            return;
        }
    };
    if rows.is_empty() {
        clear_space_unsynced(space_id);
        return;
    }
    let catalog_models: HashMap<(Id, String), Id> = delegated
        .catalog(space_id, None)
        .await
        .ok()
        .map(|catalog| {
            catalog
                .models
                .into_iter()
                .map(|model| ((model.provider, model.name), model.id))
                .collect()
        })
        .unwrap_or_default();
    let mut subject_cache: HashMap<Id, Option<String>> = HashMap::new();
    let mut all_synced = true;
    for row in rows {
        let subject = if let Some(cached) = subject_cache.get(&row.acting_user_id) {
            cached.clone()
        } else {
            let resolved = match subjects {
                Some(resolver) => match resolver.subject_for_user(row.acting_user_id).await {
                    Ok(subject) => subject,
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.reconcile_subject_lookup_failed",
                            %space_id,
                            user_id = %row.acting_user_id,
                            error = %error,
                            "deferring Deployment debit replay because delegated subject lookup failed"
                        );
                        all_synced = false;
                        continue;
                    }
                },
                None => None,
            };
            subject_cache.insert(row.acting_user_id, resolved.clone());
            resolved
        };
        let model_id = catalog_models
            .get(&(row.provider_id, row.model_name.clone()))
            .copied();
        let debit = DeploymentUsageDebit {
            idempotency_key: format!("{space_id}:{}", row.idempotency_key),
            space_id,
            subject,
            provider_id: row.provider_id,
            model_id,
            model_name: row.model_name,
            usage: row.usage,
            cost_micro_usd: row.cost_micro_usd,
            cache_savings_micro_usd: row.cache_savings_micro_usd,
            created_at: row.created_at,
            month_key: row.month_key,
            day_key: row.day_key,
        };
        if delegated.record_debit(debit).await.is_ok() {
            if store.mark_deployment_usage_synced(row.id).await.is_err() {
                all_synced = false;
            }
            // The replay may be the debit that exhausts this User's Account
            // credit, so their running Hosted Computers must re-check at once.
            if let Some(worker) = worker_runtime {
                worker.notify_owner_billing_change(row.acting_user_id);
            }
        } else {
            all_synced = false;
        }
    }
    if all_synced {
        clear_space_unsynced(space_id);
    }
}

/// Replays Hosted Compute ledger rows whose Control Plane debit was deferred.
pub async fn reconcile_unsynced_compute_usage(
    store: &dyn RecordBackend,
    delegated: &Arc<dyn DelegatedModels>,
    space_id: Id,
    subjects: Option<&dyn SubjectResolver>,
) {
    let rows = match store.unsynced_compute_usage().await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.compute_reconcile_read_failed",
                %space_id,
                error = %error,
                "cannot read unsynced Hosted Compute usage rows"
            );
            return;
        }
    };
    let mut subject_cache: HashMap<Id, Option<String>> = HashMap::new();
    for row in rows {
        if row.billing_scope != ComputeBillingScope::Deployment {
            continue;
        }
        let subject = if let Some(cached) = subject_cache.get(&row.owner_user_id) {
            cached.clone()
        } else {
            let resolved = match subjects {
                Some(resolver) => match resolver.subject_for_user(row.owner_user_id).await {
                    Ok(subject) => subject,
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.compute_reconcile_subject_lookup_failed",
                            %space_id,
                            user_id = %row.owner_user_id,
                            error = %error,
                            "deferring Hosted Compute debit replay because delegated subject lookup failed"
                        );
                        continue;
                    }
                },
                None => None,
            };
            subject_cache.insert(row.owner_user_id, resolved.clone());
            resolved
        };
        let debit = ComputeUsageDebit {
            idempotency_key: row.idempotency_key,
            space_id,
            subject,
            computer_id: row.computer_id,
            session_id: row.session_id,
            slice_index: row.slice_index,
            duration_seconds: row.duration_seconds,
            rate_micro_usd_per_hour: row.rate_micro_usd_per_hour,
            cost_micro_usd: row.cost_micro_usd,
            created_at: row.created_at,
            month_key: row.month_key,
            day_key: row.day_key,
        };
        match delegated.record_compute_debit(debit).await {
            Ok(_) => {
                if let Err(error) = store.mark_compute_usage_synced(row.id).await {
                    tracing::warn!(
                        target: "neha::billing",
                        event = "billing.compute_reconcile_mark_failed",
                        %space_id,
                        error = %error,
                        "cannot mark a reconciled Hosted Compute row as synced"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.compute_debit_deferred",
                    %space_id,
                    error = %error,
                    "deferred Hosted Compute credit debit; will reconcile idempotently"
                );
            }
        }
    }
}

/// Fills caller-scoped cost totals on one or more `BotUsage` summaries from `usage_records`.
pub async fn fill_bot_usage_costs(
    store: &dyn RecordBackend,
    acting_user: Id,
    bot_filter: Option<Id>,
    now: Timestamp,
    usages: &mut HashMap<Id, crate::state::BotUsage>,
) {
    let Ok(costs) = store
        .bot_usage_costs(acting_user, bot_filter, now.as_microseconds())
        .await
    else {
        return;
    };
    for (bot_id, totals) in costs {
        let entry = usages.entry(bot_id).or_default();
        entry.total_cost_micro_usd = entry
            .total_cost_micro_usd
            .saturating_add(totals.total_cost_micro_usd);
        entry.cache_savings_micro_usd = entry
            .cache_savings_micro_usd
            .saturating_add(totals.cache_savings_micro_usd);
        entry.last_30_days_cost_micro_usd = entry
            .last_30_days_cost_micro_usd
            .saturating_add(totals.last_30_days_cost_micro_usd);
        entry.last_7_days_cost_micro_usd = entry
            .last_7_days_cost_micro_usd
            .saturating_add(totals.last_7_days_cost_micro_usd);
        if totals.total_deployment_cost_micro_usd > 0 {
            entry.total_deployment_cost_micro_usd = Some(
                entry
                    .total_deployment_cost_micro_usd
                    .unwrap_or(0)
                    .saturating_add(totals.total_deployment_cost_micro_usd),
            );
        }
        if totals.last_30_days_deployment_cost_micro_usd > 0 {
            entry.last_30_days_deployment_cost_micro_usd = Some(
                entry
                    .last_30_days_deployment_cost_micro_usd
                    .unwrap_or(0)
                    .saturating_add(totals.last_30_days_deployment_cost_micro_usd),
            );
        }
        if totals.last_7_days_deployment_cost_micro_usd > 0 {
            entry.last_7_days_deployment_cost_micro_usd = Some(
                entry
                    .last_7_days_deployment_cost_micro_usd
                    .unwrap_or(0)
                    .saturating_add(totals.last_7_days_deployment_cost_micro_usd),
            );
        }
    }
}
