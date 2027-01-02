//! Read-only context-window composition for one Run.

use neha::id::Id;
use neha::surface::{RunContextBreakdown, RunContextResult};
use neha_bot::run::context_breakdown::estimate_context_parts;

use crate::commands::{Outcome, RunsEnv, store_error};
use crate::error::ApiError;
use crate::identity::Account;

use super::read::{ensure_resolved_readable, resolve_run};

/// Reads one Run's current context composition.
///
/// The handler reuses the Run reader's authorization, resolves the Model
/// limit from the Run's stored metadata against the Bot's bound Model, the
/// visible Space and Personal Models, and the Deployment catalog, then
/// estimates the four parts read-only. Incomplete or ambiguous data returns
/// `context: None`, which the client hides entirely.
pub(crate) async fn run_context(
    context: &RunsEnv<'_>,
    account: &Account,
    run: Id,
) -> Result<Outcome, ApiError> {
    // The Run reader owns access: an account the Run does not act for gets
    // `not_found`, and a Run in an unreadable Conversation is refused too.
    let resolved = resolve_run(context, account, run).await?;
    let run_view = resolved.run().clone();
    let metadata = match resolved.metadata() {
        Some(metadata) => Some(metadata.clone()),
        None => context
            .core
            .store
            .run_metadata(&[run])
            .await
            .map_err(store_error)?
            .remove(&run),
    };
    let deployment = crate::model::deployment::load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        Some((context.core.identity, account.id)),
    )
    .await;
    let deployment_models = deployment.map(|catalog| catalog.models).unwrap_or_default();
    let hosted_computer_availability = super::execution::hosted_computer_availability_for_run(
        context.computers.worker.map(|worker| worker.as_ref()),
        context.core.state,
        &run_view,
    );
    let breakdown = estimate_context_parts(
        context.core.store,
        context.core.state,
        &run_view,
        metadata.as_ref(),
        &deployment_models,
        hosted_computer_availability,
    )
    .await;
    ensure_resolved_readable(context.core.state, account.id, &resolved)?;
    let result = RunContextResult {
        run,
        context: breakdown.map(|breakdown| RunContextBreakdown {
            step: breakdown.step,
            used: breakdown.used,
            limit: breakdown.limit,
            fixed: breakdown.fixed,
            memory: breakdown.memory,
            conversation: breakdown.conversation,
            actions: breakdown.actions,
        }),
    };
    let outcome = Outcome::read(result)?;
    crate::commands::ensure_result_size(&outcome.result, "a run context exceeds one frame")?;
    Ok(outcome)
}
