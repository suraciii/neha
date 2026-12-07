//! The commands that connect Providers, choose the Space's Models, and read
//! the models.dev catalog.
//!
//! Provider writes are serialized by `CommandContext::provider_writes`; a
//! refresh reads the record's default before its HTTP call and writes after
//! it, so each Provider write re-checks the command table under that lock.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    ProviderProtocol, ProviderUpdate, Thinking, ThinkingApi, ThinkingLevel, ThinkingOption,
};
use serde_json::{Value, json};

use crate::identity::Account;
use crate::server::ApiError;
use crate::state::ModelView;

use super::provider_metadata::{ensure_event_fits, recorded_model_view};
use super::{
    CommandContext, Outcome, append, ensure_primary_bot, existing, existing_outcome, json_error,
    read, recorded_outcome,
};

/// Checks and normalizes a mapping against the protocol it will speak.
///
/// The same rule guards a Provider connection, a catalog derivation, and an
/// Admin's edit: a level appears once, `off` carries no value, at least one
/// level beyond `off` makes the Model a thinking Model, each value is one the
/// protocol can send, and the levels come out cheapest first.
pub(super) fn checked_thinking(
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
pub(super) fn thinking_api_value(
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

/// Adds the first-Bot offer to the Provider write that made it possible.
///
/// The Space can run a Bot once it has a default Model, so the write that
/// establishes one is the Owner's first-run trigger. The transaction that
/// recorded the Provider stays separate from the offer: a retry names the
/// same deterministic offer command.
pub(super) async fn with_primary_bot_offer(
    context: &CommandContext<'_>,
    account: &Account,
    mut outcome: Outcome,
) -> Result<Outcome, ApiError> {
    match ensure_primary_bot(context, account).await {
        Ok(Some(offer)) => {
            // The offer is its own command. This command's committed cursor
            // stays its last own event, exactly as a retry answers it; the
            // offer's events still reach subscribers beside it.
            outcome.events.extend(offer.events);
        }
        Ok(None) => {}
        // The Provider write already committed. An offer that cannot be
        // written must not turn that success into a failure; the User's next
        // connection makes the same offer again.
        Err(error) => {
            tracing::warn!(
                target: "neha::space",
                event = "primary_bot.offer_failed",
                "the initial Bot offer failed after a Provider write: {error}"
            );
        }
    }
    Ok(outcome)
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
            .read()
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
    // worked until it commits, and put it back when it does not. A stored key
    // that exists but cannot be opened refuses the write: reading it as "no
    // key" would let the rollback delete a key the Admin still needs.
    let previous = match context.secrets.provider_key(arguments.provider).await {
        Ok(key) => Some(key),
        Err(crate::secrets::SecretsError::NotFound) => None,
        Err(_) => return Err(ApiError::internal("cannot read the Provider key")),
    };
    // Store the key and append its event as one step under the commit lock: a
    // queued Run must see either the old key or the recorded new one, never a
    // replacement whose event later fails to land.
    let _commit = context.provider_commit.lock().await;
    context
        .secrets
        .store_provider_key(arguments.provider, &arguments.api_key)
        .await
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
                        .store_provider_key(arguments.provider, &previous)
                        .await;
                }
                None => {
                    context
                        .secrets
                        .discard_provider_key(arguments.provider)
                        .await
                }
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
    // A Bot selection and an approval answer change under the approvals lock.
    // Holding it orders this removal against them; the removal reads no Bots.
    let _decisions = context.approvals.lock().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.providers.contains_key(&provider) {
            return Err(ApiError::not_found("no such Provider"));
        }
    }
    let result = json!({"provider": provider});
    let _commit = context.provider_commit.lock().await;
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
    context.secrets.discard_provider_key(provider).await;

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
    let outcome = {
        let _provider_write = context.provider_writes.lock().await;
        // A default change and a Bot's own selection both change what a Bot runs
        // with. Holding this lock orders them.
        let _decisions = context.approvals.lock().await;
        if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
            return existing_outcome(context.store, command_id, record).await;
        }
        let (provider, models) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let selected = state
                .models
                .get(&model)
                .ok_or_else(|| ApiError::not_found("no such Model"))?;
            let provider = selected.provider;
            if !state.providers.contains_key(&provider) {
                return Err(ApiError::invalid_argument("the Model has no Provider"));
            }
            check_default_model(selected)?;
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
                .map(|view| recorded_model_view(view))
                .collect();
            (provider, models)
        };
        let data = json!({
            "provider": provider,
            "models": models,
            "default_model": model,
        });
        ensure_event_fits(&data)?;
        let result = json!({
            "provider": provider,
            "models": models,
            "default_model": model,
        });
        let _commit = context.provider_commit.lock().await;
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

        Outcome {
            committed: appended.events.last().map(|event| event.seq),
            result,
            queued: Vec::new(),
            events: appended.events,
        }
    };
    with_primary_bot_offer(context, account, outcome).await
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

pub(super) fn catalog_error(error: crate::catalog::CatalogError) -> ApiError {
    ApiError::unavailable(error.to_string())
}

/// Checks that a Model can be the Space's default.
///
/// A Provider write may move the default, so it checks this before recording
/// anything, exactly as an Admin's `model default` does.
fn check_default_model(model: &ModelView) -> Result<(), ApiError> {
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Model cannot call tools, so a Bot cannot use it",
        ));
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
