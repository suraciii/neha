//! The effective default Model and the Deployment catalog read.
//!
//! These helpers live in the Model subsystem because both Auto review
//! (`neha-bot`) and the command handlers (Tier 3) resolve the same effective
//! default Model.

use std::sync::Arc;

use neha::id::Id;

use crate::error::ApiError;
use crate::seam::DeploymentModelCatalog;
use neha_record::state::{ModelView, State};

/// Returns whether a Deployment Model can serve as an Auto review default.
///
/// A paused Model, a Model that cannot call tools, and a Model whose provider
/// is paused are skipped so review resolution falls through to the next layer.
fn review_model_available(catalog: &DeploymentModelCatalog, model: &ModelView) -> bool {
    !model.is_voice_only()
        && model.tools
        && model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            != Some(false)
        && catalog
            .providers
            .iter()
            .all(|provider| provider.id != model.provider || provider.enabled != Some(false))
}

/// Lists the default Model layers Auto review may resolve, in priority order.
///
/// A layer's Model is included even when only its last check can reject it;
/// the caller tries each candidate in turn and falls through to the next
/// usable layer instead of stopping at the first unusable default.
pub(crate) fn review_default_candidates(
    state: &State,
    policy: &neha_record::billing::StoredQuotaPolicy,
    deployment: Option<&DeploymentModelCatalog>,
) -> Vec<Id> {
    let mut candidates = Vec::new();
    if let Some(dep_default) = policy.default_deployment_model
        && deployment.is_some_and(|catalog| {
            catalog
                .models
                .iter()
                .any(|model| model.id == dep_default && review_model_available(catalog, model))
        })
    {
        candidates.push(dep_default);
    }
    if let Some(space_default) = state.default_model()
        && !space_default.is_voice_only()
    {
        candidates.push(space_default.id);
    }
    if let Some(catalog) = deployment
        && catalog.funded
        && let Some(id) = catalog.default_model_id
        && catalog
            .models
            .iter()
            .any(|model| model.id == id && review_model_available(catalog, model))
    {
        candidates.push(id);
    }
    candidates
}

/// Reads the Deployment's catalog for a write that must not guess.
///
/// A read failure (either resolving the acting User's delegated subject or
/// querying the Control Plane catalog) is not "no hosted Models": a stale
/// policy or a funded recommendation can only be checked against a real
/// catalog, so writes that may move the default surface the failure and leave
/// the record alone. Read commands use `load_deployment_catalog`, which
/// degrades to the local view.
pub(crate) async fn try_load_deployment_catalog(
    deployment: Option<(Id, &Arc<dyn crate::seam::DelegatedModels>)>,
    actor: Option<(&crate::identity::Identity, Id)>,
) -> Result<Option<DeploymentModelCatalog>, ApiError> {
    let Some((space_id, delegated)) = deployment else {
        return Ok(None);
    };
    let subject = match actor {
        Some((identity, user_id)) => {
            identity.delegated_subject(user_id).await.map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.subject_lookup_failed",
                    %space_id,
                    %user_id,
                    error = %error,
                    "cannot resolve delegated subject for Deployment catalog read"
                );
                ApiError::unavailable("the Deployment's hosted Models could not be read; try again")
            })?
        }
        None => None,
    };
    delegated
        .catalog(space_id, subject)
        .await
        .map(Some)
        .map_err(|_| {
            ApiError::unavailable("the Deployment's hosted Models could not be read; try again")
        })
}

/// Resolves the single effective Space default Model across Space and Deployment scopes.
pub(crate) fn effective_space_default_model_id(
    state: &State,
    policy: &neha_record::billing::StoredQuotaPolicy,
    deployment: Option<&DeploymentModelCatalog>,
) -> Option<Id> {
    if let Some(dep_default) = policy.default_deployment_model
        && deployment.is_some_and(|catalog| {
            catalog
                .models
                .iter()
                .any(|model| model.id == dep_default && !model.is_voice_only() && model.tools)
        })
    {
        return Some(dep_default);
    }
    if let Some(space_default) = state.default_model()
        && space_default
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            != Some(false)
        && state
            .providers
            .get(&space_default.provider)
            .is_none_or(|provider| provider.enabled != Some(false))
        && !space_default.is_voice_only()
    {
        return Some(space_default.id);
    }
    deployment.and_then(|catalog| {
        if !catalog.funded {
            return None;
        }
        catalog.default_model_id.filter(|id| {
            catalog
                .models
                .iter()
                .any(|model| model.id == *id && !model.is_voice_only() && model.tools)
        })
    })
}

/// Fetches the Deployment Model catalog when this Space runs under a Control Plane.
///
/// If resolving the acting User's delegated subject fails, this warns and
/// returns `None` rather than querying the catalog with `subject: None`.
pub(crate) async fn load_deployment_catalog(
    deployment: Option<(Id, &Arc<dyn crate::seam::DelegatedModels>)>,
    actor: Option<(&crate::identity::Identity, Id)>,
) -> Option<DeploymentModelCatalog> {
    let (space_id, delegated) = deployment?;
    let subject = match actor {
        Some((identity, user_id)) => match identity.delegated_subject(user_id).await {
            Ok(subject) => subject,
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.subject_lookup_failed",
                    %space_id,
                    %user_id,
                    error = %error,
                    "cannot resolve delegated subject for Deployment hosted Model catalog"
                );
                return None;
            }
        },
        None => None,
    };
    match delegated.catalog(space_id, subject).await {
        Ok(catalog) => Some(catalog),
        Err(error) => {
            tracing::warn!(
                target: "neha::billing",
                event = "billing.deployment_catalog_failed",
                %space_id,
                error = %error,
                "cannot load Deployment hosted Model catalog"
            );
            None
        }
    }
}
