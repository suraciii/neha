//! The Model set and the incremental edits of a custom Provider's Models.

use neha_space_api::responses::ModelSetEnabledResult;

use super::*;

pub(in crate::commands) async fn model_set(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    set: ModelSet,
) -> Result<Outcome, ApiError> {
    edit_model(
        context,
        account,
        command_id,
        fingerprint,
        set.model,
        Edit::Set(set.overrides),
    )
    .await
}

/// Enables or disables several Models of one Provider in one write.
///
/// The Space's effective default Model and any Deployment default stay
/// enabled: a bulk pause reports them in `skipped_default` instead of failing
/// the whole batch.
pub(in crate::commands) async fn model_set_enabled(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    set: ModelSetEnabled,
) -> Result<Outcome, ApiError> {
    if set.models.is_empty() {
        return Err(ApiError::invalid_argument("no Models were named"));
    }
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _provider_write = context.core.locks.provider_writes().await;
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // The Model a Space must keep enabled is the effective default: a
    // Deployment default wins over the local one, so the local Model that
    // carries the `is_default` flag is not always the one this command may not
    // disable. The check only matters when the command disables Models.
    let effective_default = if set.enabled {
        None
    } else {
        let policy = context
            .core
            .store
            .usage()
            .quota_policy()
            .await
            .map_err(store_error)?;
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
        effective_space_default_model_id(&state, &policy, deployment.as_ref())
    };
    let requested: HashSet<Id> = set.models.iter().copied().collect();
    let (provider_view, provider_models, default_name) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let provider_view = state
            .providers
            .get(&set.provider)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        require_provider_write_access(&state, &provider_view, account, "changes Models", false)?;
        let mut models: Vec<ModelView> = state
            .models
            .values()
            .filter(|model| model.provider == set.provider)
            .cloned()
            .collect();
        models.sort_by_key(|model| model.id);
        let known: HashSet<Id> = models.iter().map(|model| model.id).collect();
        if let Some(missing) = requested.iter().find(|model| !known.contains(model)) {
            return Err(ApiError::not_found(format!("no such Model {missing}")));
        }
        let default_name = models
            .iter()
            .find(|model| model.is_default)
            .map(|model| model.name.clone());
        (provider_view, models, default_name)
    };
    let mut skipped_default = Vec::new();
    let mut updated = 0_u64;
    let mut models: Vec<RecordedModel> = Vec::with_capacity(provider_models.len());
    for model in &provider_models {
        let mut edited = model.clone();
        if requested.contains(&model.id) {
            if !set.enabled && effective_default == Some(model.id) {
                skipped_default.push(model.id);
                models.push(recorded_model(&edited));
                continue;
            }
            let base = model.overrides.clone().unwrap_or_default();
            let changed = if set.enabled {
                base.enabled == Some(false)
            } else {
                base.enabled != Some(false)
            };
            let overrides = merge_overrides(
                &base,
                &ModelOverrides {
                    enabled: Some(set.enabled),
                    ..ModelOverrides::default()
                },
            );
            if changed {
                updated = updated.saturating_add(1);
            }
            edited.overrides = (!overrides.is_empty()).then_some(overrides);
        }
        models.push(recorded_model(&edited));
    }
    let default_model = default_name.and_then(|name| {
        provider_models
            .iter()
            .find(|model| model.name == name)
            .map(|model| model.id)
    });
    let mut data = json!({
        "provider": set.provider,
        "models": &models,
        "default_model": default_model,
    });
    if let Some(owner) = provider_view.owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let result = serde_json::to_value(ModelSetEnabledResult {
        provider: set.provider,
        models,
        default_model,
        owner: provider_view.owner,
        enabled: set.enabled,
        updated,
        skipped_default,
    })
    .map_err(json_error)?;
    let _commit = context.core.locks.provider_commit().await;
    let appended = append(
        context.core.store,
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
        return recorded_outcome(context.core.store, command_id).await;
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// The Model list one incremental Provider edit records.
pub(in crate::commands) struct ProviderModelsChange {
    /// Every Model value, unchanged Models first and additions last.
    pub(in crate::commands) models: Vec<RecordedModel>,
    /// The Provider's default Model, when it still holds one.
    pub(in crate::commands) default_model: Option<Id>,
}

/// Adds and removes Models of a custom Provider, preserving the rest.
///
/// A kept Model keeps its `ModelId`, `overrides`, and resolved fields exactly;
/// an addition resolves through the same catalog and discovery layers a
/// connection uses. The Space's default Model cannot be removed.
pub(in crate::commands) async fn edit_provider_models(
    context: &ProvidersEnv<'_>,
    provider: &ProviderView,
    add: Vec<ModelDeclaration>,
    remove: Vec<String>,
) -> Result<ProviderModelsChange, ApiError> {
    let mut kept: Vec<ModelView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut models: Vec<ModelView> = state
            .models
            .values()
            .filter(|model| model.provider == provider.id)
            .cloned()
            .collect();
        models.sort_by_key(|model| model.id);
        models
    };
    let mut removed = HashSet::new();
    for name in &remove {
        let name = name.trim();
        if name.is_empty() {
            return Err(ApiError::invalid_argument("a removed Model needs a name"));
        }
        if !removed.insert(name.to_owned()) {
            return Err(ApiError::invalid_argument(format!(
                "the Model {name:?} is removed twice"
            )));
        }
        let Some(model) = kept.iter().find(|model| model.name == name) else {
            return Err(ApiError::invalid_argument(format!(
                "the Provider does not offer {name:?}"
            )));
        };
        if model.is_default && provider.owner.is_none() {
            return Err(ApiError::invalid_argument(
                "the Space's default Model cannot be removed; choose another default first",
            ));
        }
        kept.retain(|model| model.name != name);
    }
    if !removed.is_empty() && kept.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Provider needs at least one Model",
        ));
    }
    // Old records may carry tools=true on a name-derived speech Model; heal
    // those kept Models before returning or checking the Provider rules.
    for model in &mut kept {
        heal_derived_speech_model(model);
    }
    if add.is_empty() {
        if !kept.iter().all(|model| model.is_voice_only()) && !kept.iter().any(|model| model.tools)
        {
            return Err(ApiError::invalid_argument(
                "a Provider needs at least one Model that can call tools",
            ));
        }
        return Ok(ProviderModelsChange {
            default_model: kept_default_model(&kept)?,
            models: kept.iter().map(recorded_model).collect(),
        });
    }
    if provider.vendor.is_some() {
        return Err(ApiError::invalid_argument(
            "a catalog Provider takes its Models from the catalog",
        ));
    }
    let protocol = provider_protocol(provider)?;
    let catalog = catalog_for(context, provider).await?;
    // A discovery Provider's added names inherit the endpoint's own metadata.
    // The endpoint can be offline while an Admin adds a manual Model, so a
    // failed listing falls back to the conservative values instead of failing
    // the edit.
    let named = provider
        .discovery_mode
        .or_else(|| {
            provider
                .vendor
                .as_ref()
                .map(|_| ProviderDiscoveryMode::Catalog)
        })
        .unwrap_or(ProviderDiscoveryMode::Discover);
    let discovered = if named == ProviderDiscoveryMode::Discover {
        match context
            .secrets
            .provider_keys
            .provider_key(provider.id)
            .await
        {
            Ok(key) => discover_models(
                &provider.base_url,
                &key,
                protocol,
                context.core.config.policy.security.clone(),
            )
            .await
            .ok(),
            Err(_) => None,
        }
    } else {
        None
    };
    let discovered_by_name: HashMap<&str, &DiscoveredModel> = discovered
        .as_ref()
        .map(|models| {
            models
                .iter()
                .map(|model| (model.name.as_str(), model))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<String> = kept.iter().map(|model| model.name.clone()).collect();
    for declaration in &add {
        let name = declaration.name.trim();
        if name.is_empty() {
            return Err(ApiError::invalid_argument("an added Model needs a name"));
        }
        if !seen.insert(name.to_owned()) {
            return Err(ApiError::invalid_argument(format!(
                "the Provider already offers {name:?}"
            )));
        }
        let catalog_model = lookup_catalog_model(
            catalog.as_deref(),
            provider.metadata_vendor.as_deref(),
            name,
            protocol,
        );
        let resolved = resolve_model(
            name,
            catalog_model.as_ref(),
            discovered_by_name.get(name).copied(),
            &declaration.overrides,
            protocol,
        )?;
        kept.push(resolved_view(
            Id::new(),
            provider.id,
            &resolved,
            false,
            provider.scope,
        ));
    }
    if !kept.iter().all(|model| model.is_voice_only()) && !kept.iter().any(|model| model.tools) {
        return Err(ApiError::invalid_argument(
            "a Provider needs at least one Model that can call tools",
        ));
    }
    Ok(ProviderModelsChange {
        default_model: kept_default_model(&kept)?,
        models: kept.iter().map(recorded_model).collect(),
    })
}

pub(in crate::commands) async fn model_reset(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
    fields: Vec<ModelOverrideField>,
) -> Result<Outcome, ApiError> {
    edit_model(
        context,
        account,
        command_id,
        fingerprint,
        model,
        Edit::Reset(fields),
    )
    .await
}

enum Edit {
    Set(ModelOverrides),
    Reset(Vec<ModelOverrideField>),
}

async fn edit_model(
    context: &ProvidersEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
    edit: Edit,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _provider_write = context.core.locks.provider_writes().await;
    let _decisions = context.core.locks.approvals().await;
    if let Some(outcome) =
        replay_provider_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let policy = context
        .core
        .store
        .usage()
        .quota_policy()
        .await
        .map_err(store_error)?;
    // Only pausing a Space Model can move the effective default. A Personal
    // Model or any other edit must not depend on the hosting directory.
    let pausing = matches!(&edit, Edit::Set(patch) if patch.enabled == Some(false));
    let deployment = if pausing {
        let personal = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state
                .models
                .get(&model)
                .and_then(|selected| state.providers.get(&selected.provider))
                .is_some_and(|provider| provider.owner.is_some())
        };
        if personal {
            None
        } else {
            try_load_deployment_catalog(
                context.billing.delegated_models(context.core.space_id),
                Some((context.core.identity, account.id)),
            )
            .await?
        }
    } else {
        None
    };
    let (selected, provider_view, effective_default) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected = state
            .models
            .get(&model)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Model"))?;
        let provider_id = selected.provider;
        let provider_view = state
            .providers
            .get(&provider_id)
            .cloned()
            .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
        let action = match &edit {
            Edit::Set(_) => "changes a Model",
            Edit::Reset(_) => "resets a Model",
        };
        if provider_view.owner.is_some() && provider_view.owner != Some(account.id) {
            return Err(ApiError::not_found("no such Model"));
        }
        require_provider_write_access(&state, &provider_view, account, action, false)?;
        let effective_default =
            effective_space_default_model_id(&state, &policy, deployment.as_ref());
        (selected, provider_view, effective_default)
    };
    let provider_id = selected.provider;
    // Pausing or resuming a Model changes no resolved field. It must not ask
    // the endpoint to list the Model again: a discovery Provider can be
    // offline or have dropped the Model, and the recorded row is enough.
    let availability_only = matches!(&edit, Edit::Set(patch)
        if patch.enabled.is_some()
            && patch.context_limit.is_none()
            && patch.max_output.is_none()
            && patch.reads_images.is_none()
            && patch.tools.is_none()
            && patch.thinking.is_none()
            && patch.pricing.is_none()
            && patch.speech.is_none());
    if availability_only {
        let Edit::Set(patch) = &edit else {
            unreachable!("availability-only edits are Sets");
        };
        let (models, default_model) = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let base = selected.overrides.clone().unwrap_or_default();
            let overrides = merge_overrides(&base, patch);
            let old_derived_speech_default = selected.speech.is_some() && base.speech.is_none();
            if overrides.enabled == Some(false)
                && effective_default == Some(selected.id)
                && !old_derived_speech_default
            {
                return Err(ApiError::invalid_argument(
                    "the Space's default Model cannot be disabled; choose another default first",
                ));
            }
            let mut edited = selected.clone();
            edited.overrides = (!overrides.is_empty()).then_some(overrides);
            heal_derived_speech_model(&mut edited);
            let mut provider_models: Vec<&ModelView> = state
                .models
                .values()
                .filter(|view| view.provider == provider_id)
                .collect();
            provider_models.sort_by_key(|view| view.id);
            let models: Vec<RecordedModel> = provider_models
                .iter()
                .map(|view| {
                    if view.id == model {
                        recorded_model(&edited)
                    } else {
                        recorded_model(view)
                    }
                })
                .collect();
            let default_id = if provider_view.owner.is_some() {
                None
            } else {
                state
                    .models
                    .values()
                    .find(|view| view.is_default)
                    .map(|view| view.id)
            };
            let mut default_model =
                default_id.filter(|default| provider_models.iter().any(|view| view.id == *default));
            if default_model == Some(model) && edited.is_voice_only() {
                if edited.realtime.is_none()
                    && edited
                        .overrides
                        .as_ref()
                        .and_then(|overrides| overrides.speech)
                        .is_some()
                {
                    return Err(ApiError::invalid_argument(
                        "the Space's default Model cannot be a speech Model; choose another default first",
                    ));
                }
                default_model = None;
            }
            (models, default_model)
        };
        return append_models_updated(
            CommandEnvelope {
                context,
                account,
                command_id,
                fingerprint,
            },
            provider_id,
            provider_view.owner,
            models,
            default_model,
            None,
        )
        .await;
    }

    let protocol = provider_protocol(&provider_view)?;
    let catalog = catalog_for(context, &provider_view).await?;
    let catalog_entry = catalog_model(&selected, &provider_view, catalog.as_deref(), protocol);
    let exact_catalog = catalog_entry
        .as_ref()
        .is_some_and(|metadata| metadata.exact);
    let fallback_catalog = catalog_entry
        .as_ref()
        .is_some_and(|metadata| !metadata.exact);
    let partial_catalog = matches!(selected.source, Some(ModelSource::Catalog { .. }))
        && exact_catalog
        && catalog_entry.as_ref().is_none_or(|metadata| {
            metadata.context_limit.is_none() || metadata.max_output.is_none()
        });
    let mode = provider_view.discovery_mode.unwrap_or_else(|| {
        if provider_view.vendor.is_some() {
            ProviderDiscoveryMode::Catalog
        } else {
            ProviderDiscoveryMode::Discover
        }
    });
    let needs_discovery = matches!(mode, ProviderDiscoveryMode::Discover)
        && ((matches!(selected.source, Some(ModelSource::Discovered)) && !fallback_catalog)
            || partial_catalog);
    let had_discovered_limit = matches!(mode, ProviderDiscoveryMode::Discover)
        && selected.field_sources.as_ref().is_some_and(|sources| {
            sources.context_limit == "discovered" || sources.max_output == "discovered"
        });
    let best_effort_discovery = matches!(mode, ProviderDiscoveryMode::Discover)
        && (fallback_catalog || had_discovered_limit);
    let discovered = if needs_discovery {
        Some(
            discovered_base(context, &provider_view, &selected.name, protocol)
                .await
                .ok_or_else(|| {
                    ApiError::unavailable(
                        "the Provider did not list the Model again; retry the Provider refresh",
                    )
                })?,
        )
    } else if best_effort_discovery {
        discovered_base(context, &provider_view, &selected.name, protocol)
            .await
            .or_else(|| {
                let sources = selected.field_sources.as_ref();
                let context_limit = sources
                    .filter(|s| s.context_limit == "discovered")
                    .map(|_| selected.context_limit);
                let max_output = sources
                    .filter(|s| s.max_output == "discovered")
                    .map(|_| selected.max_output);
                let display_name = selected.display_name.clone();
                if context_limit.is_some() || max_output.is_some() || display_name.is_some() {
                    Some(DiscoveredModel {
                        name: selected.name.clone(),
                        display_name,
                        context_limit,
                        max_output,
                        speech: selected
                            .field_sources
                            .as_ref()
                            .and_then(|sources| sources.speech.as_ref())
                            .filter(|speech| speech.source == "discovered")
                            .and_then(|speech| speech.role),
                    })
                } else {
                    None
                }
            })
    } else {
        None
    };
    let (provider, models, default_model) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let base = selected.overrides.clone().unwrap_or_default();
        let overrides = match &edit {
            Edit::Set(patch) => merge_overrides(&base, patch),
            Edit::Reset(fields) => clear_overrides(&base, fields),
        };
        let old_derived_speech_default = selected.speech.is_some() && base.speech.is_none();
        if overrides.enabled == Some(false)
            && effective_default == Some(selected.id)
            && !old_derived_speech_default
        {
            return Err(ApiError::invalid_argument(
                "the Space's default Model cannot be disabled; choose another default first",
            ));
        }
        let mut resolved = resolve_edit(
            &selected,
            &provider_view,
            catalog.as_deref(),
            discovered.as_ref(),
            &overrides,
            protocol,
        )?;
        let reset_all = matches!(&edit, Edit::Reset(fields) if fields.is_empty());
        if resolved.source == ModelSource::Legacy
            && overrides.is_empty_except_enabled()
            && reset_all
        {
            resolved = match catalog_model(&selected, &provider_view, catalog.as_deref(), protocol)
            {
                Some(metadata) => {
                    resolve_model(&selected.name, Some(&metadata), None, &overrides, protocol)?
                }
                None => resolve_model(&selected.name, None, None, &overrides, protocol)?,
            };
        }
        if let Edit::Reset(fields) = &edit
            && !fields.is_empty()
            && matches!(selected.source, Some(ModelSource::Legacy))
        {
            let entry = catalog_model(&selected, &provider_view, catalog.as_deref(), protocol);
            reset_legacy_fields(&mut resolved, fields, entry.as_ref(), protocol);
        }
        let edited = resolved_view(
            selected.id,
            provider_id,
            &resolved,
            selected.is_default,
            provider_view.scope,
        );
        let default_id = if provider_view.owner.is_some() {
            None
        } else {
            state
                .models
                .values()
                .find(|view| view.is_default)
                .map(|view| view.id)
        };
        let mut provider_models: Vec<&ModelView> = state
            .models
            .values()
            .filter(|view| view.provider == provider_id)
            .collect();
        provider_models.sort_by_key(|view| view.id);
        let models: Vec<RecordedModel> = provider_models
            .iter()
            .map(|view| {
                if view.id == model {
                    recorded_model(&edited)
                } else {
                    recorded_model(view)
                }
            })
            .collect();
        let mut default_model =
            default_id.filter(|default| provider_models.iter().any(|view| view.id == *default));
        if default_model == Some(model) {
            if edited.is_voice_only() {
                if edited.realtime.is_none()
                    && edited
                        .overrides
                        .as_ref()
                        .and_then(|overrides| overrides.speech)
                        .is_some()
                {
                    return Err(ApiError::invalid_argument(
                        "the Space's default Model cannot be a speech Model; choose another default first",
                    ));
                }
                // A legacy name-derived speech Model that was the default
                // loses its default rather than failing the edit; the Admin
                // can choose another default explicitly.
                default_model = None;
            } else if !edited.tools {
                return Err(ApiError::invalid_argument(
                    "the default Model cannot call tools, so a Bot cannot use it",
                ));
            }
        }
        (provider_id, models, default_model)
    };
    append_models_updated(
        CommandEnvelope {
            context,
            account,
            command_id,
            fingerprint,
        },
        provider,
        provider_view.owner,
        models,
        default_model,
        None,
    )
    .await
}

fn resolve_edit(
    selected: &ModelView,
    provider: &ProviderView,
    catalog: Option<&Catalog>,
    discovered: Option<&DiscoveredModel>,
    overrides: &ModelOverrides,
    protocol: ProviderProtocol,
) -> Result<ResolvedModel, ApiError> {
    // A Legacy record keeps its recorded values unless the Provider names an
    // explicit catalog/metadata vendor or the Admin resets every field.
    let allow_catalog = !matches!(selected.source, Some(ModelSource::Legacy))
        || provider.vendor.is_some()
        || provider.metadata_vendor.is_some();
    if allow_catalog && let Some(metadata) = catalog_model(selected, provider, catalog, protocol) {
        return resolve_model(
            &selected.name,
            Some(&metadata),
            discovered,
            overrides,
            protocol,
        );
    }
    let mut resolved = match selected.source {
        Some(ModelSource::Discovered) => {
            let base = discovered.ok_or_else(|| {
                ApiError::unavailable(
                    "the Provider did not list the Model again; try the Provider refresh",
                )
            })?;
            resolve_model(&selected.name, None, Some(base), overrides, protocol)?
        }
        Some(ModelSource::Legacy) => {
            // A legacy Model keeps its replayed values; only a catalog match
            // above may migrate it to catalog metadata.
            let base = DiscoveredModel {
                name: selected.name.clone(),
                display_name: selected.display_name.clone(),
                context_limit: Some(selected.context_limit),
                max_output: Some(selected.max_output),
                speech: None,
            };
            let mut resolved =
                resolve_model(&selected.name, None, Some(&base), overrides, protocol)?;
            let effective_overrides = resolved.overrides.clone();
            // The legacy record's capabilities live only in its resolved
            // values; editing one field must not reset the others.
            resolved.context_limit = overrides.context_limit.unwrap_or(selected.context_limit);
            resolved.max_output = overrides.max_output.unwrap_or(selected.max_output);
            resolved.reads_images = overrides.reads_images.unwrap_or(selected.reads_images);
            resolved.tools = if resolved.is_voice_only() {
                false
            } else {
                effective_overrides.tools.unwrap_or(selected.tools)
            };
            if overrides.thinking.is_none() {
                resolved.thinking = selected.thinking.clone();
            }
            if overrides.pricing.is_none() {
                resolved.pricing = selected.pricing.clone();
            }
            resolved.source = ModelSource::Legacy;
            resolved.display_name = selected.display_name.clone();
            resolved.field_sources = legacy_edit_field_sources(selected, &effective_overrides);
            resolved
        }
        _ => {
            // A named or fallback Model without a catalog entry has no
            // endpoint values to inherit; reset returns the conservative
            // defaults instead of reusing the overridden resolved value.
            resolve_model(&selected.name, None, None, overrides, protocol)?
        }
    };
    resolved.source = match selected.source {
        Some(ModelSource::Discovered) => ModelSource::Discovered,
        Some(ModelSource::Legacy) => ModelSource::Legacy,
        _ => ModelSource::Fallback,
    };
    Ok(resolved)
}

/// Reads a discovered Model's endpoint values again, so resetting an override
/// restores what the endpoint reported rather than the overridden value.
async fn discovered_base(
    context: &ProvidersEnv<'_>,
    provider: &ProviderView,
    name: &str,
    protocol: ProviderProtocol,
) -> Option<DiscoveredModel> {
    let api_key = context
        .secrets
        .provider_keys
        .provider_key(provider.id)
        .await
        .ok()?;
    discover_models(
        &provider.base_url,
        &api_key,
        protocol,
        context.core.config.policy.security.clone(),
    )
    .await
    .ok()?
    .into_iter()
    .find(|model| model.name == name)
}

/// Adapts a Provider's stored Models when its protocol changes.
///
/// Non-custom thinking mappings (catalog, legacy, discovered, or fallback) move
/// seamlessly to the new protocol—preferring a fresh catalog lookup when the
/// Model inherits from the catalog, and otherwise adapting the offered levels
/// to the new protocol's defaults. A custom mapping keeps its offered levels
/// and any compatible or blank (`null`) entries, replacing only wire values
/// that belong to the previous protocol and syncing `overrides.thinking` so
/// subsequent edits and refreshes stay consistent.
///
/// Returns `Ok(None)` when no Model needs its recorded fields changed.
pub(in crate::commands) async fn adapt_provider_models_for_protocol(
    context: &ProvidersEnv<'_>,
    provider: &ProviderView,
    new_protocol: ProviderProtocol,
) -> Result<Option<ProviderModelsChange>, ApiError> {
    if neha_record::state::recorded_protocol(&provider.protocol) == Some(new_protocol) {
        return Ok(None);
    }
    let mut existing_models: Vec<ModelView> = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .models
            .values()
            .filter(|model| model.provider == provider.id)
            .cloned()
            .collect()
    };
    if existing_models.is_empty() {
        return Ok(None);
    }
    existing_models.sort_by_key(|model| model.id);

    let needs_catalog = existing_models.iter().any(|model| {
        let custom_thinking = model
            .overrides
            .as_ref()
            .is_some_and(|overrides| overrides.thinking.is_some());
        !custom_thinking
            && model.thinking.is_some()
            && (!matches!(model.source, Some(ModelSource::Legacy))
                || provider.vendor.is_some()
                || provider.metadata_vendor.is_some())
    });
    let catalog = if needs_catalog {
        catalog_for(context, provider).await?
    } else {
        None
    };

    let mut changed = false;
    let mut updated_models = Vec::with_capacity(existing_models.len());
    for mut model in existing_models {
        let custom_thinking = model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.thinking.clone());
        match custom_thinking {
            Some(ThinkingOverride::Disabled) => {}
            Some(ThinkingOverride::Mapping(custom)) => {
                let source = model.thinking.as_ref().unwrap_or(&custom);
                if !source.is_compatible_with(new_protocol) {
                    let adapted = checked_thinking(
                        source.adapt_to_protocol(new_protocol).levels,
                        new_protocol,
                    )?;
                    model.thinking = Some(adapted.clone());
                    model.thinking_levels = legacy_thinking_levels(model.thinking.as_ref());
                    model.thinks = adapted.is_thinking();
                    let overrides = model.overrides.get_or_insert_with(ModelOverrides::default);
                    overrides.thinking = Some(ThinkingOverride::Mapping(adapted));
                    changed = true;
                }
            }
            None => {
                if let Some(existing) = &model.thinking {
                    let allow_catalog = !matches!(model.source, Some(ModelSource::Legacy))
                        || provider.vendor.is_some()
                        || provider.metadata_vendor.is_some();
                    let next = if allow_catalog {
                        catalog_model(&model, provider, catalog.as_deref(), new_protocol)
                            .and_then(|metadata| metadata.thinking)
                            .unwrap_or_else(|| existing.adapt_to_protocol(new_protocol))
                    } else {
                        existing.adapt_to_protocol(new_protocol)
                    };
                    if &next != existing {
                        model.thinking = Some(next);
                        model.thinking_levels = legacy_thinking_levels(model.thinking.as_ref());
                        model.thinks = model.thinking.as_ref().is_some_and(Thinking::is_thinking);
                        changed = true;
                    }
                }
            }
        }
        let explicit_speech = model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.speech)
            .is_some();
        if explicit_speech && !new_protocol.serves_speech() {
            return Err(ApiError::invalid_argument(
                "the Provider protocol does not support speech Models",
            ));
        }
        let speech = neha_record::state::speech_role_of_recorded(
            &model.name,
            Some(new_protocol),
            model.overrides.as_ref(),
            model.field_sources.as_ref(),
        );
        let realtime = new_protocol
            .serves_speech()
            .then(|| neha::model::realtime_dialog_kind_for_name(&model.name))
            .flatten();
        if realtime.is_some() {
            let mut cleared_overrides = false;
            if let Some(overrides) = model.overrides.as_mut()
                && (overrides.speech.is_some() || overrides.tools.is_some())
            {
                overrides.speech = None;
                overrides.tools = None;
                cleared_overrides = true;
            }
            if cleared_overrides {
                if model
                    .overrides
                    .as_ref()
                    .is_some_and(neha::surface::ModelOverrides::is_empty)
                {
                    model.overrides = None;
                }
                changed = true;
            }
            if let Some(sources) = model.field_sources.as_mut()
                && sources.tools == "custom"
            {
                sources.tools = "fallback".to_owned();
            }
            if model.tools {
                model.tools = false;
                changed = true;
            }
        }
        if speech.is_some()
            && explicit_speech
            && model
                .overrides
                .as_ref()
                .and_then(|overrides| overrides.tools)
                == Some(true)
        {
            return Err(ApiError::invalid_argument(
                "a speech Model cannot call tools",
            ));
        }
        // A legacy default or a derived speech Model with tools=true predates
        // the speech metadata. Heal the stale override instead of blocking the
        // protocol edit; an explicit speech override is still refused above.
        let stale_tools_cleared =
            speech.is_some() && !explicit_speech && clear_stale_speech_tools_override(&mut model);
        if stale_tools_cleared {
            if let Some(sources) = model.field_sources.as_mut()
                && sources.tools == "custom"
            {
                sources.tools = if matches!(model.source, Some(ModelSource::Legacy)) {
                    "legacy"
                } else {
                    "fallback"
                }
                .to_owned();
            }
            changed = true;
        }
        if model.is_default && (speech.is_some() || realtime.is_some()) {
            if explicit_speech && speech.is_some() {
                return Err(ApiError::invalid_argument(
                    "the Space's default Model cannot be a speech Model; choose another default first",
                ));
            }
            // An old default whose name now resolves as speech loses the
            // default rather than blocking the protocol change.
            model.is_default = false;
            changed = true;
        }
        if model.realtime != realtime {
            model.realtime = realtime;
            changed = true;
        }
        if model.speech != speech {
            model.speech = speech;
            if let Some(sources) = model.field_sources.as_mut()
                && let Some(source) = sources.speech.as_mut()
                && matches!(source.source.as_str(), "name" | "legacy")
            {
                source.role = speech;
            }
            changed = true;
        }
        let tools_overridden = model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.tools)
            .is_some();
        if (speech.is_some() || realtime.is_some()) && model.tools {
            model.tools = false;
            if !tools_overridden
                && !stale_tools_cleared
                && let Some(sources) = model.field_sources.as_mut()
            {
                sources.tools = "fallback".to_owned();
            }
            changed = true;
        }
        updated_models.push(model);
    }

    if !changed {
        return Ok(None);
    }

    let default_model = if provider.owner.is_some() {
        None
    } else {
        updated_models
            .iter()
            .find(|model| model.is_default)
            .map(|model| model.id)
    };
    let models: Vec<RecordedModel> = updated_models.iter().map(recorded_model).collect();
    Ok(Some(ProviderModelsChange {
        models,
        default_model,
    }))
}

fn catalog_model(
    selected: &ModelView,
    provider: &ProviderView,
    catalog: Option<&Catalog>,
    protocol: ProviderProtocol,
) -> Option<CatalogLookup> {
    let catalog = catalog?;
    let preferred_vendor = provider
        .metadata_vendor
        .as_deref()
        .or(provider.vendor.as_deref());
    lookup_catalog_model(Some(catalog), preferred_vendor, &selected.name, protocol)
}

/// Drops a stale `tools=true` override from a Model whose speech role is
/// derived rather than explicitly stated.
fn clear_stale_speech_tools_override(model: &mut ModelView) -> bool {
    let empty = {
        let Some(overrides) = model.overrides.as_mut() else {
            return false;
        };
        if overrides.speech.is_some() || overrides.tools != Some(true) {
            return false;
        }
        overrides.tools = None;
        overrides.is_empty()
    };
    if empty {
        model.overrides = None;
    }
    true
}

/// Heals a kept Model whose speech role is derived while a legacy tools=true
/// override or resolved value still survives from before speech metadata.
fn heal_derived_speech_model(model: &mut ModelView) -> bool {
    if model.speech.is_none()
        || model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.speech)
            .is_some()
    {
        return false;
    }
    let cleared = clear_stale_speech_tools_override(model);
    let tools_overridden = model
        .overrides
        .as_ref()
        .and_then(|overrides| overrides.tools)
        .is_some();
    if !cleared && !model.tools {
        return false;
    }
    if let Some(sources) = model.field_sources.as_mut() {
        if cleared && sources.tools == "custom" {
            sources.tools = if matches!(model.source, Some(ModelSource::Legacy)) {
                "legacy"
            } else {
                "fallback"
            }
            .to_owned();
        } else if !tools_overridden && model.tools {
            sources.tools = "fallback".to_owned();
        }
    }
    if model.tools {
        model.tools = false;
    }
    true
}

/// Returns the default Model id a kept list may keep: an old derived-speech
/// default loses the mark; an explicit speech default is still refused.
fn kept_default_model(kept: &[ModelView]) -> Result<Option<Id>, ApiError> {
    let Some(model) = kept.iter().find(|model| model.is_default) else {
        return Ok(None);
    };
    if model.is_voice_only() {
        if model.realtime.is_some() {
            return Ok(None);
        }
        if model
            .overrides
            .as_ref()
            .and_then(|overrides| overrides.speech)
            .is_some()
        {
            return Err(ApiError::invalid_argument(
                "the Space's default Model cannot be a speech Model; choose another default first",
            ));
        }
        return Ok(None);
    }
    Ok(Some(model.id))
}
