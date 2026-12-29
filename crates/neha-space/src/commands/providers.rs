//! The commands that connect Providers, choose the Space's Models, and read
//! the models.dev catalog.
//!
//! Provider writes are serialized by `CommandContext::provider_writes`; a
//! refresh reads the record's default before its HTTP call and writes after
//! it, so each Provider write re-checks the command table under that lock.

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    ProviderEdit, ProviderProtocol, Thinking, ThinkingApi, ThinkingLevel, ThinkingOption,
};
use serde_json::Value;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::{ModelView, ProviderView, State};
use neha_record_sql::store::{AppendRequest, ProjectedStore, QuotaPolicyWrite};
use neha_space_api::responses::{
    CatalogVendor, ModelDefaultResult, ProviderEditResult, ProviderKeyResult,
};

use super::provider_metadata::{
    adapt_provider_models_for_protocol, edit_provider_models, ensure_event_fits, recorded_model,
};
use super::{
    Outcome, ProvidersEnv, append_request, append_with_secrets, ensure_primary_bot,
    existing_outcome, json_error, recorded_outcome, replay_owned, replay_owned_with, store_error,
};

/// The longest Provider name an Admin may set, in UTF-8 bytes.
pub(super) const MAX_PROVIDER_NAME_BYTES: usize = 80;

/// Checks whether `account` may modify `provider` (`owner` for Personal, Admin for Space).
///
/// When `allow_disabled_personal` is `false`, mutating or refreshing a Personal
/// Provider is refused while Personal Providers are disabled for the Space.
/// Removal passes `true` so owners can still clean up existing Personal Providers.
pub(super) fn require_provider_write_access(
    state: &State,
    provider: &ProviderView,
    account: &Account,
    admin_action: &str,
    allow_disabled_personal: bool,
) -> Result<(), ApiError> {
    if let Some(owner) = provider.owner {
        if owner != account.id {
            return Err(ApiError::not_found("no such Provider"));
        }
        if !allow_disabled_personal && !state.allow_personal_providers() {
            return Err(ApiError::forbidden(
                crate::model::personal::DISABLED_MESSAGE,
            ));
        }
        return Ok(());
    }
    if !account.is_admin {
        return Err(ApiError::forbidden(format!(
            "only the Admin {admin_action}"
        )));
    }
    Ok(())
}

/// Returns a recorded Provider or Model command's outcome, but only to the
/// User who ran it (falling back to the pre-78 Personal Provider `owner`
/// marker when `actor_id` and `result["user"]` are absent).
pub(super) async fn replay_provider_owned(
    store: &ProjectedStore,
    command_id: Id,
    fingerprint: &str,
    account: &Account,
) -> Result<Option<Outcome>, ApiError> {
    replay_owned_with(store, command_id, fingerprint, account, |result| {
        result
            .get("owner")
            .and_then(Value::as_str)
            .and_then(|owner| owner.parse::<Id>().ok())
    })
    .await
}

// The default-Model helpers live in `crate::model` so the Bot tier can
// resolve the same effective default without depending on the command tier.
use crate::model::deployment::{
    effective_space_default_model_id, load_deployment_catalog, try_load_deployment_catalog,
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

/// Adds the first-Bot offer to the Provider write that made it possible.
///
/// The Space can run a Bot once it has a default Model, so the write that
/// establishes one is the Owner's first-run trigger. The transaction that
/// recorded the Provider stays separate from the offer: a retry names the
/// same deterministic offer command.
pub(super) async fn with_primary_bot_offer(
    context: &ProvidersEnv<'_>,
    account: &Account,
    mut outcome: Outcome,
) -> Result<Outcome, ApiError> {
    match ensure_primary_bot(&context.workspace(), account).await {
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

/// Checks one Admin-entered Provider address as a URL the Space can call.
///
/// Parsing rather than prefix matching rejects a bare `http://` (no host), a
/// non-http scheme, and any text a URL cannot hold.
pub(super) fn checked_provider_base_url(base_url: &str) -> Result<&str, ApiError> {
    let base_url = base_url.trim();
    let valid = reqwest::Url::parse(base_url)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some());
    if !valid {
        return Err(ApiError::invalid_argument(
            "a Provider address must be a valid http or https URL",
        ));
    }
    Ok(base_url)
}

/// Checks one Admin-entered Provider name, trimming it and refusing a blank.
pub(super) fn checked_provider_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.len() > MAX_PROVIDER_NAME_BYTES {
        return Err(ApiError::invalid_argument("a Provider name is too long"));
    }
    Ok(name.to_owned())
}

/// Changes a Provider's own fields. A replacement key may ride along, sealed
/// by the same command so the address and credential move together.
pub(super) async fn provider_edit(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderEdit,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _provider_write = context.core.locks.provider_writes().await;
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let field_change = arguments.name.is_some()
        || arguments.enabled.is_some()
        || arguments.base_url.is_some()
        || arguments.protocol.is_some()
        || arguments.metadata_vendor.is_some();
    let model_change = !arguments.add_models.is_empty() || !arguments.remove_models.is_empty();
    let key_change = arguments.api_key.is_some();
    if !field_change && !model_change && !key_change {
        return Err(ApiError::invalid_argument(
            "a Provider edit changes no field",
        ));
    }
    if model_change && (field_change || key_change) {
        return Err(ApiError::invalid_argument(
            "a Model change commits separately from Provider fields or a key",
        ));
    }
    // Removing a Model, pausing a Provider, changing its protocol (which can
    // migrate Model thinking mappings), and a Bot choosing a Model are ordered
    // by the approvals lock, so a Bot cannot observe an inconsistent pairing.
    let pausing = arguments.enabled == Some(false);
    let _decisions = if model_change || pausing || arguments.protocol.is_some() {
        Some(context.core.locks.approvals().await)
    } else {
        None
    };
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .map_err(store_error)?;
    let (owner, vendor, provider_view) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let provider = state
            .providers
            .get(&arguments.provider)
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        require_provider_write_access(&state, provider, account, "changes a Provider", false)?;
        (provider.owner, provider.vendor.clone(), provider.clone())
    };
    if let Some(name) = &arguments.name {
        checked_provider_name(name)?;
    }
    if let Some(base_url) = &arguments.base_url {
        checked_provider_base_url(base_url)?;
    }
    if let Some(metadata_vendor) = &arguments.metadata_vendor {
        let metadata_vendor = metadata_vendor.trim();
        if !metadata_vendor.is_empty() {
            if vendor.is_some() {
                return Err(ApiError::invalid_argument(
                    "a catalog Provider takes its metadata from the vendor it was connected from",
                ));
            }
            let catalog = context
                .plugins
                .catalog
                .catalog()
                .await
                .map_err(catalog_error)?;
            if catalog.provider(metadata_vendor).is_none() {
                return Err(ApiError::invalid_argument(format!(
                    "the catalog has no vendor {metadata_vendor:?}"
                )));
            }
        }
    }
    // Only pausing a Space Provider can move the Space's default Model, and a
    // Deployment default can mean the local default is not the effective one.
    // A Personal Provider never holds it, so its edits must not depend on the
    // hosting directory being reachable.
    if arguments.enabled == Some(false) && owner.is_none() {
        let deployment = try_load_deployment_catalog(
            context.billing.delegated_models(context.core.space_id),
            Some((context.core.identity, account.id)),
        )
        .await?;
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if let Some(default) =
            effective_space_default_model_id(&state, &policy, deployment.as_ref())
            && state
                .models
                .get(&default)
                .is_some_and(|model| model.provider == arguments.provider)
        {
            return Err(ApiError::invalid_argument(
                "the Provider that holds the Space's default Model cannot be disabled; choose another default first",
            ));
        }
    }
    // The incremental Model edit (or protocol-driven thinking migration)
    // resolves and validates under the same lock, then records one
    // models-updated event beside the Provider event.
    let models_change = if model_change {
        if vendor.is_some() {
            return Err(ApiError::invalid_argument(
                "a catalog Provider takes its Models from the catalog",
            ));
        }
        if provider_view.enabled == Some(false) {
            return Err(ApiError::invalid_argument(
                "a paused Provider cannot add or remove Models; resume it first",
            ));
        }
        Some(
            edit_provider_models(
                context,
                &provider_view,
                arguments.add_models.clone(),
                arguments.remove_models.clone(),
            )
            .await?,
        )
    } else if let Some(protocol) = arguments.protocol {
        let mut effective = provider_view.clone();
        if let Some(metadata_vendor) = &arguments.metadata_vendor {
            let trimmed = metadata_vendor.trim();
            effective.metadata_vendor = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        adapt_provider_models_for_protocol(context, &effective, protocol).await?
    } else {
        None
    };
    let trimmed = |s: String| s.trim().to_owned();
    let mut edit = ProviderEditResult {
        provider: arguments.provider,
        name: arguments.name.map(trimmed),
        enabled: arguments.enabled,
        base_url: arguments.base_url.map(trimmed),
        protocol: arguments.protocol,
        metadata_vendor: arguments.metadata_vendor.map(trimmed),
        owner,
        models: None,
        default_model: None,
        scope: provider_view.scope,
    };
    let secret_write = match &arguments.api_key {
        Some(api_key) => {
            if api_key.trim().is_empty() {
                return Err(ApiError::invalid_argument("a Provider key cannot be empty"));
            }
            Some(
                context
                    .secrets
                    .provider_keys
                    .seal_provider_key_write(arguments.provider, api_key)
                    .map_err(|_| ApiError::internal("cannot store the Provider key"))?,
            )
        }
        None => None,
    };
    let mut drafts = Vec::with_capacity(3);
    if field_change {
        let data = serde_json::to_value(neha::record::ProviderUpdated {
            provider: edit.provider,
            owner,
            name: edit.name.clone(),
            enabled: edit.enabled,
            base_url: edit.base_url.clone(),
            protocol: edit.protocol.map(|value| value.as_str().to_owned()),
            metadata_vendor: edit.metadata_vendor.clone(),
        })
        .map_err(json_error)?;
        ensure_event_fits(&data)?;
        drafts.push(EventDraft::new(
            EventKind::ProviderUpdated,
            Author::User(account.id),
            data,
        ));
    }
    if let Some(change) = models_change {
        let update = neha_space_api::responses::ProviderModelsUpdatedResult {
            provider: edit.provider,
            models: change.models,
            default_model: change.default_model,
            owner,
        };
        let models_data = serde_json::to_value(&update).map_err(json_error)?;
        ensure_event_fits(&models_data)?;
        edit.models = Some(update.models);
        edit.default_model = Some(update.default_model);
        drafts.push(EventDraft::new(
            EventKind::ProviderModelsUpdated,
            Author::User(account.id),
            models_data,
        ));
    }
    if secret_write.is_some() {
        let key_data = serde_json::to_value(neha::record::ProviderKeyReplaced {
            provider: edit.provider,
            owner,
        })
        .map_err(json_error)?;
        ensure_event_fits(&key_data)?;
        drafts.push(EventDraft::new(
            EventKind::ProviderKeyReplaced,
            Author::User(account.id),
            key_data,
        ));
    }
    let result = serde_json::to_value(edit).map_err(json_error)?;
    ensure_event_fits(&result)?;
    let _commit = context.core.locks.provider_commit().await;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_write.into_iter().collect(),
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

pub(super) async fn provider_remove(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _provider_write = context.core.locks.provider_writes().await;
    // A Bot selection and an approval answer change under the approvals lock.
    // Holding it orders this removal against them; the removal reads no Bots.
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let owner = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .providers
            .get(&provider)
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        require_provider_write_access(&state, view, account, "removes a Provider", true)?;
        view.owner
    };
    let result = serde_json::to_value(ProviderKeyResult { provider, owner }).map_err(json_error)?;
    let secret_write = context
        .secrets
        .provider_keys
        .delete_provider_key_write(provider)
        .map_err(|_| ApiError::internal("cannot remove the Provider key"))?;
    let _commit = context.core.locks.provider_commit().await;
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::ProviderRemoved,
            Author::User(account.id),
            result.clone(),
        )],
        Some(result.clone()),
        vec![secret_write],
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

/// Makes one Model the Space's default Model.
///
/// The default belongs to the Model's Provider: the record gets the Provider's
/// current Models again with this one named as their default, so a Model keeps
/// its identity and the projection holds exactly one default.
pub(super) async fn model_default(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let outcome = {
        let _provider_write = context.core.locks.provider_writes().await;
        // A default change and a Bot's own selection both change what a Bot runs
        // with. Holding this lock orders them.
        let _decisions = context.core.locks.approvals().await;
        if let Some(outcome) =
            replay_owned(context.core.store, command_id, &fingerprint, account).await?
        {
            return Ok(outcome);
        }
        let local_target = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if let Some(selected) = state.models.get(&model) {
                let provider_id = selected.provider;
                let provider_view = state
                    .providers
                    .get(&provider_id)
                    .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
                if let Some(owner) = crate::model::personal::owner_of(&state, selected) {
                    if owner != account.id {
                        return Err(ApiError::not_found("no such Model"));
                    }
                    return Err(ApiError::invalid_argument(
                        "a Personal Model cannot be the Space's default Model",
                    ));
                }
                if provider_view.enabled == Some(false) {
                    return Err(ApiError::invalid_argument(
                        "a paused Provider cannot hold the Space's default Model",
                    ));
                }
                check_default_model(selected)?;
                let mut provider_models: Vec<&ModelView> = state
                    .models
                    .values()
                    .filter(|view| view.provider == provider_id)
                    .collect();
                provider_models.sort_by_key(|view| view.id);
                let models = provider_models.into_iter().map(recorded_model).collect();
                Some((provider_id, models))
            } else {
                None
            }
        };
        if let Some((provider, models)) = local_target {
            let result = serde_json::to_value(ModelDefaultResult::Space {
                provider,
                models,
                default_model: model,
            })
            .map_err(json_error)?;
            ensure_event_fits(&result)?;
            let request = AppendRequest::new(
                command_id,
                fingerprint,
                vec![EventDraft::new(
                    EventKind::ProviderModelsUpdated,
                    Author::User(account.id),
                    result.clone(),
                )],
            )
            .with_actor(account.id)
            .with_result(result.clone())
            .with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
                updated_at: context.core.expiry.clock().now().as_microseconds(),
                updated_by: Some(account.id),
            });
            let _commit = context.core.locks.provider_commit().await;
            let appended = append_request(context.core.store, request).await?;
            if appended.existing {
                return recorded_outcome(context.core.store, command_id).await;
            }

            Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued: Vec::new(),
                events: appended.events,
            }
        } else {
            let deployment = try_load_deployment_catalog(
                context.billing.delegated_models(context.core.space_id),
                Some((context.core.identity, account.id)),
            )
            .await?;
            let selected = deployment
                .as_ref()
                .and_then(|catalog| catalog.models.iter().find(|view| view.id == model))
                .ok_or_else(|| ApiError::not_found("no such Model"))?;
            check_default_model(selected)?;
            let result = serde_json::to_value(ModelDefaultResult::Deployment {
                provider: selected.provider,
                default_model: model,
                scope: selected.scope,
            })
            .map_err(json_error)?;
            let write = QuotaPolicyWrite::SetDefaultDeploymentModel {
                model,
                updated_at: context.core.expiry.clock().now().as_microseconds(),
                updated_by: Some(account.id),
            };
            if let Some(record) = context
                .core
                .store
                .usage()
                .set_quota_policy_with_command(
                    write,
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
            Outcome {
                committed: None,
                result,
                queued: Vec::new(),
                events: Vec::new(),
            }
        }
    };
    with_primary_bot_offer(context, account, outcome).await
}

/// Lists every Provider the catalog knows.
pub(super) async fn catalog_list(context: &ProvidersEnv<'_>) -> Result<Outcome, ApiError> {
    let catalog = context
        .plugins
        .catalog
        .catalog()
        .await
        .map_err(catalog_error)?;
    let providers: Vec<CatalogVendor> = catalog
        .providers()
        .map(|provider| CatalogVendor {
            id: provider.id.clone(),
            name: provider.name.clone(),
            npm: provider.npm.clone(),
            protocol: provider.protocol(),
            selectable: provider.selectable(),
            api: provider.base_url(),
            env: provider.env.clone(),
            doc: provider.doc.clone(),
            model_count: provider.models.len(),
            supports_speech: provider.supports_speech(),
        })
        .collect();

    Outcome::read(providers)
}

/// Shows the catalog cache state.
pub(super) async fn catalog_status(context: &ProvidersEnv<'_>) -> Result<Outcome, ApiError> {
    let status = context
        .plugins
        .catalog
        .status()
        .await
        .map_err(catalog_error)?;
    Outcome::read(status)
}

/// Fetches the catalog again.
pub(super) async fn catalog_refresh(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let refreshed = context
        .plugins
        .catalog
        .refresh()
        .await
        .map_err(catalog_error)?;
    Outcome::read(refreshed)
}

pub(super) fn catalog_error(error: crate::catalog::CatalogError) -> ApiError {
    ApiError::unavailable(error.to_string())
}

/// Checks that a Model can be the Space's default.
///
/// A Provider write may move the default, so it checks this before recording
/// anything, exactly as an Admin's `model default` does.
fn check_default_model(model: &ModelView) -> Result<(), ApiError> {
    if model
        .overrides
        .as_ref()
        .and_then(|overrides| overrides.enabled)
        == Some(false)
    {
        return Err(ApiError::invalid_argument(
            "a paused Model cannot be the Space's default Model",
        ));
    }
    if model.is_voice_only() {
        return Err(ApiError::invalid_argument(if model.realtime.is_some() {
            "a realtime Model cannot be the Space's default Model"
        } else {
            "a speech Model cannot be the Space's default Model"
        }));
    }
    if !model.tools {
        return Err(ApiError::invalid_argument(
            "the Model cannot call tools, so a Bot cannot use it",
        ));
    }

    Ok(())
}

/// Lists the Providers visible to `account`: Deployment hosted, Space, and the
/// caller's own Personal Providers.
pub(super) async fn provider_list(
    context: &ProvidersEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let deployment = load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        Some((context.core.identity, account.id)),
    )
    .await;
    let mut providers: Vec<ProviderView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .providers
            .values()
            .filter(|provider| provider.owner.is_none() || provider.owner == Some(account.id))
            .cloned()
            .collect()
    };
    if let Some(deployment) = deployment {
        providers.extend(deployment.providers);
    }
    Outcome::read(providers)
}

/// Lists the Models visible to `account`: Deployment hosted, Space, and the
/// caller's own Personal Models, marking the single effective Space default.
pub(super) async fn model_list(
    context: &ProvidersEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let deployment = load_deployment_catalog(
        context.billing.delegated_models(context.core.space_id),
        Some((context.core.identity, account.id)),
    )
    .await;
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .unwrap_or_default();
    let (mut models, effective_default) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let effective_default =
            effective_space_default_model_id(&state, &policy, deployment.as_ref());
        let models: Vec<ModelView> = state
            .models
            .values()
            .filter(|model| {
                state
                    .providers
                    .get(&model.provider)
                    .is_some_and(|provider| {
                        provider.owner.is_none() || provider.owner == Some(account.id)
                    })
            })
            .cloned()
            .collect();
        (models, effective_default)
    };
    if let Some(deployment) = deployment {
        models.extend(deployment.models);
    }
    for model in &mut models {
        model.is_default = Some(model.id) == effective_default;
    }
    Outcome::read(models)
}
