//! Connecting a Provider: the add and connect commands and the record
//! write that stores a connection's resolved Models.

use super::*;

/// What one Provider write will record.
#[derive(Clone, Debug)]
pub(super) struct ProviderPlan {
    pub(super) protocol: ProviderProtocol,
    pub(super) base_url: String,
    pub(super) vendor: Option<String>,
    pub(super) metadata_vendor: Option<String>,
    pub(super) discovery_mode: ProviderDiscoveryMode,
    pub(super) models: Vec<ResolvedModel>,
    pub(super) default_model: Option<String>,
    pub(super) suggested_base_url: Option<String>,
}

/// The Provider and the values a write records beside its Models.
struct ProviderWrite {
    provider: Id,
    plan: ProviderPlan,
    api_key: String,
    name: Option<String>,
    thinking: Option<ThinkingLevel>,
    owner: Option<Id>,
}

pub(in crate::commands) async fn provider_add(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderAdd,
) -> Result<Outcome, ApiError> {
    let owner = check_connect_authority(context, account, arguments.personal)?;
    validate_add(&arguments)?;
    let name = arguments
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(checked_provider_name)
        .transpose()?;
    if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
        check_provider_replay_owner(&record, account, owner)?;
        return existing_outcome(context.store(), command_id, record).await;
    }
    let outcome = {
        let _provider_write = context.locks().provider_writes().await;
        if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
            check_provider_replay_owner(&record, account, owner)?;
            return existing_outcome(context.store(), command_id, record).await;
        }
        let provider = Id::new();
        let plan = if let Some(vendor) = &arguments.vendor {
            vendor_plan(
                context,
                VendorPlan {
                    vendor: vendor.clone(),
                    base_url: Some(arguments.base_url.clone()),
                    protocol: Some(arguments.protocol),
                    api_key: arguments.api_key.clone(),
                    discover: false,
                    enabled_models: arguments.enabled_models,
                    default_model: arguments.default_model,
                    preview: false,
                },
            )
            .await?
        } else {
            custom_plan(
                context,
                provider,
                CustomPlan {
                    protocol: arguments.protocol,
                    base_url: arguments.base_url,
                    api_key: arguments.api_key.clone(),
                    metadata_vendor: arguments.metadata_vendor,
                    declarations: arguments.declarations,
                    discover: arguments.discover,
                    selected_models: arguments.selected_models,
                    enabled_models: arguments.enabled_models,
                    default_model: arguments.default_model,
                    preview: false,
                },
            )
            .await?
        };
        record_provider(
            context,
            account,
            command_id,
            fingerprint,
            ProviderWrite {
                provider,
                plan,
                api_key: arguments.api_key,
                name,
                thinking: if owner.is_some() {
                    None
                } else {
                    arguments.thinking
                },
                owner,
            },
        )
        .await?
    };
    if owner.is_some() {
        Ok(outcome)
    } else {
        with_primary_bot_offer(context, account, outcome).await
    }
}

pub(in crate::commands) async fn provider_connect(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: ProviderConnect,
) -> Result<Outcome, ApiError> {
    let owner = check_connect_authority(context, account, arguments.personal)?;
    let name = arguments
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(checked_provider_name)
        .transpose()?;
    if arguments.personal && (arguments.thinking.is_some() || arguments.default_model.is_some()) {
        return Err(ApiError::invalid_argument(
            "a Personal Provider cannot set the Space's default Model or thinking level",
        ));
    }
    if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
        check_provider_replay_owner(&record, account, owner)?;
        return existing_outcome(context.store(), command_id, record).await;
    }
    let outcome = {
        let _provider_write = context.locks().provider_writes().await;
        if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
            check_provider_replay_owner(&record, account, owner)?;
            return existing_outcome(context.store(), command_id, record).await;
        }
        let provider = Id::new();
        let plan = vendor_plan(
            context,
            VendorPlan {
                vendor: arguments.vendor,
                base_url: arguments.base_url,
                protocol: arguments.protocol,
                api_key: arguments.api_key.clone(),
                discover: arguments.discover,
                enabled_models: arguments.enabled_models,
                default_model: arguments.default_model,
                preview: false,
            },
        )
        .await?;
        record_provider(
            context,
            account,
            command_id,
            fingerprint,
            ProviderWrite {
                provider,
                plan,
                api_key: arguments.api_key,
                name,
                thinking: if owner.is_some() {
                    None
                } else {
                    arguments.thinking
                },
                owner,
            },
        )
        .await?
    };
    if owner.is_some() {
        Ok(outcome)
    } else {
        with_primary_bot_offer(context, account, outcome).await
    }
}

fn check_connect_authority(
    context: &CommandContext<'_>,
    account: &Account,
    personal: bool,
) -> Result<Option<Id>, ApiError> {
    if personal {
        let allowed = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .allow_personal_providers();
        if !allowed {
            return Err(ApiError::forbidden(
                crate::model::personal::DISABLED_MESSAGE,
            ));
        }
        Ok(Some(account.id))
    } else {
        if !account.is_admin {
            return Err(ApiError::forbidden("only the Admin connects a Provider"));
        }
        Ok(None)
    }
}

fn check_provider_replay_owner(
    record: &neha_record_sql::store::CommandRecord,
    account: &Account,
    requested_owner: Option<Id>,
) -> Result<(), ApiError> {
    let recorded_owner = record
        .result
        .as_ref()
        .and_then(|result| result.get("owner"))
        .and_then(Value::as_str)
        .and_then(|owner| owner.parse::<Id>().ok());
    if recorded_owner.is_some() && recorded_owner != Some(account.id) {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }
    if requested_owner.is_some() && recorded_owner != requested_owner {
        return Err(ApiError::forbidden(
            "a recorded command belongs to another User",
        ));
    }
    Ok(())
}

fn validate_add(arguments: &ProviderAdd) -> Result<(), ApiError> {
    if arguments.personal && (arguments.default_model.is_some() || arguments.thinking.is_some()) {
        return Err(ApiError::invalid_argument(
            "a Personal Provider cannot set the Space's default Model or thinking level",
        ));
    }
    let named = !arguments.declarations.is_empty();
    if arguments.discover && named {
        return Err(ApiError::invalid_argument(
            "a Provider either names its Models or discovers them, not both",
        ));
    }
    if arguments.vendor.is_some() && (named || arguments.discover) {
        return Err(ApiError::invalid_argument(
            "a catalog vendor takes its Models from the catalog",
        ));
    }
    if !arguments.selected_models.is_empty() && !arguments.discover {
        return Err(ApiError::invalid_argument(
            "selected Models only apply to a discovered Provider",
        ));
    }
    if !arguments.enabled_models.is_empty() && !arguments.discover && arguments.vendor.is_none() {
        return Err(ApiError::invalid_argument(
            "enabled Models only apply to a discovered or catalog Provider",
        ));
    }
    if !arguments.selected_models.is_empty() && !arguments.enabled_models.is_empty() {
        return Err(ApiError::invalid_argument(
            "specify either selected_models or enabled_models, not both",
        ));
    }
    if arguments.vendor.is_some() && !arguments.selected_models.is_empty() {
        return Err(ApiError::invalid_argument(
            "a catalog vendor takes its Models from the catalog",
        ));
    }
    if arguments.vendor.is_some() && arguments.metadata_vendor.is_some() {
        return Err(ApiError::invalid_argument(
            "a catalog vendor is already the metadata source",
        ));
    }
    Ok(())
}

/// Records a Provider and its encrypted key.
async fn record_provider(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    write: ProviderWrite,
) -> Result<Outcome, ApiError> {
    let ProviderWrite {
        provider,
        plan,
        api_key,
        name,
        thinking,
        owner,
    } = write;
    let scope = if owner.is_some() {
        ProviderScope::Personal
    } else {
        ProviderScope::Space
    };
    // Connecting a Provider never replaces a Space default that already
    // exists: the Admin chooses a new default from the Model list instead.
    // A Deployment default counts even before the first Space Provider.
    let policy = context
        .store()
        .usage()
        .quota_policy()
        .await
        .map_err(store_error)?;
    let deployment = try_load_deployment_catalog(
        context.delegated_models(),
        Some((context.identity(), account.id)),
    )
    .await?;
    let has_default = context
        .state()
        .read()
        .map(|state| {
            effective_space_default_model_id(&state, &policy, deployment.as_ref()).is_some()
        })
        .unwrap_or(false);
    let entries: Vec<(ModelView, RecordedModel)> = plan
        .models
        .iter()
        .map(|model| {
            let view = resolved_view(Id::new(), provider, model, false, scope);
            let model = recorded_model(&view);
            (view, model)
        })
        .collect();
    if let Some(default_name) = &plan.default_model
        && entries
            .iter()
            .any(|(view, _)| &view.name == default_name && view.is_voice_only())
    {
        let realtime = entries
            .iter()
            .find(|(view, _)| &view.name == default_name)
            .is_some_and(|(view, _)| view.realtime.is_some());
        return Err(ApiError::invalid_argument(if realtime {
            "a realtime Model cannot be the default Model"
        } else {
            "a speech Model cannot be the default Model"
        }));
    }
    let (default_model, default_model_name, thinking) = if owner.is_some() || has_default {
        (None, None, None)
    } else if let Some(default_name) = &plan.default_model {
        let default_view = entries
            .iter()
            .find(|(view, _)| &view.name == default_name)
            .map(|(view, _)| view.clone())
            .ok_or_else(|| ApiError::invalid_argument("the default Model is not declared"))?;
        if default_view
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.enabled)
            == Some(false)
        {
            return Err(ApiError::invalid_argument(
                "the default Model cannot be paused",
            ));
        }
        if default_view.is_voice_only() {
            return Err(ApiError::invalid_argument(
                if default_view.realtime.is_some() {
                    "a realtime Model cannot be the default Model"
                } else {
                    "a speech Model cannot be the default Model"
                },
            ));
        }
        if !default_view.tools {
            return Err(ApiError::invalid_argument(
                "the Model cannot call tools, so a Bot cannot use it",
            ));
        }
        (
            Some(default_view.id),
            Some(default_name.clone()),
            thinking.or(Some(ThinkingLevel::Medium)),
        )
    } else {
        // Every enabled Model is voice-only (speech or native realtime): the
        // Provider may connect without a chat/default Model, and the Space
        // default stays untouched.
        (None, None, None)
    };
    let models: Vec<RecordedModel> = entries.into_iter().map(|(_, data)| data).collect();
    let _decisions = context.locks().approvals().await;
    let protocol = serde_json::to_value(plan.protocol).map_err(json_error)?;
    let mut data = json!({
        "provider": provider,
        "protocol": protocol,
        "base_url": &plan.base_url,
        "models": &models,
        "default_model": default_model,
        "thinking": thinking,
        "vendor": &plan.vendor,
        "metadata_vendor": &plan.metadata_vendor,
        "discovery_mode": plan.discovery_mode,
    });
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let result = serde_json::to_value(ProviderWriteResult {
        provider,
        protocol: plan.protocol,
        base_url: plan.base_url,
        models,
        default_model: default_model_name,
        scope,
        owner,
        name: name.clone(),
    })
    .map_err(json_error)?;
    let secret_write = context
        .secrets()
        .seal_provider_key_write(provider, &api_key)
        .map_err(|_| ApiError::internal("cannot store the Provider key"))?;
    // The connection's name is a Provider update beside the add, so the
    // recorded event shapes stay the ones every reader already knows.
    let mut drafts = vec![EventDraft::new(
        EventKind::ProviderAdded,
        Author::User(account.id),
        data,
    )];
    if let Some(name) = &name {
        let mut update = json!({"provider": provider, "name": name});
        if let Some(owner) = owner {
            update["owner"] = json!(owner);
        }
        ensure_event_fits(&update)?;
        drafts.push(EventDraft::new(
            EventKind::ProviderUpdated,
            Author::User(account.id),
            update,
        ));
    }
    let mut request = AppendRequest::new(command_id, fingerprint, drafts)
        .with_actor(account.id)
        .with_result(result.clone())
        .with_secret_writes(vec![secret_write]);
    // If a Space Provider sets an explicit Space default Model, clear any
    // previous Space Deployment default override in the same transaction so
    // the new Space default wins atomically.
    if owner.is_none() && default_model.is_some() {
        request = request.with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
            updated_at: context.expiry().clock().now().as_microseconds(),
            updated_by: Some(account.id),
        });
    }
    let _commit = context.locks().provider_commit().await;
    let appended = append_request(context.store(), request).await?;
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
