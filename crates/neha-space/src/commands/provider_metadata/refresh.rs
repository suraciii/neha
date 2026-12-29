//! Refreshing a connection's Models against the current catalog, and the
//! override arithmetic an incremental edit re-applies.

use super::*;

/// Refreshes a Provider's Model list in its recorded mode.
pub(in crate::commands) async fn provider_refresh(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store(), command_id, record).await;
    }
    let _provider_write = context.locks().provider_writes().await;
    if let Some(record) = existing(context.store(), command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store(), command_id, record).await;
    }
    let (view, old_models) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let view = state
            .providers
            .get(&provider)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Provider"))?;
        require_provider_write_access(&state, &view, account, "refreshes a Provider", false)?;
        let old: Vec<ModelView> = state
            .models
            .values()
            .filter(|model| model.provider == provider)
            .cloned()
            .collect();
        (view, old)
    };
    let api_key = context
        .secrets()
        .provider_key(provider)
        .await
        .map_err(|_| ApiError::internal("the Provider key is missing"))?;
    let protocol = provider_protocol(&view)?;
    let mode = view.discovery_mode.unwrap_or_else(|| {
        if view.vendor.is_some() {
            ProviderDiscoveryMode::Catalog
        } else {
            ProviderDiscoveryMode::Discover
        }
    });
    let catalog = catalog_for(context, &view).await?;
    let old_by_name: HashMap<&str, &ModelView> = old_models
        .iter()
        .map(|model| (model.name.as_str(), model))
        .collect();
    let default_before = old_models
        .iter()
        .find(|model| model.is_default)
        .map(|model| model.name.clone());

    let models = match mode {
        ProviderDiscoveryMode::Catalog => {
            let vendor = view.vendor.as_deref().ok_or_else(|| {
                ApiError::invalid_argument("the catalog Provider names no vendor")
            })?;
            let catalog = catalog
                .as_deref()
                .ok_or_else(|| ApiError::invalid_argument("the catalog is unavailable"))?;
            let entry = catalog.provider(vendor).ok_or_else(|| {
                ApiError::invalid_argument(format!("the catalog has no vendor {vendor:?}"))
            })?;
            entry
                .models
                .values()
                .map(|model| {
                    let overrides = old_by_name
                        .get(model.id.as_str())
                        .and_then(|old| old.overrides.clone())
                        .unwrap_or_default();
                    resolve_model(
                        &model.id,
                        Some(&CatalogLookup::exact(vendor, model, protocol)),
                        None,
                        &overrides,
                        protocol,
                    )
                })
                .collect::<Result<Vec<_>, ApiError>>()?
        }
        ProviderDiscoveryMode::Discover => {
            let metadata_vendor = view.metadata_vendor.as_deref().or(view.vendor.as_deref());
            let discovered = discover_models(
                &view.base_url,
                &api_key,
                protocol,
                context.config().policy.security.clone(),
            )
            .await
            .map_err(discovery_error)?;
            let discovered = filter_discovered_chat_models(
                discovered,
                catalog.as_deref(),
                metadata_vendor,
                protocol,
            );
            let mut models = discovered
                .iter()
                .map(|model| {
                    if let Some(old) = old_by_name.get(model.name.as_str())
                        && matches!(old.source, Some(ModelSource::Legacy))
                    {
                        return Ok(resolved_from_view(old));
                    }
                    let overrides = old_by_name
                        .get(model.name.as_str())
                        .and_then(|old| old.overrides.clone())
                        .unwrap_or_default();
                    let catalog_model = lookup_catalog_model(
                        catalog.as_deref(),
                        metadata_vendor,
                        &model.name,
                        protocol,
                    );
                    resolve_model(
                        &model.name,
                        catalog_model.as_ref(),
                        Some(model),
                        &overrides,
                        protocol,
                    )
                })
                .collect::<Result<Vec<_>, ApiError>>()?;
            // A legacy record's values must not drift when the endpoint stops
            // listing the Model. Keep it beside the discovered ones until an
            // Admin resets its fields.
            for old in &old_models {
                if matches!(old.source, Some(ModelSource::Legacy))
                    && !models.iter().any(|model| model.name == old.name)
                {
                    models.push(resolved_from_view(old));
                }
            }
            models
        }
        ProviderDiscoveryMode::Named => old_models
            .iter()
            .map(|old| refresh_named(old, &view, catalog.as_deref(), protocol))
            .collect::<Result<Vec<_>, ApiError>>()?,
    };
    if models.is_empty() {
        return Err(ApiError::invalid_argument(
            "the Provider listed no Models; keep the current ones",
        ));
    }
    // A Provider whose Models are all voice-only (speech or native realtime)
    // needs no chat/tool Model. A mixed Provider still needs at least one
    // Model that can call tools.
    let all_voice_only = models.iter().all(|model| model.is_voice_only());
    if !all_voice_only && !models.iter().any(|model| model.tools) {
        return Err(ApiError::invalid_argument(
            "the Provider needs at least one Model that can call tools",
        ));
    }
    // A Provider that did not hold the Space's default must not take it away
    // from the Provider that does. Only a Provider that was the default keeps
    // (or replaces) its mark. Personal Providers never hold a Space default.
    let default_name = if view.owner.is_none() && default_before.is_some() {
        let kept = default_before.as_deref().filter(|name| {
            models.iter().any(|model| {
                &model.name == name
                    && model.overrides.enabled != Some(false)
                    && !model.is_voice_only()
            })
        });
        if let Some(name) = kept {
            Some(name.to_owned())
        } else if all_voice_only {
            // The old default became a voice-only Model (or stayed one from a
            // legacy record) and every enabled Model is voice-only: clear the
            // default instead of failing the whole refresh.
            None
        } else {
            Some(
                choose_default(
                    &models,
                    view.metadata_vendor.as_deref().or(view.vendor.as_deref()),
                )
                .map_err(|_| {
                    ApiError::invalid_argument("the Provider names no Model that can call tools")
                })?,
            )
        }
    } else {
        None
    };
    let scope = view.scope;
    let entries: Vec<(ModelView, RecordedModel)> = models
        .iter()
        .map(|model| {
            let id = old_by_name
                .get(model.name.as_str())
                .map_or_else(Id::new, |old| old.id);
            let view = resolved_view(
                id,
                provider,
                model,
                default_name.as_deref() == Some(model.name.as_str()),
                scope,
            );
            (view.clone(), recorded_model(&view))
        })
        .collect();
    let default_id: Option<Id> = default_name.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|(view, _)| view.name == name)
            .map(|(view, _)| view.id)
    });
    let default_view = default_name.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|(view, _)| view.name == name)
            .map(|(view, _)| view)
    });
    let _decisions = context.locks().approvals().await;
    if let Some(view) = default_view {
        if view.is_voice_only() {
            return Err(ApiError::invalid_argument(if view.realtime.is_some() {
                "a realtime Model cannot be the default Model"
            } else {
                "a speech Model cannot be the default Model"
            }));
        }
        if !view.tools {
            return Err(ApiError::invalid_argument(
                "the new default Model cannot call tools, so a Bot cannot use it",
            ));
        }
    }
    let models: Vec<RecordedModel> = entries.into_iter().map(|(_, data)| data).collect();
    // A refresh names where its data came from: `Discover` asked the endpoint;
    // `Catalog` and `Named` re-read local metadata only. The source is part of
    // the recorded answer, so a replayed refresh states it too rather than
    // claiming a network refresh every time or losing the field entirely.
    let refreshed_from = match mode {
        ProviderDiscoveryMode::Discover => "endpoint",
        ProviderDiscoveryMode::Catalog => "catalog",
        ProviderDiscoveryMode::Named => "named",
    };
    append_models_updated(
        CommandEnvelope {
            context,
            account,
            command_id,
            fingerprint,
        },
        provider,
        view.owner,
        models,
        default_id,
        Some(refreshed_from),
    )
    .await
}

fn refresh_named(
    old: &ModelView,
    provider: &ProviderView,
    catalog: Option<&Catalog>,
    protocol: ProviderProtocol,
) -> Result<ResolvedModel, ApiError> {
    if matches!(old.source, Some(ModelSource::Legacy)) {
        return Ok(resolved_from_view(old));
    }
    // The Provider states which metadata its Models inherit. An old Model's
    // source records where its values came from, not which vendor the Admin
    // chose now, so editing the metadata vendor takes effect on refresh.
    let vendor = provider
        .metadata_vendor
        .clone()
        .or_else(|| provider.vendor.clone());
    let catalog_model = lookup_catalog_model(catalog, vendor.as_deref(), &old.name, protocol);
    let matched_catalog = catalog_model.is_some();
    let overrides = old.overrides.clone().unwrap_or_default();
    let mut resolved = resolve_model(
        &old.name,
        catalog_model.as_ref(),
        None,
        &overrides,
        protocol,
    )?;
    if !matched_catalog {
        // A removed catalog entry falls back to the conservative values; a
        // Model that was discovered keeps that label, but a stale Catalog
        // label must not claim a source the catalog no longer has.
        resolved.source = match old.source {
            Some(ModelSource::Discovered) => ModelSource::Discovered,
            _ => ModelSource::Fallback,
        };
        resolved.display_name = old.display_name.clone();
    }
    Ok(resolved)
}

fn resolved_from_view(old: &ModelView) -> ResolvedModel {
    let mut overrides = old.overrides.clone().unwrap_or_default();
    let derived_speech = old.speech.is_some() && overrides.speech.is_none();
    let stale_tools = derived_speech && overrides.tools == Some(true);
    if stale_tools {
        overrides.tools = None;
    }
    let mut field_sources = old
        .field_sources
        .clone()
        .unwrap_or_else(|| legacy_field_sources(old));
    if stale_tools && field_sources.tools == "custom" {
        field_sources.tools = if matches!(old.source, Some(ModelSource::Legacy)) {
            "legacy"
        } else {
            "fallback"
        }
        .to_owned();
    }
    ResolvedModel {
        name: old.name.clone(),
        context_limit: old.context_limit,
        max_output: old.max_output,
        reads_images: old.reads_images,
        tools: if old.is_voice_only() {
            false
        } else {
            old.tools
        },
        thinking: old.thinking.clone(),
        // The projection already resolved the role against the Provider's
        // protocol, so a refreshed Model keeps what the record projects.
        speech: old.speech,
        realtime: old.realtime,
        display_name: old.display_name.clone(),
        status: old.status.clone(),
        release_date: old.release_date.clone(),
        metadata_unavailable: old.metadata_unavailable.unwrap_or(false),
        field_sources,
        pricing: old.pricing.clone(),
        source: old.source.clone().unwrap_or(ModelSource::Legacy),
        overrides,
    }
}

fn legacy_field_sources(model: &ModelView) -> ModelFieldSources {
    let overrides = model.overrides.as_ref();
    let field = |overridden: bool| {
        if overridden {
            "custom".to_owned()
        } else {
            "legacy".to_owned()
        }
    };
    let pricing_source = if overrides.is_some_and(|o| o.pricing.is_some()) {
        Some("custom".to_owned())
    } else if model.pricing.is_some() {
        Some("legacy".to_owned())
    } else {
        Some("unpriced".to_owned())
    };
    ModelFieldSources {
        context_limit: field(overrides.is_some_and(|o| o.context_limit.is_some())),
        max_output: field(overrides.is_some_and(|o| o.max_output.is_some())),
        reads_images: field(overrides.is_some_and(|o| o.reads_images.is_some())),
        tools: field(overrides.is_some_and(|o| o.tools.is_some())),
        thinking: field(overrides.is_some_and(|o| o.thinking.is_some())),
        pricing: pricing_source,
        speech: Some(SpeechFieldSource {
            role: model.speech,
            source: "legacy".to_owned(),
        }),
    }
}

/// Keeps the sources a legacy record already published, marks the fields the
/// edit states as custom, and turns a cleared override back into a legacy
/// value. A field reset to fallback keeps that recorded fallback.
pub(super) fn legacy_edit_field_sources(
    selected: &ModelView,
    overrides: &ModelOverrides,
) -> ModelFieldSources {
    let mut sources = selected
        .field_sources
        .clone()
        .unwrap_or_else(|| legacy_field_sources(selected));
    let old = selected.overrides.as_ref();
    let field = |source: &mut String, current: bool, previous: bool| {
        if current {
            *source = "custom".to_owned();
        } else if previous && source == "custom" {
            *source = "legacy".to_owned();
        }
    };
    field(
        &mut sources.context_limit,
        overrides.context_limit.is_some(),
        old.is_some_and(|old| old.context_limit.is_some()),
    );
    field(
        &mut sources.max_output,
        overrides.max_output.is_some(),
        old.is_some_and(|old| old.max_output.is_some()),
    );
    field(
        &mut sources.reads_images,
        overrides.reads_images.is_some(),
        old.is_some_and(|old| old.reads_images.is_some()),
    );
    field(
        &mut sources.tools,
        overrides.tools.is_some(),
        old.is_some_and(|old| old.tools.is_some()),
    );
    field(
        &mut sources.thinking,
        overrides.thinking.is_some(),
        old.is_some_and(|old| old.thinking.is_some()),
    );
    if overrides.pricing.is_some() {
        sources.pricing = Some("custom".to_owned());
    } else if old.is_some_and(|old| old.pricing.is_some())
        && sources.pricing.as_deref() == Some("custom")
    {
        sources.pricing = Some("unpriced".to_owned());
    }
    if let Some(role) = overrides.speech {
        sources.speech = Some(SpeechFieldSource {
            role: Some(role),
            source: "custom".to_owned(),
        });
    } else if old.is_some_and(|old| old.speech.is_some())
        && sources
            .speech
            .as_ref()
            .is_some_and(|speech| speech.source == "custom")
    {
        sources.speech = Some(SpeechFieldSource {
            role: None,
            source: "legacy".to_owned(),
        });
    } else if sources.speech.is_none() {
        sources.speech = Some(SpeechFieldSource {
            role: selected.speech,
            source: "legacy".to_owned(),
        });
    }
    sources
}

pub(super) fn merge_overrides(base: &ModelOverrides, patch: &ModelOverrides) -> ModelOverrides {
    // Enabled is the default a Model already has, so stating `true` leaves no
    // override behind; only a pause (`false`) is a choice the record keeps.
    let enabled = patch.enabled.or(base.enabled).filter(|enabled| !enabled);
    ModelOverrides {
        context_limit: patch.context_limit.or(base.context_limit),
        max_output: patch.max_output.or(base.max_output),
        reads_images: patch.reads_images.or(base.reads_images),
        tools: patch.tools.or(base.tools),
        thinking: patch.thinking.clone().or_else(|| base.thinking.clone()),
        pricing: patch.pricing.clone().or_else(|| base.pricing.clone()),
        speech: patch.speech.or(base.speech),
        enabled,
    }
}

pub(super) fn clear_overrides(
    base: &ModelOverrides,
    fields: &[ModelOverrideField],
) -> ModelOverrides {
    let mut next = base.clone();
    if fields.is_empty() {
        // Restoring a Model's inherited fields does not undo a pause: the row
        // switch owns that state, and the reset names only resolved fields.
        return ModelOverrides {
            enabled: base.enabled,
            ..ModelOverrides::default()
        };
    }
    for field in fields {
        match field {
            ModelOverrideField::ContextLimit => next.context_limit = None,
            ModelOverrideField::MaxOutput => next.max_output = None,
            ModelOverrideField::ReadsImages => next.reads_images = None,
            ModelOverrideField::Tools => next.tools = None,
            ModelOverrideField::Thinking => next.thinking = None,
            ModelOverrideField::Pricing => next.pricing = None,
            ModelOverrideField::Speech => next.speech = None,
            ModelOverrideField::Enabled => next.enabled = None,
        }
    }
    next
}

/// Resets named fields of a legacy Model without touching the others.
pub(super) fn reset_legacy_fields(
    resolved: &mut ResolvedModel,
    fields: &[ModelOverrideField],
    entry: Option<&CatalogLookup>,
    protocol: ProviderProtocol,
) {
    for field in fields {
        match field {
            ModelOverrideField::ContextLimit => {
                resolved.context_limit = entry
                    .and_then(|metadata| metadata.context_limit)
                    .unwrap_or(FALLBACK_CONTEXT_LIMIT);
                resolved.field_sources.context_limit =
                    if entry.is_some_and(|metadata| metadata.context_limit.is_some()) {
                        "catalog".to_owned()
                    } else {
                        "fallback".to_owned()
                    };
            }
            ModelOverrideField::MaxOutput => {
                resolved.max_output = entry
                    .and_then(|metadata| metadata.max_output)
                    .unwrap_or(FALLBACK_MAX_OUTPUT);
                resolved.field_sources.max_output =
                    if entry.is_some_and(|metadata| metadata.max_output.is_some()) {
                        "catalog".to_owned()
                    } else {
                        "fallback".to_owned()
                    };
            }
            ModelOverrideField::ReadsImages => {
                resolved.reads_images = entry.is_some_and(|metadata| metadata.reads_images);
                resolved.field_sources.reads_images = if entry.is_some() {
                    "catalog"
                } else {
                    "fallback"
                }
                .to_owned();
            }
            ModelOverrideField::Tools => {
                resolved.tools = if resolved.is_voice_only() {
                    false
                } else {
                    entry.is_none_or(|metadata| metadata.tools)
                };
                resolved.field_sources.tools = if resolved.is_voice_only() {
                    "fallback"
                } else if entry.is_some() {
                    "catalog"
                } else {
                    "fallback"
                }
                .to_owned();
            }
            ModelOverrideField::Thinking => {
                resolved.thinking = entry.and_then(|metadata| metadata.thinking.clone());
                resolved.field_sources.thinking = if entry.is_some() {
                    "catalog"
                } else {
                    "fallback"
                }
                .to_owned();
            }
            ModelOverrideField::Pricing => {
                resolved.pricing = entry.and_then(|metadata| metadata.pricing.clone());
                resolved.field_sources.pricing = Some(
                    if resolved.pricing.is_some() {
                        "catalog"
                    } else {
                        "unpriced"
                    }
                    .to_owned(),
                );
            }
            ModelOverrideField::Speech => {
                let speech = if resolved.realtime.is_some() {
                    None
                } else {
                    entry.and_then(|metadata| metadata.speech).or_else(|| {
                        neha_record::state::speech_role_of(&resolved.name, Some(protocol))
                    })
                };
                resolved.speech = speech;
                if speech.is_some() || resolved.realtime.is_some() {
                    resolved.tools = false;
                    resolved.field_sources.tools = "fallback".to_owned();
                }
                let source = if entry.is_some_and(|metadata| metadata.speech.is_some()) {
                    "catalog"
                } else if neha::model::speech_role_for_name(&resolved.name).is_some() {
                    "name"
                } else {
                    "legacy"
                };
                resolved.field_sources.speech = Some(SpeechFieldSource {
                    role: speech,
                    source: source.to_owned(),
                });
            }
            ModelOverrideField::Enabled => {}
        }
    }
}
