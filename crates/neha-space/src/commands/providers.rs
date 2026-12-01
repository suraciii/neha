//! The commands that connect Providers, choose the Space's Models, and read
//! the models.dev catalog.
//!
//! Provider writes are serialized by `CommandContext::provider_writes`; a
//! refresh reads the record's default before its HTTP call and writes after
//! it, so each Provider write re-checks the command table under that lock.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    ModelSpec, ProviderAdd, ProviderConnect, ProviderProtocol, ProviderUpdate, Thinking,
    ThinkingApi, ThinkingLevel, ThinkingLevelInput, ThinkingOption,
};
use serde_json::{Value, json};

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::{ModelView, State, legacy_thinking_levels};

use super::{
    CommandContext, Outcome, append, existing, existing_outcome, json_error, provider_protocol,
    read, recorded_outcome,
};

/// How one Provider will be recorded.
struct ProviderPlan {
    provider: Id,
    protocol: ProviderProtocol,
    base_url: String,
    vendor: Option<String>,
    models: Vec<ModelSpec>,
    default_model: Option<String>,
}

/// The capability a Model has when nothing more specific is known.
fn default_model_spec(name: String) -> ModelSpec {
    ModelSpec {
        name,
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: None,
        thinking_levels: Vec::new(),
    }
}

/// Returns the thinking mapping a declared Model records.
///
/// A client's own mapping is normalized and checked against the protocol the
/// Provider speaks, and the normalized mapping is what the projection and the
/// record hold. A client written before the field sends levels instead: they
/// materialize against the protocol's default values, exactly those levels. A
/// Model that cannot think has no mapping.
///
/// A catalog connection derives its own mapping, so its empty mapping — the
/// conservative "accepts no level" — stands; a client's empty mapping is
/// refused.
fn declared_thinking(
    model: &ModelSpec,
    protocol: ProviderProtocol,
    vendor_derived: bool,
) -> Result<Option<Thinking>, ApiError> {
    if let Some(thinking) = &model.thinking {
        if vendor_derived && thinking.levels.is_empty() {
            return Ok(Some(thinking.clone()));
        }
        return checked_thinking(thinking.levels.clone(), protocol).map(Some);
    }
    if !model.thinks {
        return Ok(None);
    }
    let defaults = Thinking::defaults(protocol);
    let declared = if model.thinking_levels.is_empty() {
        defaults
    } else {
        defaults.restrict(&model.thinking_levels)
    };
    // A legacy declaration is checked like a mapping: the list may name only
    // `off`, which does not make the Model a thinking Model.
    checked_thinking(declared.levels, protocol).map(Some)
}

/// Checks and normalizes a mapping against the protocol it will speak.
///
/// The same rule guards a Provider connection, a catalog derivation, and an
/// Admin's edit: a level appears once, `off` carries no value, at least one
/// level beyond `off` makes the Model a thinking Model, each value is one the
/// protocol can send, and the levels come out cheapest first.
fn checked_thinking(
    levels: Vec<ThinkingOption>,
    protocol: ProviderProtocol,
) -> Result<Thinking, ApiError> {
    let mut levels = levels;
    // A blank API value sends nothing before the structural checks decide what
    // the level means: `off` may carry it, and the declared and edited paths
    // agree on that.
    for option in &mut levels {
        if let Some(ThinkingApi::Text(value)) = &option.api
            && value.trim().is_empty()
        {
            option.api = None;
        }
    }
    for (index, option) in levels.iter().enumerate() {
        if levels[..index]
            .iter()
            .any(|seen| seen.level == option.level)
        {
            return Err(ApiError::invalid_argument(
                "the same thinking level appears twice",
            ));
        }
        if option.level == ThinkingLevel::Off && option.api.is_some() {
            return Err(ApiError::invalid_argument(
                "off sends no reasoning control, so it carries no API value",
            ));
        }
    }
    if !levels
        .iter()
        .any(|option| option.level != ThinkingLevel::Off)
    {
        return Err(ApiError::invalid_argument(
            "a thinking mapping needs at least one level other than off; include one, and a reset restores the protocol's defaults only for a Model that has a mapping",
        ));
    }
    for option in &mut levels {
        option.api = checked_thinking_api(option.api.take(), protocol)?;
    }
    levels.sort_by_key(|option| option.level);

    Ok(Thinking { levels })
}

/// Checks and normalizes one mapping value against the protocol it will speak.
fn checked_thinking_api(
    api: Option<ThinkingApi>,
    protocol: ProviderProtocol,
) -> Result<Option<ThinkingApi>, ApiError> {
    match api {
        None => Ok(None),
        // A blank value sends nothing on the declared path too, exactly as an
        // empty `--level high=` does.
        Some(ThinkingApi::Text(value)) if value.trim().is_empty() => Ok(None),
        Some(ThinkingApi::Text(value)) => match protocol {
            ProviderProtocol::AnthropicMessages => Err(ApiError::invalid_argument(
                "Anthropic Messages takes a token budget, not a text thinking value",
            )),
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Ok(Some(ThinkingApi::Text(value.trim().to_owned())))
            }
        },
        Some(ThinkingApi::Tokens(tokens)) => match protocol {
            ProviderProtocol::AnthropicMessages if tokens >= 1024 => {
                Ok(Some(ThinkingApi::Tokens(tokens)))
            }
            ProviderProtocol::AnthropicMessages => Err(ApiError::invalid_argument(
                "an Anthropic Messages thinking budget must be at least 1024 tokens",
            )),
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
                Err(ApiError::invalid_argument(
                    "an OpenAI protocol takes an effort value, not a token budget",
                ))
            }
        },
    }
}

/// Reads one Admin input value as the value the Provider protocol sends.
///
/// An empty value sends no control. An OpenAI protocol takes any text as its
/// effort value; Anthropic Messages takes a positive token budget of at least
/// 1024.
fn thinking_api_value(
    protocol: ProviderProtocol,
    api: Option<String>,
) -> Result<Option<ThinkingApi>, ApiError> {
    let value = api
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let Some(value) = value else {
        return Ok(None);
    };
    match protocol {
        ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses => {
            Ok(Some(ThinkingApi::Text(value)))
        }
        ProviderProtocol::AnthropicMessages => {
            let tokens: u32 = value.parse().map_err(|_| {
                ApiError::invalid_argument(
                    "an Anthropic Messages thinking value must be a token budget, such as 2048",
                )
            })?;
            if tokens < 1024 {
                return Err(ApiError::invalid_argument(
                    "an Anthropic Messages thinking budget must be at least 1024 tokens",
                ));
            }
            Ok(Some(ThinkingApi::Tokens(tokens)))
        }
    }
}

/// Builds one Model's projection and its record entry in a Provider write.
fn recorded_model_entry(
    id: Id,
    provider: Id,
    model: &ModelSpec,
    thinking: Option<Thinking>,
) -> (ModelView, Value) {
    let thinks = thinking.as_ref().is_some_and(Thinking::is_thinking);
    let view = ModelView {
        id,
        provider,
        name: model.name.clone(),
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks,
        tools: model.tools,
        thinking: thinking.clone(),
        thinking_levels: legacy_thinking_levels(thinking.as_ref()),
        is_default: false,
    };
    let data = model_record(
        id,
        &model.name,
        model.context_limit,
        model.max_output,
        model.reads_images,
        thinks,
        model.tools,
        thinking.as_ref(),
    );

    (view, data)
}

/// Builds one Model's entry in a Provider write from its projection.
fn recorded_model(view: &ModelView) -> Value {
    model_record(
        view.id,
        &view.name,
        view.context_limit,
        view.max_output,
        view.reads_images,
        view.thinks,
        view.tools,
        view.thinking.as_ref(),
    )
}

/// Builds one Model's record entry.
///
/// The record states the mapping and the accepted-level list an older reader
/// expects: empty only when it means every level to that reader.
#[allow(clippy::too_many_arguments)]
fn model_record(
    id: Id,
    name: &str,
    context_limit: u32,
    max_output: u32,
    reads_images: bool,
    thinks: bool,
    tools: bool,
    thinking: Option<&Thinking>,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "context_limit": context_limit,
        "max_output": max_output,
        "reads_images": reads_images,
        "thinks": thinks,
        "tools": tools,
        "thinking": thinking,
        "thinking_levels": legacy_thinking_levels(thinking),
    })
}

pub(super) async fn provider_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderAdd,
) -> Result<Outcome, ApiError> {
    if arguments.discover && !arguments.models.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Provider either names its Models or discovers them, not both",
        ));
    }
    if arguments.vendor.is_some() && !arguments.models.is_empty() {
        return Err(ApiError::invalid_argument(
            "a catalog vendor takes its Models from the catalog",
        ));
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    // Provider writes are serialized: a refresh reads the default before its
    // HTTP call and writes after it, so no other Provider write may interleave.
    let _provider_write = context.provider_writes.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let provider = Id::new();
    let plan = if let Some(vendor) = &arguments.vendor {
        catalog_plan(
            context,
            vendor,
            Some(arguments.base_url.clone()).filter(|url| !url.trim().is_empty()),
            Some(arguments.protocol),
        )
        .await?
    } else if arguments.models.is_empty() {
        if !arguments.discover {
            return Err(ApiError::invalid_argument(
                "a Provider needs at least one Model",
            ));
        }
        let names = discover_models(&arguments.base_url, &arguments.api_key).await?;
        ProviderPlan {
            provider,
            protocol: arguments.protocol,
            base_url: arguments.base_url,
            vendor: None,
            models: names.into_iter().map(default_model_spec).collect(),
            default_model: None,
        }
    } else {
        ProviderPlan {
            provider,
            protocol: arguments.protocol,
            base_url: arguments.base_url,
            vendor: None,
            models: arguments.models,
            default_model: arguments.default_model,
        }
    };
    record_provider(
        context,
        account,
        command_id,
        fingerprint,
        plan,
        arguments.api_key,
        arguments.thinking,
    )
    .await
}

pub(super) async fn provider_connect(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderConnect,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.provider_writes.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let plan = catalog_plan(
        context,
        &arguments.vendor,
        arguments.base_url,
        arguments.protocol,
    )
    .await?;
    record_provider(
        context,
        account,
        command_id,
        fingerprint,
        plan,
        arguments.api_key,
        arguments.thinking,
    )
    .await
}

pub(super) async fn provider_update(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderUpdate,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    // A key replacement is a Provider write: it waits for the same lock as an
    // add, refresh, default change, or removal, so no other Provider write
    // lands between the check below and the event.
    let _provider_write = context.provider_writes.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.providers.contains_key(&arguments.provider) {
            return Err(ApiError::not_found("no such Provider"));
        }
    }
    // The key keeps its bytes; a value that is only whitespace names no key.
    if arguments.api_key.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Provider key cannot be empty"));
    }
    // The append decides whether the replacement lands. Keep the key that
    // worked until it commits, and put it back when it does not. A key file
    // that exists but cannot be opened refuses the write: reading it as "no
    // key" would let the rollback delete a key the Admin still needs.
    let previous = match context.secrets.provider_key(arguments.provider) {
        Ok(key) => Some(key),
        Err(crate::secrets::SecretsError::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            None
        }
        Err(_) => return Err(ApiError::internal("cannot read the Provider key")),
    };
    context
        .secrets
        .store_provider_key(arguments.provider, &arguments.api_key)
        .map_err(|_| ApiError::internal("cannot store the Provider key"))?;
    let draft = EventDraft::new(
        EventKind::ProviderKeyReplaced,
        Author::User(account.id),
        json!({"provider": arguments.provider}),
    );
    let result = json!({"provider": arguments.provider});
    let appended = match append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            // The record did not change, so the key that worked before this
            // command must not stay replaced by the one it wrote.
            match previous {
                Some(previous) => {
                    let _ = context
                        .secrets
                        .store_provider_key(arguments.provider, &previous);
                }
                None => context.secrets.discard_provider_key(arguments.provider),
            }
            return Err(error);
        }
    };
    if appended.existing {
        // Another execution recorded this command; the key it stored is the
        // one the record names, so it stays.
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

pub(super) async fn provider_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.provider_writes.lock().await;
    // A Bot selection changes under the approvals lock; holding it keeps a Bot
    // from choosing one of the Models this removal is about to drop between the
    // check below and the event.
    let _decisions = context.approvals.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.providers.contains_key(&provider) {
            return Err(ApiError::not_found("no such Provider"));
        }
        let models: HashSet<Id> = state
            .models
            .values()
            .filter(|model| model.provider == provider)
            .map(|model| model.id)
            .collect();
        if state
            .models
            .values()
            .any(|model| model.provider == provider && model.is_default)
        {
            return Err(ApiError::invalid_argument(
                "the Space's default Model belongs to this Provider",
            ));
        }
        let users = state
            .bots
            .values()
            .filter(|bot| bot.model.is_some_and(|model| models.contains(&model)))
            .count();
        if users > 0 {
            return Err(ApiError::invalid_argument(format!(
                "{users} Bot(s) still use a Model this Provider offers; change their Model first"
            )));
        }
    }
    let result = json!({"provider": provider});
    let appended = append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::ProviderRemoved,
            Author::User(account.id),
            json!({"provider": provider}),
        )],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.store, command_id).await;
    }
    // The event is the removal: the key of a Provider the record no longer
    // holds leaves only once that removal is recorded, so a refusal above or a
    // failed append never loses it.
    context.secrets.discard_provider_key(provider);

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Builds a Provider plan from a catalog vendor.
async fn catalog_plan(
    context: &CommandContext<'_>,
    vendor: &str,
    base_url: Option<String>,
    protocol: Option<ProviderProtocol>,
) -> Result<ProviderPlan, ApiError> {
    let catalog = context
        .catalog
        .catalog()
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let provider = catalog.provider(vendor).ok_or_else(|| {
        ApiError::invalid_argument(format!("the catalog has no vendor {vendor:?}"))
    })?;
    let catalog_protocol = provider.protocol().ok_or_else(|| {
        ApiError::invalid_argument(format!(
            "the catalog vendor {vendor:?} speaks no protocol Neha implements"
        ))
    })?;
    let protocol = protocol.unwrap_or(catalog_protocol);
    let base_url = base_url
        .filter(|url| !url.trim().is_empty())
        .or_else(|| provider.base_url())
        .ok_or_else(|| {
            ApiError::invalid_argument(format!(
                "the catalog vendor {vendor:?} names no usable base URL; pass --base-url"
            ))
        })?;
    if base_url.contains("${") {
        return Err(ApiError::invalid_argument(
            "the base URL still contains a catalog template; pass the resolved --base-url",
        ));
    }
    let models = provider.models_for_space(protocol);
    if models.is_empty() {
        return Err(ApiError::invalid_argument(format!(
            "the catalog vendor {vendor:?} names no usable Models"
        )));
    }
    let default_model = Some(provider.default_model_name().ok_or_else(|| {
        ApiError::invalid_argument(format!(
            "the catalog vendor {vendor:?} names no Model that can call tools"
        ))
    })?);

    Ok(ProviderPlan {
        provider: Id::new(),
        protocol,
        base_url,
        vendor: Some(vendor.to_owned()),
        models,
        default_model,
    })
}

/// Records a Provider and its encrypted key.
async fn record_provider(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    plan: ProviderPlan,
    api_key: String,
    thinking: Option<ThinkingLevel>,
) -> Result<Outcome, ApiError> {
    // The mapping is normalized and checked once, and the result is what the
    // projection and the record hold. A catalog connection derives its own
    // mapping, so its empty "accepts no level" stands.
    let entries: Vec<(ModelView, Value)> = plan
        .models
        .iter()
        .map(|model| {
            let thinking = declared_thinking(model, plan.protocol, plan.vendor.is_some())?;
            Ok(recorded_model_entry(
                Id::new(),
                plan.provider,
                model,
                thinking,
            ))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let model_views: Vec<ModelView> = entries.iter().map(|(view, _)| view.clone()).collect();
    let models: Vec<Value> = entries.iter().map(|(_, data)| data.clone()).collect();
    // A Provider add or connect makes one of its Models the Space's default.
    // That may strand a Bot that inherits the default and keeps a thinking
    // level: refuse the write before anything is recorded.
    let default_index = plan
        .default_model
        .as_ref()
        .and_then(|name| plan.models.iter().position(|model| &model.name == name))
        .unwrap_or(0);
    let default_view = model_views
        .get(default_index)
        .ok_or_else(|| ApiError::invalid_argument("the default Model is not declared"))?
        .clone();
    let default_model = models
        .get(default_index)
        .map(|data| data["id"].clone())
        .ok_or_else(|| ApiError::invalid_argument("the default Model is not declared"))?;
    // A Provider write brings a default Model with it. Bot selection changes
    // take this lock, so holding it keeps a Bot from choosing against the old
    // default between the check and the event.
    let _decisions = context.approvals.lock().await;
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        check_default_model(&state, &default_view)?;
    }
    let protocol = serde_json::to_value(plan.protocol).map_err(json_error)?;
    let thinking = thinking.or(Some(ThinkingLevel::Medium));
    let data = json!({
        "provider": plan.provider,
        "protocol": protocol,
        "base_url": plan.base_url,
        "models": models,
        "default_model": default_model,
        "thinking": thinking,
        "vendor": plan.vendor,
    });
    let result = json!({
        "provider": plan.provider,
        "protocol": plan.protocol,
        "base_url": plan.base_url,
        "models": models,
    });
    context
        .secrets
        .store_provider_key(plan.provider, &api_key)
        .map_err(|_| ApiError::internal("cannot store the Provider key"))?;
    let draft = EventDraft::new(EventKind::ProviderAdded, Author::User(account.id), data);
    let appended = match append(
        context.store,
        context.state,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            context.secrets.discard_provider_key(plan.provider);
            return Err(error);
        }
    };
    if appended.existing {
        context.secrets.discard_provider_key(plan.provider);
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Refreshes a Provider's Model list from the catalog or its own endpoint.
pub(super) async fn provider_refresh(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    // The default is read before the Provider answers and written after it:
    // hold the Provider writes so a default change cannot land in between.
    let _provider_write = context.provider_writes.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let (view, api_key) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .providers
            .get(&provider)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        let api_key = context
            .secrets
            .provider_key(provider)
            .map_err(|_| ApiError::internal("the Provider key is missing"))?;
        (view, api_key)
    };
    let protocol = provider_protocol(&view)?;
    let old_models: HashMap<String, ModelView> = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .models
            .values()
            .filter(|model| model.provider == provider)
            .map(|model| (model.name.clone(), model.clone()))
            .collect()
    };
    let old_default = old_models
        .values()
        .find(|model| model.is_default)
        .map(|model| model.name.clone());
    let was_space_default = old_default.is_some();
    let (specs, default_name) = if let Some(vendor) = view.vendor.as_deref() {
        // The refresh derives the same values the connection recorded, so an
        // Admin's protocol override survives it.
        let plan =
            catalog_plan(context, vendor, Some(view.base_url.clone()), Some(protocol)).await?;
        (plan.models, plan.default_model)
    } else {
        let specs = discover_models(&view.base_url, &api_key)
            .await?
            .into_iter()
            .map(|name| {
                // Discovery names the Models; the Admin's existing
                // capabilities for one are still the better answer.
                if let Some(model) = old_models.get(&name) {
                    ModelSpec {
                        name,
                        context_limit: model.context_limit,
                        max_output: model.max_output,
                        reads_images: model.reads_images,
                        thinks: model.thinks,
                        tools: model.tools,
                        // A Model whose name stays keeps the mapping an Admin
                        // gave it; only a newly discovered Model starts plain.
                        thinking: model.thinking.clone(),
                        thinking_levels: Vec::new(),
                    }
                } else {
                    default_model_spec(name)
                }
            })
            .collect();
        (specs, old_default.clone())
    };
    if specs.is_empty() {
        return Err(ApiError::invalid_argument(
            "the Provider listed no Models; keep the current ones",
        ));
    }
    let mut entries: Vec<(ModelView, Value)> = specs
        .iter()
        .map(|model| {
            let id = old_models
                .get(&model.name)
                .map_or_else(Id::new, |old| old.id);
            let thinking = declared_thinking(model, protocol, view.vendor.is_some())?;
            Ok(recorded_model_entry(id, provider, model, thinking))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let models: Vec<Value> = entries.iter().map(|(_, data)| data.clone()).collect();
    let default_name = if was_space_default {
        old_default
            .filter(|name| specs.iter().any(|model| &model.name == name))
            .or_else(|| default_name.filter(|name| specs.iter().any(|model| &model.name == name)))
            .or_else(|| {
                specs
                    .iter()
                    .find(|model| model.tools)
                    .or_else(|| specs.first())
                    .map(|model| model.name.clone())
            })
    } else {
        None
    };
    let default_model = default_name.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|(view, _)| view.name == name)
            .map(|(view, _)| json!(view.id))
    });
    for (view, _) in &mut entries {
        view.is_default = default_model.as_ref() == Some(&json!(view.id));
    }
    // The refresh replaces this Provider's Models and may move the Space's
    // default. Bot selection changes take the same lock as this write, so the
    // check below and the event cannot interleave with one; the record's final
    // state must leave every affected Bot runnable. A Bot whose Model retires
    // starts inheriting the default, so the check works on the Model set the
    // event would leave behind.
    let _decisions = context.approvals.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut post: HashMap<Id, ModelView> = state
            .models
            .iter()
            .filter(|(id, _)| !old_models.values().any(|old| &old.id == *id))
            .map(|(id, model)| (*id, model.clone()))
            .collect();
        for (view, _) in &entries {
            post.insert(view.id, view.clone());
        }
        let default_id = default_model
            .as_ref()
            .and_then(Value::as_str)
            .and_then(|id| id.parse::<Id>().ok())
            .or_else(|| {
                post.values()
                    .find(|model| model.is_default)
                    .map(|model| model.id)
            });
        // The default Model itself must stay usable, even when no Bot is
        // affected by this refresh.
        if let Some(default_id) = default_id
            && let Some(model) = post.get(&default_id)
            && !model.tools
        {
            return Err(ApiError::invalid_argument(
                "the new default Model cannot call tools, so a Bot cannot use it",
            ));
        }
        // Every affected Bot's actual Model: its own when it survives (a kept
        // name may come back with other capabilities), else the default it
        // falls back to. Errors carry counts, never another account's Bot
        // name.
        let mut unusable = 0_usize;
        let mut cannot_think = 0_usize;
        let mut unaccepted = 0_usize;
        for bot in state.bots.values() {
            let affected = match bot.model {
                Some(selected) => {
                    old_models.values().any(|old| old.id == selected)
                        || !post.contains_key(&selected)
                }
                None => was_space_default,
            };
            if !affected {
                continue;
            }
            let Some(model) = bot
                .model
                .and_then(|selected| post.get(&selected))
                .or_else(|| default_id.and_then(|id| post.get(&id)))
            else {
                continue;
            };
            if !model.tools {
                unusable += 1;
                continue;
            }
            if let Some(level) = bot.thinking {
                if !model.thinks {
                    cannot_think += 1;
                } else if !model.accepted_thinking().contains(&level) {
                    unaccepted += 1;
                }
            }
        }
        if unusable > 0 {
            return Err(ApiError::invalid_argument(format!(
                "refreshing the Provider would leave {unusable} Bot(s) with a Model that cannot call tools; choose a Model for them first"
            )));
        }
        if cannot_think > 0 {
            return Err(ApiError::invalid_argument(format!(
                "refreshing the Provider would leave {cannot_think} Bot(s) with a thinking level their Model cannot think; reset their thinking levels first"
            )));
        }
        if unaccepted > 0 {
            return Err(ApiError::invalid_argument(format!(
                "refreshing the Provider would leave {unaccepted} Bot(s) with a thinking level their Model does not accept; reset their thinking levels first"
            )));
        }
    }
    let data = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    let result = json!({"provider": provider, "models": models});
    let appended = append(
        context.store,
        context.state,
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

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Makes one Model the Space's default Model.
///
/// The default belongs to the Model's Provider: the record gets the Provider's
/// current Models again with this one named as their default, so a Model keeps
/// its identity and the projection holds exactly one default.
pub(super) async fn model_default(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.provider_writes.lock().await;
    // A default change and a Bot's own selection answer one question: which
    // Model and level a Bot runs with. Bot changes already hold this lock, so
    // taking it here keeps a Bot from choosing a level against the old default
    // between the check below and the event.
    let _decisions = context.approvals.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let (provider, models) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected = state
            .models
            .get(&model)
            .ok_or_else(|| ApiError::not_found("no such Model"))?;
        let provider = selected.provider;
        if !state.providers.contains_key(&provider) {
            return Err(ApiError::invalid_argument("the Model has no Provider"));
        }
        check_default_model(&state, selected)?;
        let mut provider_models: Vec<&ModelView> = state
            .models
            .values()
            .filter(|view| view.provider == provider)
            .collect();
        // The record names the Models in a stable order, whatever order the
        // projection's map holds them in.
        provider_models.sort_by_key(|view| view.id);
        let models: Vec<Value> = provider_models
            .iter()
            .map(|view| recorded_model(view))
            .collect();
        (provider, models)
    };
    let data = json!({
        "provider": provider,
        "models": models,
        "default_model": model,
    });
    let result = json!({
        "provider": provider,
        "models": models,
        "default_model": model,
    });
    let appended = append(
        context.store,
        context.state,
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
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Replaces the values a manual Model sends for its thinking levels.
///
/// A catalog vendor's Models keep the values their catalog entry derives, so
/// only a manual Provider's Model is editable. The write re-states the
/// Provider's whole current Model list on the existing models-updated event,
/// which keeps every sibling's identity and mapping.
pub(super) async fn model_thinking_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
    levels: Option<Vec<ThinkingLevelInput>>,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.provider_writes.lock().await;
    // The Bot stranding check and the event answer one question with a run's
    // selection, so they hold the same lock the selection takes.
    let _decisions = context.approvals.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let (provider, models, default_model) = {
        let state = context
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected = state
            .models
            .get(&model)
            .ok_or_else(|| ApiError::not_found("no such Model"))?;
        let provider = selected.provider;
        let provider_view = state
            .providers
            .get(&provider)
            .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
        if provider_view.vendor.is_some() {
            return Err(ApiError::invalid_argument(
                "a catalog vendor's Models keep the values their catalog entry derives",
            ));
        }
        let protocol = provider_protocol(provider_view)?;
        let thinking = match levels {
            // A reset restores the protocol's default values, but a Model
            // recorded without a mapping stays a nonthinking Model.
            None if selected.thinking.is_some() => Some(Thinking::defaults(protocol)),
            None => None,
            Some(levels) => {
                let options = levels
                    .into_iter()
                    .map(|input| {
                        Ok(ThinkingOption {
                            level: input.level,
                            api: thinking_api_value(protocol, input.api)?,
                        })
                    })
                    .collect::<Result<Vec<_>, ApiError>>()?;
                Some(checked_thinking(options, protocol)?)
            }
        };
        let thinks = thinking.as_ref().is_some_and(Thinking::is_thinking);
        let accepted: Vec<ThinkingLevel> =
            thinking.as_ref().map(Thinking::levels).unwrap_or_default();
        // Every Bot that runs on the edited Model must stay runnable: one
        // pinned to it, and one inheriting it as the Space default. Counts
        // never name another account's Bot.
        let default_id = state
            .models
            .values()
            .find(|view| view.is_default)
            .map(|view| view.id);
        let (mut cannot_think, mut unaccepted) = (0_usize, 0_usize);
        for bot in state.bots.values() {
            if bot.model.or(default_id) != Some(model) {
                continue;
            }
            let Some(level) = bot.thinking else {
                continue;
            };
            if !thinks {
                cannot_think += 1;
            } else if !accepted.contains(&level) {
                unaccepted += 1;
            }
        }
        if cannot_think > 0 {
            return Err(ApiError::invalid_argument(format!(
                "the edit would leave {cannot_think} Bot(s) with a thinking level their Model cannot think; reset their thinking levels first"
            )));
        }
        if unaccepted > 0 {
            return Err(ApiError::invalid_argument(format!(
                "the edit would leave {unaccepted} Bot(s) with a thinking level their Model does not accept; reset their thinking levels first"
            )));
        }
        let mut edited = selected.clone();
        edited.thinking = thinking;
        edited.thinks = thinks;
        edited.thinking_levels = legacy_thinking_levels(edited.thinking.as_ref());
        let mut provider_models: Vec<&ModelView> = state
            .models
            .values()
            .filter(|view| view.provider == provider)
            .collect();
        provider_models.sort_by_key(|view| view.id);
        let models: Vec<Value> = provider_models
            .iter()
            .map(|view| {
                if view.id == model {
                    recorded_model(&edited)
                } else {
                    recorded_model(view)
                }
            })
            .collect();
        // The default belongs to one Provider; a write by another Provider
        // names none, so a replay cannot erase it.
        let default_model =
            default_id.filter(|default| provider_models.iter().any(|view| view.id == *default));
        (provider, models, default_model)
    };
    let data = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    let result = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    let appended = append(
        context.store,
        context.state,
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
        return recorded_outcome(context.store, command_id).await;
    }

    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Lists every Provider the catalog knows.
pub(super) async fn catalog_list(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    let catalog = context.catalog.catalog().await.map_err(catalog_error)?;
    let providers: Vec<Value> = catalog
        .providers()
        .map(|provider| {
            json!({
                "id": provider.id,
                "name": provider.name,
                "npm": provider.npm,
                "protocol": provider.protocol(),
                "selectable": provider.selectable(),
                "api": provider.base_url(),
                "env": provider.env,
                "doc": provider.doc,
                "model_count": provider.models.len(),
            })
        })
        .collect();

    Ok(Outcome {
        committed: None,
        result: Value::Array(providers),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Shows the catalog cache state.
pub(super) async fn catalog_status(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    let status = context.catalog.status().await.map_err(catalog_error)?;
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(status).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Fetches the catalog again.
pub(super) async fn catalog_refresh(
    context: &CommandContext<'_>,
    _account: &Account,
    command_id: Id,
    fingerprint: String,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let refreshed = context.catalog.refresh().await.map_err(catalog_error)?;
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(refreshed).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

fn catalog_error(error: crate::catalog::CatalogError) -> ApiError {
    ApiError::unavailable(error.to_string())
}

/// Asks an OpenAI-compatible endpoint for its Model names.
async fn discover_models(base_url: &str, api_key: &str) -> Result<Vec<String>, ApiError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| ApiError::internal("cannot build the discovery client"))?;
    let response = client
        .get(format!("{}/models", base_url.trim_end_matches('/')))
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|error| {
            ApiError::unavailable(format!(
                "the Provider did not list its Models: {error}; declare them with --model"
            ))
        })?;
    if !response.status().is_success() {
        return Err(ApiError::invalid_argument(format!(
            "the Provider answered {} when asked for its Models; declare them with --model",
            response.status()
        )));
    }
    let body: Value = response.json().await.map_err(|_| {
        ApiError::invalid_argument(
            "the Provider's Model list is not JSON; declare them with --model",
        )
    })?;
    let entries = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default();
    let mut names = Vec::new();
    for entry in entries {
        let name = entry
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| entry.as_str());
        if let Some(name) = name
            && !name.trim().is_empty()
            && !names.iter().any(|seen| seen == name)
        {
            names.push(name.to_owned());
        }
    }
    if names.is_empty() {
        return Err(ApiError::invalid_argument(
            "the Provider listed no Models; declare them with --model",
        ));
    }

    Ok(names)
}

/// Checks that a Model can be the Space's default.
///
/// Every Bot that inherits the default and keeps its own thinking level must
/// be able to run with the Model, and the Model must call tools. A Provider
/// write may move the default, so it checks this before recording anything,
/// exactly as an Admin's `model default` does.
fn check_default_model(state: &State, model: &ModelView) -> Result<(), ApiError> {
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Model cannot call tools, so a Bot cannot use it",
        ));
    }
    let mut cannot_think = 0_usize;
    let mut unaccepted = 0_usize;
    for bot in state.bots.values() {
        let Some(level) = bot.thinking else {
            continue;
        };
        if bot.model.is_some() {
            continue;
        }
        if !model.thinks {
            cannot_think += 1;
        } else if !model.accepted_thinking().contains(&level) {
            unaccepted += 1;
        }
    }
    if cannot_think > 0 {
        return Err(ApiError::invalid_argument(format!(
            "the new default Model cannot think, but {cannot_think} Bot(s) using the Space's default keep a thinking level; reset their thinking levels first"
        )));
    }
    if unaccepted > 0 {
        return Err(ApiError::invalid_argument(format!(
            "the new default Model does not accept the thinking level of {unaccepted} Bot(s) using the Space's default; reset their thinking levels first"
        )));
    }

    Ok(())
}

/// Lists the Providers the record holds, without changing their order.
pub(super) fn provider_list(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        serde_json::to_value(state.providers.values().collect::<Vec<_>>()).map_err(json_error)
    })
}

/// Lists the Models the record holds, without changing their order.
pub(super) fn model_list(context: &CommandContext<'_>) -> Result<Outcome, ApiError> {
    read(context.state, |state| {
        serde_json::to_value(state.models.values().collect::<Vec<_>>()).map_err(json_error)
    })
}
