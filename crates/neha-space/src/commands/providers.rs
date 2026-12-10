//! The commands that connect Providers, choose the Space's Models, and read
//! the models.dev catalog.
//!
//! Provider writes are serialized by `CommandContext::provider_writes`; a
//! refresh reads the record's default before its HTTP call and writes after
//! it, so each Provider write re-checks the command table under that lock.

use std::sync::Arc;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    ProviderEdit, ProviderProtocol, ProviderUpdate, Thinking, ThinkingApi, ThinkingLevel,
    ThinkingOption,
};
use serde_json::{Value, json};

use crate::identity::Account;
use crate::server::{ApiError, DeploymentModelCatalog};
use crate::state::{ModelView, ProviderView, State};
use crate::store::{AppendRequest, CommandRecord, QuotaPolicyWrite};

use super::provider_metadata::{
    ModelsEdit, edit_provider_models, ensure_event_fits, recorded_model_view,
};
use super::{
    CommandContext, Outcome, append_request, append_with_secrets, ensure_primary_bot, existing,
    existing_outcome, json_error, provider_protocol, recorded_outcome, store_error,
};

/// The longest Provider name an Admin may set, in UTF-8 bytes.
pub(super) const MAX_PROVIDER_NAME_BYTES: usize = 80;

/// Checks one Admin-entered Provider name, before trimming it.
pub(super) fn checked_provider_name(name: &str) -> Result<(), ApiError> {
    if name.len() > MAX_PROVIDER_NAME_BYTES {
        return Err(ApiError::invalid_argument("a Provider name is too long"));
    }
    Ok(())
}

/// Reads the name a new Provider is created with; blanks name no Provider.
pub(super) fn created_provider_name(name: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(name) = name else {
        return Ok(None);
    };
    checked_provider_name(name)?;
    Ok(Some(name.trim().to_owned()).filter(|name| !name.is_empty()))
}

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
                "Personal Providers are disabled in this Space",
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

/// Refuses replaying a recorded Personal Provider command to another User.
pub(super) fn check_provider_replay_access(
    record: &CommandRecord,
    account: &Account,
) -> Result<(), ApiError> {
    let recorded_owner = record
        .result
        .as_ref()
        .and_then(|result| result.get("owner"))
        .and_then(Value::as_str)
        .and_then(|owner| owner.parse::<Id>().ok());
    if let Some(owner) = recorded_owner
        && owner != account.id
    {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }
    Ok(())
}

/// Reads the Deployment's catalog for a write that must not guess.
///
/// A read failure is not "no hosted Models": a stale policy or a funded
/// recommendation can only be checked against a real catalog, so writes that
/// may move the default surface the failure and leave the record alone. Read
/// commands use `load_deployment_catalog`, which degrades to the local view.
pub(crate) async fn try_load_deployment_catalog(
    deployment: Option<(Id, &Arc<dyn crate::server::DelegatedModels>)>,
) -> Result<Option<DeploymentModelCatalog>, ApiError> {
    let Some((space_id, delegated)) = deployment else {
        return Ok(None);
    };
    delegated.catalog(space_id).await.map(Some).map_err(|_| {
        ApiError::unavailable("the Deployment's hosted Models could not be read; try again")
    })
}

/// Resolves the single effective Space default Model across Space and Deployment scopes.
pub(crate) fn effective_space_default_model_id(
    state: &State,
    policy: &crate::billing::StoredQuotaPolicy,
    deployment: Option<&DeploymentModelCatalog>,
) -> Option<Id> {
    if let Some(dep_default) = policy.default_deployment_model
        && deployment.is_some_and(|catalog| {
            catalog
                .models
                .iter()
                .any(|model| model.id == dep_default && model.tools)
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
                .any(|model| model.id == *id && model.tools)
        })
    })
}

/// Fetches the Deployment Model catalog when this Space runs under a Control Plane.
pub(crate) async fn load_deployment_catalog(
    deployment: Option<(Id, &Arc<dyn crate::server::DelegatedModels>)>,
) -> Option<DeploymentModelCatalog> {
    let (space_id, delegated) = deployment?;
    match delegated.catalog(space_id).await {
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
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    // A key replacement is a Provider write: it waits for the same lock as an
    // add, refresh, default change, or removal, so no other Provider write
    // lands between the check below and the event.
    let _provider_write = context.locks.provider_writes().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let owner = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let provider = state
            .providers
            .get(&arguments.provider)
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        require_provider_write_access(
            &state,
            provider,
            account,
            "replaces a Provider's key",
            false,
        )?;
        provider.owner
    };
    // The key keeps its bytes; a value that is only whitespace names no key.
    if arguments.api_key.trim().is_empty() {
        return Err(ApiError::invalid_argument("a Provider key cannot be empty"));
    }
    let secret_write = context
        .secrets
        .seal_provider_key_write(arguments.provider, &arguments.api_key)
        .map_err(|_| ApiError::internal("cannot store the Provider key"))?;
    let mut data = json!({"provider": arguments.provider});
    let mut result = json!({"provider": arguments.provider});
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
        result["owner"] = json!(owner);
    }
    let draft = EventDraft::new(
        EventKind::ProviderKeyReplaced,
        Author::User(account.id),
        data,
    );
    // Commit the sealed key and its event in one transaction under the commit
    // lock: a queued Run sees either the old key or the recorded new one.
    let _commit = context.locks.provider_commit().await;
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        vec![secret_write],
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

/// Checks one Admin-entered Provider address as a URL the Space can call.
///
/// Parsing rather than prefix matching rejects a bare `http://` (no host), a
/// non-http scheme, and any text a URL cannot hold.
fn checked_provider_base_url(base_url: &str) -> Result<&str, ApiError> {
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

/// Changes a Provider's own fields. A replacement key may ride along, sealed
/// by the same command so the address and credential move together.
///
/// A custom Provider may also add and remove Models in the same edit. Every
/// change lands as one command: the optional `ProviderUpdated`, a
/// `ProviderKeyReplaced` when a key rides along, and the optional
/// `ProviderModelsUpdated`, all in one append, so a subscriber never reads
/// half an edit.
pub(super) async fn provider_edit(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderEdit,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.locks.provider_writes().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let edits_models = !arguments.add_models.is_empty() || !arguments.remove_models.is_empty();
    if arguments.name.is_none()
        && arguments.enabled.is_none()
        && arguments.base_url.is_none()
        && arguments.protocol.is_none()
        && arguments.metadata_vendor.is_none()
        && arguments.api_key.is_none()
        && !edits_models
    {
        return Err(ApiError::invalid_argument(
            "a Provider edit changes no field",
        ));
    }
    // A Model list edit decides what a Bot can run, like a single-Model edit.
    // Holding the approvals lock orders it against a Bot's own choice.
    let _decisions = if edits_models {
        Some(context.locks.approvals().await)
    } else {
        None
    };
    let policy = context.store.quota_policy().await.map_err(store_error)?;
    let (provider_view, old_models) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let provider = state
            .providers
            .get(&arguments.provider)
            .ok_or_else(|| ApiError::not_found("no such Provider"))?
            .clone();
        require_provider_write_access(&state, &provider, account, "changes a Provider", false)?;
        if let Some(protocol) = arguments.protocol {
            // A Model this edit removes cannot keep a thinking value the new
            // protocol does not read; every remaining Model still must.
            let removing: std::collections::HashSet<&str> = arguments
                .remove_models
                .iter()
                .map(|name| name.trim())
                .collect();
            for model in state
                .models
                .values()
                .filter(|model| model.provider == arguments.provider)
                .filter(|model| !removing.contains(model.name.as_str()))
            {
                if let Some(thinking) = &model.thinking {
                    checked_thinking(thinking.levels.clone(), protocol).map_err(|error| {
                        ApiError::invalid_argument(format!(
                            "the Model {} keeps thinking values the new protocol does not read: {error}",
                            model.name
                        ))
                    })?;
                }
            }
        }
        let old_models = if edits_models {
            let mut models: Vec<ModelView> = state
                .models
                .values()
                .filter(|model| model.provider == arguments.provider)
                .cloned()
                .collect();
            models.sort_by_key(|model| model.id);
            models
        } else {
            Vec::new()
        };
        (provider, old_models)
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
            if provider_view.vendor.is_some() {
                return Err(ApiError::invalid_argument(
                    "a catalog Provider takes its metadata from the vendor it was connected from",
                ));
            }
            let catalog = context.catalog.catalog().await.map_err(catalog_error)?;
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
    if arguments.enabled == Some(false) && provider_view.owner.is_none() {
        let deployment = try_load_deployment_catalog(context.delegated_models()).await?;
        let state = context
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
    let secret_write = match &arguments.api_key {
        Some(api_key) => {
            if api_key.trim().is_empty() {
                return Err(ApiError::invalid_argument("a Provider key cannot be empty"));
            }
            Some(
                context
                    .secrets
                    .seal_provider_key_write(arguments.provider, api_key)
                    .map_err(|_| ApiError::internal("cannot store the Provider key"))?,
            )
        }
        None => None,
    };
    let owner = provider_view.owner;
    let mut data = json!({"provider": arguments.provider});
    if let Some(name) = &arguments.name {
        data["name"] = json!(name.trim());
    }
    if let Some(enabled) = arguments.enabled {
        data["enabled"] = json!(enabled);
    }
    if let Some(base_url) = &arguments.base_url {
        data["base_url"] = json!(base_url.trim());
    }
    if let Some(protocol) = arguments.protocol {
        data["protocol"] = serde_json::to_value(protocol).unwrap_or(Value::Null);
    }
    if let Some(metadata_vendor) = &arguments.metadata_vendor {
        data["metadata_vendor"] = json!(metadata_vendor.trim());
    }
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
    }
    let mut result = data.clone();
    result["scope"] = json!(if provider_view.owner.is_some() {
        "personal"
    } else {
        "space"
    });
    let changes_own_fields = arguments.name.is_some()
        || arguments.enabled.is_some()
        || arguments.base_url.is_some()
        || arguments.protocol.is_some()
        || arguments.metadata_vendor.is_some();
    let mut drafts = Vec::with_capacity(3);
    if changes_own_fields {
        ensure_event_fits(&data)?;
        drafts.push(EventDraft::new(
            EventKind::ProviderUpdated,
            Author::User(account.id),
            data,
        ));
    }
    if secret_write.is_some() {
        let mut key_data = json!({"provider": arguments.provider});
        if let Some(owner) = provider_view.owner {
            key_data["owner"] = json!(owner);
        }
        ensure_event_fits(&key_data)?;
        drafts.push(EventDraft::new(
            EventKind::ProviderKeyReplaced,
            Author::User(account.id),
            key_data,
        ));
    }
    if edits_models {
        let mut resolved_provider = provider_view.clone();
        if let Some(metadata_vendor) = &arguments.metadata_vendor {
            resolved_provider.metadata_vendor =
                Some(metadata_vendor.trim().to_owned()).filter(|vendor| !vendor.is_empty());
        }
        let protocol = arguments
            .protocol
            .map_or_else(|| provider_protocol(&provider_view), Ok)?;
        let models_edit = edit_provider_models(
            context,
            ModelsEdit {
                provider: &resolved_provider,
                old_models,
                protocol,
                add: arguments.add_models,
                remove: arguments.remove_models,
            },
        )
        .await?;
        let mut models_data = json!({
            "provider": arguments.provider,
            "models": models_edit.models,
            "default_model": models_edit.default_model,
        });
        if let Some(owner) = provider_view.owner {
            models_data["owner"] = json!(owner);
        }
        ensure_event_fits(&models_data)?;
        result["models"] = models_data["models"].clone();
        result["default_model"] = models_data["default_model"].clone();
        drafts.push(EventDraft::new(
            EventKind::ProviderModelsUpdated,
            Author::User(account.id),
            models_data,
        ));
    }
    let _commit = context.locks.provider_commit().await;
    // A URL and its replacement key commit together under the Provider commit
    // lock. A queued Run never sees the new address with the old key, or the
    // old address with the new key, while the browser makes one call.
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        drafts,
        Some(result.clone()),
        secret_write.into_iter().collect(),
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

pub(super) async fn provider_remove(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.locks.provider_writes().await;
    // A Bot selection and an approval answer change under the approvals lock.
    // Holding it orders this removal against them; the removal reads no Bots.
    let _decisions = context.locks.approvals().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let owner = {
        let state = context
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
    let mut data = json!({"provider": provider});
    let mut result = json!({"provider": provider});
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
        result["owner"] = json!(owner);
    }
    let secret_write = context
        .secrets
        .delete_provider_key_write(provider)
        .map_err(|_| ApiError::internal("cannot remove the Provider key"))?;
    let _commit = context.locks.provider_commit().await;
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![EventDraft::new(
            EventKind::ProviderRemoved,
            Author::User(account.id),
            data,
        )],
        Some(result.clone()),
        vec![secret_write],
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
        let _provider_write = context.locks.provider_writes().await;
        // A default change and a Bot's own selection both change what a Bot runs
        // with. Holding this lock orders them.
        let _decisions = context.locks.approvals().await;
        if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
            return existing_outcome(context.store, command_id, record).await;
        }
        let local_target = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            if let Some(selected) = state.models.get(&model) {
                let provider_id = selected.provider;
                let provider_view = state
                    .providers
                    .get(&provider_id)
                    .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
                if let Some(owner) = provider_view.owner {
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
                let models: Vec<Value> = provider_models
                    .iter()
                    .map(|view| recorded_model_view(view))
                    .collect();
                Some((provider_id, models))
            } else {
                None
            }
        };
        if let Some((provider, models)) = local_target {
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
            let request = AppendRequest::new(
                command_id,
                fingerprint,
                vec![EventDraft::new(
                    EventKind::ProviderModelsUpdated,
                    Author::User(account.id),
                    data,
                )],
            )
            .with_result(result.clone())
            .with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
                updated_at: context.expiry.clock().now().as_microseconds(),
                updated_by: Some(account.id),
            });
            let _commit = context.locks.provider_commit().await;
            let appended = append_request(context.store, request).await?;
            if appended.existing {
                return recorded_outcome(context.store, command_id).await;
            }

            Outcome {
                committed: appended.events.last().map(|event| event.seq),
                result,
                queued: Vec::new(),
                events: appended.events,
            }
        } else {
            let deployment = try_load_deployment_catalog(context.delegated_models()).await?;
            let selected = deployment
                .as_ref()
                .and_then(|catalog| catalog.models.iter().find(|view| view.id == model))
                .ok_or_else(|| ApiError::not_found("no such Model"))?;
            check_default_model(selected)?;
            let result = json!({
                "provider": selected.provider,
                "default_model": model,
                "scope": selected.scope,
            });
            let write = QuotaPolicyWrite::SetDefaultDeploymentModel {
                model,
                updated_at: context.expiry.clock().now().as_microseconds(),
                updated_by: Some(account.id),
            };
            if let Some(record) = context
                .store
                .set_quota_policy_with_command(write, command_id, fingerprint, result.clone())
                .await
                .map_err(store_error)?
            {
                return existing_outcome(context.store, command_id, record).await;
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
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let deployment = load_deployment_catalog(context.delegated_models()).await;
    let mut providers: Vec<ProviderView> = {
        let state = context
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
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(providers).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Lists the Models visible to `account`: Deployment hosted, Space, and the
/// caller's own Personal Models, marking the single effective Space default.
pub(super) async fn model_list(
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let deployment = load_deployment_catalog(context.delegated_models()).await;
    let policy = context.store.quota_policy().await.unwrap_or_default();
    let (mut models, effective_default) = {
        let state = context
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
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(models).map_err(json_error)?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}
