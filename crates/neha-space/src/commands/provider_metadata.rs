//! The catalog-first Provider and Model commands.
//!
//! Every Model value is resolved when it is written: an explicit override wins,
//! then the catalog entry a connection names, then the endpoint's discovery
//! answer, then a conservative default. The record keeps the resolved values
//! and the sparse choices that produced them, so a Run never reads the catalog
//! and a refresh can re-apply the choices to a newer catalog.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    MAX_FRAME_BYTES, ModelDeclaration, ModelFieldSources, ModelOverrideField, ModelOverrides,
    ModelSet, ModelSetEnabled, ModelSource, ProviderAdd, ProviderConnect, ProviderDiscoveryMode,
    ProviderPreview, ProviderProtocol, ProviderTest, SpeechFieldSource, Thinking, ThinkingLevel,
    ThinkingOverride,
};
use neha::usage::{ModelPricing, ProviderScope};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_model_client::catalog::{
    Catalog, CatalogLookup, DefaultModelCandidate, compare_default_models,
};
use neha_model_client::{
    DiscoveredModel, DiscoveryError, discover_models, discover_models_with_timeout,
    is_likely_chat_model, is_unsupported_listing, suggested_v1_base,
};
use neha_record::state::{ModelView, ProviderView, legacy_thinking_levels};
use neha_record_sql::store::{AppendRequest, QuotaPolicyWrite};

use super::providers::{
    catalog_error, check_provider_replay_access, checked_provider_base_url, checked_provider_name,
    checked_thinking, effective_space_default_model_id, require_provider_write_access,
    try_load_deployment_catalog, with_primary_bot_offer,
};
use super::{
    CommandContext, CommandEnvelope, Outcome, append, append_request, existing, existing_outcome,
    json_error, recorded_outcome, store_error,
};
use neha_bot::run::provider_protocol;

mod connect;
mod models;
mod preview;
mod refresh;
mod resolve;

// The surface this module offered before its split: `commands` and the
// Provider commands reach these through `provider_metadata`.
pub(super) use self::connect::{provider_add, provider_connect};
#[allow(unused_imports)]
pub(super) use self::models::ProviderModelsChange;
pub(super) use self::models::{
    adapt_provider_models_for_protocol, edit_provider_models, model_reset, model_set,
    model_set_enabled,
};
pub(super) use self::preview::{catalog_search, catalog_show, provider_preview, provider_test};
pub(super) use self::refresh::provider_refresh;

// The parts the submodules share with each other.
use self::connect::ProviderPlan;
use self::refresh::{
    clear_overrides, legacy_edit_field_sources, merge_overrides, reset_legacy_fields,
};
use self::resolve::{
    CustomPlan, FALLBACK_CONTEXT_LIMIT, FALLBACK_MAX_OUTPUT, ResolvedModel, VendorPlan,
    choose_default, custom_plan, discovery_error, filter_discovered_chat_models,
    lookup_catalog_model, resolve_model, resolved_view, vendor_plan,
};

/// Serializes one Model as a Provider event entry.
pub(super) fn recorded_model_view(view: &ModelView) -> Value {
    let mut value = json!({
        "id": view.id,
        "name": view.name,
        "context_limit": view.context_limit,
        "max_output": view.max_output,
        "reads_images": view.reads_images,
        "thinks": view.thinks,
        "tools": view.tools,
        "thinking": view.thinking,
        "thinking_levels": view.thinking_levels,
    });
    if let Some(source) = &view.source {
        value["source"] = serde_json::to_value(source).unwrap_or(Value::Null);
    }
    if let Some(overrides) = &view.overrides
        && !overrides.is_empty()
    {
        value["overrides"] = serde_json::to_value(overrides).unwrap_or(Value::Null);
    }
    if let Some(display_name) = &view.display_name {
        value["display_name"] = json!(display_name);
    }
    if let Some(status) = &view.status {
        value["status"] = json!(status);
    }
    if let Some(release_date) = &view.release_date {
        value["release_date"] = json!(release_date);
    }
    if let Some(metadata_unavailable) = view.metadata_unavailable {
        value["metadata_unavailable"] = json!(metadata_unavailable);
    }
    if let Some(field_sources) = &view.field_sources {
        value["field_sources"] = json!(field_sources);
    }
    if let Some(pricing) = &view.pricing {
        value["pricing"] = json!(pricing);
    }
    value
}

async fn catalog_for(
    context: &CommandContext<'_>,
    provider: &ProviderView,
) -> Result<Option<std::sync::Arc<Catalog>>, ApiError> {
    if provider.vendor.is_none() && provider.metadata_vendor.is_none() {
        return Ok(context.catalog().catalog().await.ok());
    }
    Ok(Some(context.catalog().catalog().await.map_err(
        |error| ApiError::invalid_argument(error.to_string()),
    )?))
}

async fn append_models_updated(
    command: CommandEnvelope<'_>,
    provider: Id,
    owner: Option<Id>,
    models: Vec<Value>,
    default_model: Option<Value>,
    refreshed_from: Option<&str>,
) -> Result<Outcome, ApiError> {
    let CommandEnvelope {
        context,
        account,
        command_id,
        fingerprint,
    } = command;
    let mut data = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let mut result = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    if let Some(owner) = owner {
        result["owner"] = json!(owner);
    }
    if let Some(refreshed_from) = refreshed_from {
        result["refreshed_from"] = json!(refreshed_from);
    }
    let _commit = context.locks().provider_commit().await;
    let appended = append(
        context.store(),
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::ProviderModelsUpdated,
            Author::User(account.id),
            data,
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store(), command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Refuses an event a subscriber could never decode, before the key or the
/// record changes. Discovery may accept 4 MiB, but one Event travels whole.
pub(super) fn ensure_event_fits(data: &Value) -> Result<(), ApiError> {
    let bytes = serde_json::to_vec(data).map_err(json_error)?;
    // The subscriber wraps this data in an Event and a Snapshot/Event frame.
    // Reserve enough for those envelopes, not only the JSON payload.
    if bytes.len() + 64 * 1024 > MAX_FRAME_BYTES {
        return Err(ApiError::invalid_argument(
            "the Provider's Model list is too large to record; select fewer Models",
        ));
    }
    Ok(())
}
