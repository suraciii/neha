//! How Provider events change the Models a Space offers.
//!
//! A Provider event can create a catalogue, replace it, or remove it. The
//! projection also reads history: a Model recorded before thinking mappings
//! existed keeps the levels its protocol and its time allowed, never a newer
//! default it did not name.

use neha::id::Id;
use neha::record::{ProviderAdded, ProviderKeyReplaced, ProviderModelsUpdated, ProviderRemoved};

use super::*;

/// Returns the accepted-level list an older reader expects.
///
/// Such a reader knows the five levels before `off` and reads an empty list as
/// "every level", so a mapping that accepts all five sends nothing while one
/// that accepts fewer names them.
#[doc(hidden)]
pub fn legacy_thinking_levels(
    thinking: Option<&neha::surface::Thinking>,
) -> Vec<neha::surface::ThinkingLevel> {
    let Some(thinking) = thinking else {
        return Vec::new();
    };
    let old: Vec<neha::surface::ThinkingLevel> = thinking
        .levels()
        .into_iter()
        .filter(|level| *level != neha::surface::ThinkingLevel::Off)
        .collect();
    if old.len() == LEGACY_THINKING_LEVELS.len() {
        Vec::new()
    } else {
        old
    }
}

/// Reads a stored protocol's wire name.
///
/// A projection that only holds the stored wire name (a hydrated Hot row or a
/// Deployment Provider record) reads it through this, so it classifies a Model
/// exactly as a replay does.
#[must_use]
pub fn recorded_protocol(wire: &str) -> Option<neha::surface::ProviderProtocol> {
    use neha::surface::ProviderProtocol;

    match wire {
        "chat_completions" => Some(ProviderProtocol::ChatCompletions),
        "openai_responses" => Some(ProviderProtocol::OpenAiResponses),
        "anthropic_messages" => Some(ProviderProtocol::AnthropicMessages),
        _ => None,
    }
}

/// Resolves the mapping a recorded Model holds.
///
/// A record written before a Model carried a mapping gets one materialized
/// from its protocol's defaults: exactly the levels it listed, the five levels
/// of its time when it thinks and lists none, and none when it cannot think.
fn resolved_thinking(
    model: &neha::record::ModelData,
    protocol: Option<neha::surface::ProviderProtocol>,
) -> Option<neha::surface::Thinking> {
    if model.thinking.is_some() {
        return model.thinking.clone();
    }
    if !model.thinks {
        return None;
    }
    let protocol = protocol?;
    let defaults = neha::surface::Thinking::defaults(protocol);
    if model.thinking_levels.is_empty() {
        // The record predates `off`: keep the five levels it knew.
        Some(defaults.restrict(&LEGACY_THINKING_LEVELS))
    } else {
        Some(defaults.restrict(&model.thinking_levels))
    }
}

/// Projects a Model as its Provider recorded it, whether the record created
/// the Provider or replaced its catalogue.
///
/// Old records materialize their thinking mapping from the protocol they
/// named. Both Provider events must read that history the same way; in
/// particular, an old record that can think, names a known protocol, and has
/// no explicit mapping keeps the five levels of its own time instead of
/// gaining `off` from today's defaults.
fn recorded_model(
    model: neha::record::ModelData,
    provider: Id,
    scope: neha::usage::ProviderScope,
    protocol: Option<neha::surface::ProviderProtocol>,
    default: Option<Id>,
    source: neha::surface::ModelSource,
) -> ModelView {
    let thinking = resolved_thinking(&model, protocol);
    let thinking_levels = if thinking.is_some() {
        legacy_thinking_levels(thinking.as_ref())
    } else {
        model.thinking_levels
    };
    // Prefer the explicit role the Record's overrides or field sources carry,
    // then fall back to the name classifier; both are gated by the Provider's
    // protocol so replay agrees with hydration and the voice routes.
    let speech = speech_role_of_recorded(
        &model.name,
        protocol,
        model.overrides.as_ref(),
        model.field_sources.as_ref(),
    );
    let realtime = realtime_dialog_of(&model.name, protocol);
    ModelView {
        id: model.id,
        provider,
        name: model.name,
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks: match &model.thinking {
            Some(mapping) => mapping.is_thinking(),
            None => model.thinks,
        },
        tools: model.tools && realtime.is_none() && speech.is_none(),
        thinking,
        thinking_levels,
        source: Some(model.source.unwrap_or(source)),
        overrides: model.overrides,
        display_name: model.display_name,
        status: model.status,
        release_date: model.release_date,
        speech,
        realtime,
        metadata_unavailable: model.metadata_unavailable,
        field_sources: model.field_sources,
        pricing: model.pricing,
        scope,
        is_default: default == Some(model.id),
    }
}

/// Applies a Provider and the catalogue it was created with.
pub(super) fn apply_added<S: StateAccess>(
    state: &mut S,
    data: ProviderAdded,
) -> Result<(), String> {
    let protocol = recorded_protocol(&data.protocol);
    let catalog_vendor = data.vendor.clone();
    let metadata_vendor = data.metadata_vendor.clone();
    let scope = if data.owner.is_some() {
        neha::usage::ProviderScope::Personal
    } else {
        neha::usage::ProviderScope::Space
    };
    // The writer records `discovery_mode` on every Provider add. A record
    // stored before the field existed reads as `None`; readers keep that
    // legacy-absence fallback while current writes carry the field.
    let discovery_mode = data.discovery_mode;
    state.insert_provider(
        data.provider,
        ProviderView {
            id: data.provider,
            protocol: data.protocol,
            base_url: data.base_url,
            vendor: data.vendor,
            metadata_vendor,
            discovery_mode,
            owner: data.owner,
            scope,
            name: None,
            enabled: None,
        },
    );
    if data.owner.is_none() && data.default_model.is_some() {
        state.update_models(|_, model| model.is_default = false);
        state.set_default_thinking(data.thinking);
    }
    let default_id = if data.owner.is_none() {
        data.default_model
    } else {
        None
    };
    for model in data.models {
        let source = model
            .source
            .clone()
            .unwrap_or_else(|| match &catalog_vendor {
                Some(vendor) => neha::surface::ModelSource::Catalog {
                    vendor: vendor.clone(),
                    model: model.name.clone(),
                },
                None => neha::surface::ModelSource::Legacy,
            });
        let view = recorded_model(model, data.provider, scope, protocol, default_id, source);
        state.insert_model(view.id, view);
    }
    Ok(())
}

/// Applies a Provider's own fields. Every absent field stays as it was; an
/// empty name or metadata vendor clears the value.
pub(super) fn apply_updated<S: StateAccess>(
    state: &mut S,
    data: neha::record::ProviderUpdated,
) -> Result<(), String> {
    let Some(mut provider) = state.provider(&data.provider).cloned() else {
        return Err("no such Provider".to_owned());
    };
    if let Some(name) = data.name {
        provider.name = Some(name).filter(|name| !name.is_empty());
    }
    if let Some(enabled) = data.enabled {
        // The absent shape is the enabled shape: a paused Provider alone
        // carries `false`, so an untouched list keeps its old wire shape.
        provider.enabled = (!enabled).then_some(false);
    }
    if let Some(base_url) = data.base_url {
        provider.base_url = base_url;
    }
    let protocol_changed = data
        .protocol
        .as_deref()
        .is_some_and(|protocol| protocol != provider.protocol);
    if let Some(protocol) = data.protocol {
        provider.protocol = protocol;
    }
    if let Some(metadata_vendor) = data.metadata_vendor {
        provider.metadata_vendor = Some(metadata_vendor).filter(|vendor| !vendor.is_empty());
    }
    // Protocol edits do not emit a separate Model change. Refresh this
    // Provider's derived roles here so replay agrees with hydration.
    if protocol_changed {
        let protocol = recorded_protocol(&provider.protocol);
        state.update_models_where(
            |_, model| model.provider == data.provider,
            |_, model| {
                model.speech = speech_role_of_recorded(
                    &model.name,
                    protocol,
                    model.overrides.as_ref(),
                    model.field_sources.as_ref(),
                );
                model.realtime = realtime_dialog_of(&model.name, protocol);
                if model.realtime.is_some() {
                    model.tools = false;
                }
            },
        );
    }
    state.insert_provider(data.provider, provider);
    Ok(())
}

/// A replaced key changes no projected Model, but its Provider must exist.
pub(super) fn apply_key_replaced<S: StateAccess>(
    state: &S,
    data: ProviderKeyReplaced,
) -> Result<(), String> {
    if state.provider(&data.provider).is_none() {
        return Err("no such Provider".to_owned());
    }
    Ok(())
}

/// Replaces a Provider's catalogue. A Bot whose Model it drops keeps its choice.
pub(super) fn apply_models_updated<S: StateAccess>(
    state: &mut S,
    data: ProviderModelsUpdated,
) -> Result<(), String> {
    if state.provider(&data.provider).is_none() {
        return Err("an updated Provider must exist".to_owned());
    }
    if let Some(default) = data.default_model
        && !data.models.iter().any(|model| model.id == default)
    {
        return Err("an updated Provider's default Model must exist".to_owned());
    }
    let old: Vec<Id> = state
        .models()
        .filter(|model| model.provider == data.provider)
        .map(|model| model.id)
        .collect();
    for id in &old {
        state.remove_model(id);
    }
    let provider_scope = state
        .provider(&data.provider)
        .map_or(neha::usage::ProviderScope::Space, |p| p.scope);
    let is_personal = provider_scope == neha::usage::ProviderScope::Personal;
    if !is_personal && data.default_model.is_some() {
        state.update_models(|_, model| model.is_default = false);
    }
    let default_id = if is_personal {
        None
    } else {
        data.default_model
    };
    let protocol = state
        .provider(&data.provider)
        .and_then(|provider| recorded_protocol(&provider.protocol));
    let catalog_vendor = state
        .provider(&data.provider)
        .and_then(|provider| provider.vendor.clone());
    for model in data.models {
        let source = model
            .source
            .clone()
            .unwrap_or_else(|| match &catalog_vendor {
                Some(vendor) => neha::surface::ModelSource::Catalog {
                    vendor: vendor.clone(),
                    model: model.name.clone(),
                },
                None => neha::surface::ModelSource::Legacy,
            });
        let view = recorded_model(
            model,
            data.provider,
            provider_scope,
            protocol,
            default_id,
            source,
        );
        state.insert_model(view.id, view);
    }
    Ok(())
}

/// Removes a Provider and its Models, clearing a default that named one.
pub(super) fn apply_removed<S: StateAccess>(
    state: &mut S,
    data: ProviderRemoved,
) -> Result<(), String> {
    if state.remove_provider(&data.provider).is_none() {
        return Err("no such Provider".to_owned());
    }
    let removed_default = state
        .models()
        .any(|model| model.provider == data.provider && model.is_default);
    state.retain_models(|_, model| model.provider != data.provider);
    // A removal may take the Space's default with it. The record then holds no
    // default rather than naming a Model it does not hold.
    if removed_default {
        state.set_default_thinking(None);
    }
    Ok(())
}

impl State {
    /// Returns the Space's default Model (never a Personal Model).
    #[must_use]
    pub fn default_model(&self) -> Option<&ModelView> {
        self.models
            .values()
            .find(|model| model.is_default && model.scope != neha::usage::ProviderScope::Personal)
    }
}
