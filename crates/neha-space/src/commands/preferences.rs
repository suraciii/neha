//! The caller's recorded sending preferences.
//!
//! A preference is the User's own: it changes how that User's next Message
//! behaves while its Bot's Run works, and it never changes another User's
//! send. The record is authoritative, so a second device reads the same value.

use neha::id::Id;
use neha::record::{ApprovalMode, Author, EventDraft, EventKind, InFlightMode};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{ModelView, ProviderView};
use neha_space_api::responses::{
    EffectiveReviewModel, PreferenceApprovalModeSetResult, PreferenceListResult,
    PreferenceSetResult, ReviewModelSource, SpaceReviewModelSetResult,
};

use super::authority::require_still_administers;
use super::{Outcome, PreferencesEnv, append, json_error, recorded_outcome, replay_owned};

/// Reads the caller's sending preferences.
pub(super) async fn preference_list(
    context: &PreferencesEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let (mode, approval_mode, approval_exceptions) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.in_flight_mode(account.id),
            state.approval_mode(account.id),
            state.approval_exceptions_of(account.id),
        )
    };
    let resolution = crate::commands::bot_ports::ReviewSource {
        state: context.core.state,
        approvals: &context.core.config.approvals,
        secrets: context.secrets.provider_keys,
        store: context.core.store,
        identity: context.core.identity,
        deployment: context.billing.delegated_models(context.core.space_id),
        catalog: None,
    }
    .resolve(account.id)
    .await;
    let auto_review_available = resolution.target.is_some();
    let review_model_configured = resolution.configured;
    let review_model_effective = resolution.effective.map(|effective| EffectiveReviewModel {
        id: effective.id,
        name: effective.name,
        source: match effective.source {
            neha_bot::run::auto_review::ReviewModelSource::Space => ReviewModelSource::Space,
            neha_bot::run::auto_review::ReviewModelSource::Config => ReviewModelSource::Config,
            neha_bot::run::auto_review::ReviewModelSource::Default => ReviewModelSource::Default,
            neha_bot::run::auto_review::ReviewModelSource::Personal => ReviewModelSource::Personal,
        },
    });
    Outcome::read(PreferenceListResult {
        in_flight_mode: mode,
        approval_mode,
        approval_exceptions,
        auto_review_available,
        review_model_configured,
        review_model_effective,
    })
}

/// Checks that one Model can be the Space's review Model.
fn check_review_model(model: &ModelView, provider: &ProviderView) -> Result<(), ApiError> {
    if crate::model::personal::is_personal(model, provider) {
        return Err(ApiError::invalid_argument(
            "a Personal Model cannot be the Space's review Model",
        ));
    }
    if provider.enabled == Some(false) {
        return Err(ApiError::invalid_argument(
            "a paused Provider cannot hold the Space's review Model",
        ));
    }
    if model
        .overrides
        .as_ref()
        .and_then(|overrides| overrides.enabled)
        == Some(false)
    {
        return Err(ApiError::invalid_argument(
            "a paused Model cannot be the Space's review Model",
        ));
    }
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Model cannot call tools, so Auto review cannot use it",
        ));
    }
    if serde_json::from_value::<neha::surface::ProviderProtocol>(json!(provider.protocol)).is_err()
    {
        return Err(ApiError::invalid_argument(
            "the Model's Provider speaks no known protocol",
        ));
    }

    Ok(())
}

/// Checks that `model` names a usable Space or Deployment Model.
async fn validate_review_model(context: &PreferencesEnv<'_>, model: Id) -> Result<(), ApiError> {
    let known = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(selected) = state.models.get(&model) {
            let provider = state
                .providers
                .get(&selected.provider)
                .ok_or_else(|| ApiError::invalid_argument("the chosen Model has no Provider"))?;
            check_review_model(selected, provider)?;
            true
        } else {
            false
        }
    };
    if known {
        return Ok(());
    }
    let deployment = crate::model::deployment::try_load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        None,
    )
    .await?;
    let Some(catalog) = deployment else {
        return Err(ApiError::not_found("no such Model"));
    };
    let selected = catalog
        .models
        .iter()
        .find(|candidate| candidate.id == model)
        .ok_or_else(|| ApiError::not_found("no such Model"))?;
    let provider = catalog
        .providers
        .iter()
        .find(|candidate| candidate.id == selected.provider)
        .ok_or_else(|| ApiError::invalid_argument("the chosen Model has no Provider"))?;
    check_review_model(selected, provider)
}

/// Chooses the Model Auto review calls for the Space, or clears the choice.
pub(super) async fn space_review_model_set(
    context: &PreferencesEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Option<Id>,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Role changes take this lock too, so an Admin's demotion cannot land
    // between the check and the append: the projection must accept what the
    // command writes.
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin chooses the Space's review Model",
    )?;
    if let Some(model) = model {
        validate_review_model(context, model).await?;
    }
    let result = serde_json::to_value(SpaceReviewModelSetResult { model }).map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::SpaceReviewModel,
            Author::User(account.id),
            json!({"model": model}),
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes how the caller's next Message behaves while its Bot's Run works.
pub(super) async fn preference_set(
    context: &PreferencesEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    in_flight_mode: InFlightMode,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let result = serde_json::to_value(PreferenceSetResult {
        user: account.id,
        in_flight_mode,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::UserInFlightMode,
            Author::User(account.id),
            json!({"user": account.id, "in_flight_mode": in_flight_mode}),
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Changes how often the caller's Bots ask before acting.
pub(super) async fn preference_set_approval_mode(
    context: &PreferencesEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    approval_mode: ApprovalMode,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let result = serde_json::to_value(PreferenceApprovalModeSetResult {
        user: account.id,
        approval_mode,
    })
    .map_err(json_error)?;
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::UserApprovalMode,
            Author::User(account.id),
            json!({"user": account.id, "approval_mode": approval_mode}),
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}
