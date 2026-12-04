//! How Provider events change the Models a Space offers.
//!
//! A Provider event can create a catalogue, replace it, or remove it. The
//! projection also reads history: a Model recorded before thinking mappings
//! existed keeps the levels its protocol and its time allowed, never a newer
//! default it did not name.

use neha::id::Id;
use neha::record::{ProviderAdded, ProviderKeyReplaced, ProviderModelsUpdated, ProviderRemoved};

use super::*;

/// The thinking levels a record written before `off` existed knows.
///
/// Such a record accepts only these five; replaying it must never add `off`,
/// which that record never named.
pub(crate) const LEGACY_THINKING_LEVELS: [neha::surface::ThinkingLevel; 5] = [
    neha::surface::ThinkingLevel::Minimal,
    neha::surface::ThinkingLevel::Low,
    neha::surface::ThinkingLevel::Medium,
    neha::surface::ThinkingLevel::High,
    neha::surface::ThinkingLevel::Max,
];

/// Returns the accepted-level list an older reader expects.
///
/// Such a reader knows the five levels before `off` and reads an empty list as
/// "every level", so a mapping that accepts all five sends nothing while one
/// that accepts fewer names them.
pub(crate) fn legacy_thinking_levels(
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

/// Reads a recorded protocol's wire name.
fn recorded_protocol(wire: &str) -> Option<neha::surface::ProviderProtocol> {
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
        tools: model.tools,
        thinking,
        thinking_levels,
        source: Some(model.source.unwrap_or(source)),
        overrides: model.overrides,
        display_name: model.display_name,
        status: model.status,
        release_date: model.release_date,
        metadata_unavailable: model.metadata_unavailable,
        field_sources: model.field_sources,
        is_default: default == Some(model.id),
    }
}

/// Applies a Provider and the catalogue it was created with.
pub(super) fn apply_added(state: &mut State, data: ProviderAdded) -> Result<(), String> {
    let protocol = recorded_protocol(&data.protocol);
    let catalog_vendor = data.vendor.clone();
    let metadata_vendor = data.metadata_vendor.clone();
    // Absence is the legacy shape: a reader that predates the field infers
    // discovery from it, and the writer keeps it absent for compatibility.
    let discovery_mode = data.discovery_mode;
    state.providers.insert(
        data.provider,
        ProviderView {
            id: data.provider,
            protocol: data.protocol,
            base_url: data.base_url,
            vendor: data.vendor,
            metadata_vendor,
            discovery_mode,
        },
    );
    if data.default_model.is_some() {
        for model in state.models.values_mut() {
            model.is_default = false;
        }
        state.default_thinking = data.thinking;
    }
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
        let view = recorded_model(model, data.provider, protocol, data.default_model, source);
        state.models.insert(view.id, view);
    }
    Ok(())
}

/// A replaced key changes no projected Model, but its Provider must exist.
pub(super) fn apply_key_replaced(
    state: &mut State,
    data: ProviderKeyReplaced,
) -> Result<(), String> {
    if !state.providers.contains_key(&data.provider) {
        return Err("no such Provider".to_owned());
    }
    Ok(())
}

/// Replaces a Provider's catalogue. A Bot whose Model it drops keeps its choice.
pub(super) fn apply_models_updated(
    state: &mut State,
    data: ProviderModelsUpdated,
) -> Result<(), String> {
    if !state.providers.contains_key(&data.provider) {
        return Err("an updated Provider must exist".to_owned());
    }
    if let Some(default) = data.default_model
        && !data.models.iter().any(|model| model.id == default)
    {
        return Err("an updated Provider's default Model must exist".to_owned());
    }
    let old: Vec<Id> = state
        .models
        .values()
        .filter(|model| model.provider == data.provider)
        .map(|model| model.id)
        .collect();
    for id in &old {
        state.models.remove(id);
    }
    if data.default_model.is_some() {
        for model in state.models.values_mut() {
            model.is_default = false;
        }
    }
    let protocol = state
        .providers
        .get(&data.provider)
        .and_then(|provider| recorded_protocol(&provider.protocol));
    let catalog_vendor = state
        .providers
        .get(&data.provider)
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
        let view = recorded_model(model, data.provider, protocol, data.default_model, source);
        state.models.insert(view.id, view);
    }
    Ok(())
}

/// Removes a Provider and its Models, clearing a default that named one.
pub(super) fn apply_removed(state: &mut State, data: ProviderRemoved) -> Result<(), String> {
    if state.providers.remove(&data.provider).is_none() {
        return Err("no such Provider".to_owned());
    }
    let removed_default = state
        .models
        .values()
        .any(|model| model.provider == data.provider && model.is_default);
    state
        .models
        .retain(|_, model| model.provider != data.provider);
    // A removal may take the Space's default with it. The record then holds no
    // default rather than naming a Model it does not hold.
    if removed_default {
        state.default_thinking = None;
    }
    Ok(())
}

impl State {
    /// Returns the Space's default Model.
    #[must_use]
    pub fn default_model(&self) -> Option<&ModelView> {
        self.models.values().find(|model| model.is_default)
    }
}
