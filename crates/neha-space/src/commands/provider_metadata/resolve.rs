//! Model resolution: catalog lookup, discovery, and the default choice.
//!
//! Every Model value is resolved here, whichever connection or edit names
//! it, so a write and a refresh share one rule for inherited fields.

use super::*;

/// The context window a Model gets when no source names one.
pub(super) const FALLBACK_CONTEXT_LIMIT: u32 = 128_000;
/// The reply limit a Model gets when no source names one.
pub(super) const FALLBACK_MAX_OUTPUT: u32 = 8_192;

/// One Model with every inherited and stated field resolved.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ResolvedModel {
    pub(super) name: String,
    pub(super) context_limit: u32,
    pub(super) max_output: u32,
    pub(super) reads_images: bool,
    pub(super) tools: bool,
    pub(super) thinking: Option<Thinking>,
    /// The speech role this Model serves under the connecting protocol, if any.
    ///
    /// Resolved here because the connection's protocol is known here: a Model
    /// named like a transcriber under a protocol with no speech endpoint
    /// carries no role, so Settings never offers voice the routes refuse.
    pub(super) speech: Option<neha::model::SpeechRole>,
    /// The native realtime dialog dialect, when this is a realtime Model.
    pub(super) realtime: Option<neha::model::RealtimeDialogKind>,
    pub(super) display_name: Option<String>,
    pub(super) status: Option<String>,
    pub(super) release_date: Option<String>,
    pub(super) metadata_unavailable: bool,
    pub(super) field_sources: ModelFieldSources,
    pub(super) pricing: Option<ModelPricing>,
    pub(super) source: ModelSource,
    pub(super) overrides: ModelOverrides,
}

impl ResolvedModel {
    pub(super) fn thinks(&self) -> bool {
        self.thinking.as_ref().is_some_and(Thinking::is_thinking)
    }

    pub(super) fn is_voice_only(&self) -> bool {
        neha::model::is_voice_only_model(self.speech, self.realtime)
    }
}

/// Finds the catalog metadata for one Model id, optionally preferring one vendor.
///
/// Delegates to [`Catalog::lookup_model`] so Space and Control Plane share one
/// authoritative matching rule.
pub(super) fn lookup_catalog_model(
    catalog: Option<&Catalog>,
    vendor: Option<&str>,
    name: &str,
    protocol: ProviderProtocol,
) -> Option<CatalogLookup> {
    catalog?.lookup_model(vendor, name, protocol)
}

/// The fields a custom Provider connection declares.
#[derive(Clone, Debug)]
pub(super) struct CustomPlan {
    pub(super) protocol: ProviderProtocol,
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) metadata_vendor: Option<String>,
    pub(super) declarations: Vec<ModelDeclaration>,
    pub(super) discover: bool,
    pub(super) selected_models: Vec<String>,
    pub(super) enabled_models: Vec<String>,
    pub(super) default_model: Option<String>,
    /// Previews allow a `/v1` sibling retry and a shorter timeout.
    pub(super) preview: bool,
}

/// The fields a catalog vendor connection or preview declares.
#[derive(Clone, Debug)]
pub(super) struct VendorPlan {
    pub(super) vendor: String,
    pub(super) base_url: Option<String>,
    pub(super) protocol: Option<ProviderProtocol>,
    pub(super) api_key: String,
    pub(super) discover: bool,
    pub(super) enabled_models: Vec<String>,
    pub(super) default_model: Option<String>,
    pub(super) preview: bool,
}

/// Resolves one Model from the four layers.
pub(super) fn resolve_model(
    name: &str,
    catalog: Option<&CatalogLookup>,
    discovered: Option<&DiscoveredModel>,
    overrides: &ModelOverrides,
    protocol: ProviderProtocol,
) -> Result<ResolvedModel, ApiError> {
    if overrides.context_limit == Some(0) {
        return Err(ApiError::invalid_argument(
            "a Model's context window must be positive",
        ));
    }
    if overrides.max_output == Some(0) {
        return Err(ApiError::invalid_argument(
            "a Model's largest reply must be positive",
        ));
    }
    let fallback_catalog = catalog.is_some_and(|metadata| !metadata.exact);
    let catalog_context = catalog.and_then(|metadata| metadata.context_limit);
    let discovered_context = discovered.and_then(|model| model.context_limit);
    let catalog_output = catalog.and_then(|metadata| metadata.max_output);
    let discovered_output = discovered.and_then(|model| model.max_output);
    // An exact catalog entry leads discovery, as it always has. A normalized or
    // cross-vendor fallback is less authoritative, so the endpoint's stated
    // value leads it and the fallback only fills what discovery omits.
    let (context_limit, context_source) = if let Some(overridden) = overrides.context_limit {
        (overridden, None)
    } else if fallback_catalog {
        match (discovered_context, catalog_context) {
            (Some(value), _) => (value, Some("discovered")),
            (None, Some(value)) => (value, Some("catalog")),
            (None, None) => (FALLBACK_CONTEXT_LIMIT, None),
        }
    } else if let Some(value) = catalog_context {
        (value, Some("catalog"))
    } else if let Some(value) = discovered_context {
        (value, Some("discovered"))
    } else {
        (FALLBACK_CONTEXT_LIMIT, None)
    };
    let (max_output, output_source) = if let Some(overridden) = overrides.max_output {
        (overridden, None)
    } else if fallback_catalog {
        match (discovered_output, catalog_output) {
            (Some(value), _) => (value, Some("discovered")),
            (None, Some(value)) => (value, Some("catalog")),
            (None, None) => (FALLBACK_MAX_OUTPUT, None),
        }
    } else if let Some(value) = catalog_output {
        (value, Some("catalog"))
    } else if let Some(value) = discovered_output {
        (value, Some("discovered"))
    } else {
        (FALLBACK_MAX_OUTPUT, None)
    };
    let reads_images = overrides
        .reads_images
        .or_else(|| catalog.map(|metadata| metadata.reads_images))
        .unwrap_or(false);
    // Explicit speech metadata wins over catalog/discovery metadata, then the
    // shared name classifier; the Provider protocol always gates it. An
    // explicit role on a protocol without speech endpoints is a caller error
    // rather than a silently ignored override.
    let realtime = protocol
        .serves_speech()
        .then(|| neha::model::realtime_dialog_kind_for_name(name))
        .flatten();
    let mut effective_overrides = overrides.clone();
    if realtime.is_some() {
        effective_overrides.speech = None;
        effective_overrides.tools = None;
    }
    let explicit_speech = overrides.speech.is_some() && realtime.is_none();
    let (speech, speech_source) = if realtime.is_some() {
        (None, "name")
    } else if let Some(role) = overrides.speech {
        if !protocol.serves_speech() {
            return Err(ApiError::invalid_argument(
                "the Provider protocol does not support speech Models",
            ));
        }
        (Some(role), "custom")
    } else if !protocol.serves_speech() {
        (None, "name")
    } else if let Some(role) = catalog.and_then(|metadata| metadata.speech) {
        (Some(role), "catalog")
    } else if let Some(role) = discovered.and_then(|model| model.speech) {
        (Some(role), "discovered")
    } else {
        (neha::model::speech_role_for_name(name), "name")
    };
    // A speech Model never calls tools and never becomes a chat/tool default.
    // An explicit speech role plus tools=true is refused. A derived speech
    // role (catalog, discovery, or name) predating speech metadata may still
    // carry a stale tools=true override; resolving it to false and dropping
    // that override lets refresh/edit heal the old record.
    if speech.is_some() && !explicit_speech && effective_overrides.tools == Some(true) {
        effective_overrides.tools = None;
    }
    let tools = if realtime.is_some() {
        false
    } else if speech.is_some() {
        if explicit_speech && overrides.tools == Some(true) {
            return Err(ApiError::invalid_argument(
                "a speech Model cannot call tools",
            ));
        }
        false
    } else {
        effective_overrides
            .tools
            .or_else(|| catalog.map(|metadata| metadata.tools))
            .unwrap_or(true)
    };
    let thinking = match &overrides.thinking {
        Some(ThinkingOverride::Disabled) => None,
        Some(ThinkingOverride::Mapping(mapping)) => {
            Some(checked_thinking(mapping.levels.clone(), protocol)?)
        }
        None => catalog.and_then(|metadata| metadata.thinking.clone()),
    };
    let catalog_display = catalog
        .and_then(|metadata| metadata.display_name.clone())
        .filter(|display| display != name);
    let discovered_display = discovered
        .and_then(|model| model.display_name.clone())
        .filter(|display| display != name);
    let display_name = if fallback_catalog {
        discovered_display.or(catalog_display)
    } else {
        catalog_display.or(discovered_display)
    };
    let status = catalog.and_then(|metadata| metadata.status.clone());
    let release_date = catalog.and_then(|metadata| metadata.release_date.clone());
    let source = match catalog {
        Some(metadata) => ModelSource::Catalog {
            vendor: metadata.vendor.clone(),
            model: metadata.model.clone(),
        },
        None if discovered.is_some() => ModelSource::Discovered,
        None => ModelSource::Fallback,
    };
    let context_fallback = overrides.context_limit.is_none()
        && catalog_context.is_none()
        && discovered_context.is_none();
    let output_fallback =
        overrides.max_output.is_none() && catalog_output.is_none() && discovered_output.is_none();
    let capability_fallback = catalog.is_none()
        && (overrides.reads_images.is_none()
            || overrides.tools.is_none()
            || overrides.thinking.is_none());
    let field = |overridden: bool, available_source: Option<&str>| {
        if overridden {
            "custom".to_owned()
        } else if let Some(source) = available_source {
            source.to_owned()
        } else {
            "fallback".to_owned()
        }
    };
    let catalog_capabilities = catalog.map(|_| "catalog");
    let pricing = overrides
        .pricing
        .clone()
        .or_else(|| catalog.and_then(|metadata| metadata.pricing.clone()));
    let pricing_source = if overrides.pricing.is_some() {
        Some("custom".to_owned())
    } else if catalog.is_some_and(|metadata| metadata.pricing.is_some()) {
        Some("catalog".to_owned())
    } else {
        Some("unpriced".to_owned())
    };
    let field_sources = ModelFieldSources {
        context_limit: field(overrides.context_limit.is_some(), context_source),
        max_output: field(overrides.max_output.is_some(), output_source),
        reads_images: field(overrides.reads_images.is_some(), catalog_capabilities),
        tools: field(
            effective_overrides.tools.is_some(),
            if speech.is_some() || realtime.is_some() {
                None
            } else {
                catalog_capabilities
            },
        ),
        thinking: field(overrides.thinking.is_some(), catalog_capabilities),
        pricing: pricing_source,
        speech: Some(neha::surface::SpeechFieldSource {
            role: speech,
            source: speech_source.to_owned(),
        }),
    };

    Ok(ResolvedModel {
        name: name.to_owned(),
        context_limit,
        max_output,
        reads_images,
        tools,
        thinking,
        speech,
        realtime,
        display_name,
        status,
        release_date,
        metadata_unavailable: context_fallback || output_fallback || capability_fallback,
        field_sources,
        pricing,
        source,
        overrides: effective_overrides,
    })
}

/// Filters clear non-chat utility/media endpoints from a live `/models`
/// response without dropping any Model the catalog knows can call tools,
/// whose listing states an explicit speech role, or whose name names a speech
/// role (`whisper`, `transcribe`, `asr`, `tts`, `speech`), so voice Models
/// stay selectable for dictation and read-aloud.
///
/// If every entry on an unusual proxy would be filtered out, keeps the
/// original list so discovery never turns a non-empty response empty, except
/// entries whose explicit speech role is gated off by the protocol.
pub(super) fn filter_discovered_chat_models(
    discovered: Vec<DiscoveredModel>,
    catalog: Option<&Catalog>,
    metadata_vendor: Option<&str>,
    protocol: ProviderProtocol,
) -> Vec<DiscoveredModel> {
    if discovered.is_empty() {
        return discovered;
    }
    let filtered: Vec<DiscoveredModel> = discovered
        .iter()
        .filter(|model| {
            let catalog_supports_tools =
                lookup_catalog_model(catalog, metadata_vendor, &model.name, protocol)
                    .is_some_and(|metadata| metadata.tools);
            catalog_supports_tools
                || (model.speech.is_some() && protocol.serves_speech())
                || (neha::model::realtime_dialog_kind_for_name(&model.name).is_some()
                    && protocol.serves_speech())
                || is_likely_chat_model(&model.name)
                || neha::model::speech_role_for_name(&model.name).is_some()
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        discovered
            .into_iter()
            .filter(|model| {
                (model.speech.is_none() || protocol.serves_speech())
                    && !(neha::model::realtime_dialog_kind_for_name(&model.name).is_some()
                        && !protocol.serves_speech())
            })
            .collect()
    } else {
        filtered
    }
}

/// Discovers Models from an endpoint, optionally retrying the OpenAI `/v1`
/// sibling during a read-only preview so the caller can offer to adopt it.
async fn discover_for_plan(
    base_url: &str,
    api_key: &str,
    protocol: ProviderProtocol,
    security: crate::config::SecurityPolicy,
    preview: bool,
) -> Result<(Vec<DiscoveredModel>, Option<String>), DiscoveryError> {
    let timeout = if preview {
        std::time::Duration::from_secs(10)
    } else {
        std::time::Duration::from_secs(15)
    };
    match discover_models_with_timeout(base_url, api_key, protocol, security.clone(), timeout).await
    {
        Ok(models) => Ok((models, None)),
        Err(DiscoveryError::HttpStatus(404))
            if preview
                && matches!(
                    protocol,
                    ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
                ) =>
        {
            if let Some(suggested) = suggested_v1_base(base_url) {
                match discover_models_with_timeout(&suggested, api_key, protocol, security, timeout)
                    .await
                {
                    Ok(models) => return Ok((models, Some(suggested))),
                    Err(DiscoveryError::HttpStatus(code @ (401 | 403))) => {
                        return Err(DiscoveryError::HttpStatus(code));
                    }
                    Err(_) => {}
                }
            }
            Err(DiscoveryError::HttpStatus(404))
        }
        Err(error) => Err(error),
    }
}

/// Marks every Model outside `enabled_models` as disabled via sparse overrides.
///
/// Refuses unknown names rather than dropping them silently.
fn apply_enabled_models(
    models: &mut [ResolvedModel],
    enabled_models: &[String],
) -> Result<(), ApiError> {
    if enabled_models.is_empty() {
        return Ok(());
    }
    let available: HashSet<&str> = models.iter().map(|model| model.name.as_str()).collect();
    let missing: Vec<&str> = enabled_models
        .iter()
        .map(String::as_str)
        .filter(|name| !available.contains(name))
        .collect();
    if !missing.is_empty() {
        return Err(ApiError::invalid_argument(format!(
            "the Provider does not list {}",
            missing.join(", ")
        )));
    }
    let enabled: HashSet<&str> = enabled_models.iter().map(String::as_str).collect();
    for model in models {
        if !enabled.contains(model.name.as_str()) {
            model.overrides.enabled = Some(false);
        }
    }
    Ok(())
}

/// Chooses or validates a Provider's default Model from its enabled Models.
fn resolve_default_model(
    models: &[ResolvedModel],
    requested: Option<String>,
    vendor: Option<&str>,
) -> Result<Option<String>, ApiError> {
    match requested {
        Some(name) => {
            if let Some(model) = models.iter().find(|model| model.name == name) {
                if model.overrides.enabled == Some(false) {
                    return Err(ApiError::invalid_argument(
                        "the default Model cannot be paused",
                    ));
                }
                if model.speech.is_some() {
                    return Err(ApiError::invalid_argument(
                        "a speech Model cannot be the default Model",
                    ));
                }
                if model.realtime.is_some() {
                    return Err(ApiError::invalid_argument(
                        "a realtime Model cannot be the default Model",
                    ));
                }
                if !model.tools {
                    return Err(ApiError::invalid_argument(
                        "the default Model cannot call tools, so a Bot cannot use it",
                    ));
                }
                Ok(Some(name))
            } else {
                Err(ApiError::invalid_argument(
                    "the default Model is not declared",
                ))
            }
        }
        None => {
            let enabled: Vec<&ResolvedModel> = models
                .iter()
                .filter(|model| model.overrides.enabled != Some(false))
                .collect();
            if !enabled.is_empty() && enabled.iter().all(|model| model.is_voice_only()) {
                return Ok(None);
            }
            Ok(Some(choose_default(models, vendor)?))
        }
    }
}

/// Resolves a catalog vendor connection or preview, using live `/models`
/// discovery when requested and falling back to the vendor's catalog snapshot
/// only when the endpoint exposes no readable listing.
pub(super) async fn vendor_plan(
    context: &ProvidersEnv<'_>,
    input: VendorPlan,
) -> Result<ProviderPlan, ApiError> {
    let catalog = context
        .plugins
        .catalog
        .catalog()
        .await
        .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
    let vendor = input.vendor.as_str();
    let provider = catalog.provider(vendor).ok_or_else(|| {
        ApiError::invalid_argument(format!("the catalog has no vendor {vendor:?}"))
    })?;
    let protocol = input
        .protocol
        .or_else(|| provider.protocol())
        .ok_or_else(|| {
            ApiError::invalid_argument(format!(
                "the catalog vendor {vendor:?} speaks no protocol Neha implements"
            ))
        })?;
    let base_url = input
        .base_url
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

    let resolve_catalog_models = || -> Result<Vec<ResolvedModel>, ApiError> {
        provider
            .models
            .values()
            .map(|model| {
                resolve_model(
                    &model.id,
                    Some(&CatalogLookup::exact(vendor, model, protocol)),
                    None,
                    &ModelOverrides::default(),
                    protocol,
                )
            })
            .collect()
    };

    // Cartesia's fixed catalog overlay has no discoverable listing; connecting
    // it always uses the catalog snapshot directly.
    let discover = input.discover && !provider.discovery_disabled();
    let (mut models, discovery_mode, metadata_vendor, suggested_base_url) = if discover {
        match discover_for_plan(
            &base_url,
            &input.api_key,
            protocol,
            context.core.config.policy.security.clone(),
            input.preview,
        )
        .await
        {
            Ok((discovered, suggested)) => {
                let discovered = filter_discovered_chat_models(
                    discovered,
                    Some(catalog.as_ref()),
                    Some(vendor),
                    protocol,
                );
                let resolved = discovered
                    .iter()
                    .map(|model| {
                        let catalog_model = lookup_catalog_model(
                            Some(catalog.as_ref()),
                            Some(vendor),
                            &model.name,
                            protocol,
                        );
                        resolve_model(
                            &model.name,
                            catalog_model.as_ref(),
                            Some(model),
                            &ModelOverrides::default(),
                            protocol,
                        )
                    })
                    .collect::<Result<Vec<_>, ApiError>>()?;
                (
                    resolved,
                    ProviderDiscoveryMode::Discover,
                    Some(vendor.to_owned()),
                    suggested,
                )
            }
            Err(error) if is_unsupported_listing(&error) => (
                resolve_catalog_models()?,
                ProviderDiscoveryMode::Catalog,
                None,
                None,
            ),
            Err(error) => return Err(discovery_error(error)),
        }
    } else {
        (
            resolve_catalog_models()?,
            ProviderDiscoveryMode::Catalog,
            None,
            None,
        )
    };

    if models.is_empty() {
        return Err(ApiError::invalid_argument(format!(
            "the catalog vendor {vendor:?} names no usable Models"
        )));
    }
    apply_enabled_models(&mut models, &input.enabled_models)?;
    let default_model = if discovery_mode == ProviderDiscoveryMode::Catalog
        && input.enabled_models.is_empty()
        && input.default_model.is_none()
    {
        if let Some(chosen) = provider.default_model_name() {
            Some(chosen)
        } else if models.iter().all(|model| model.is_voice_only()) {
            // A speech-only catalog vendor (Cartesia) connects without a chat
            // or tool default; read-aloud uses its explicit speech Models.
            None
        } else {
            return Err(ApiError::invalid_argument(format!(
                "the catalog vendor {vendor:?} names no Model that can call tools"
            )));
        }
    } else {
        resolve_default_model(&models, input.default_model, Some(vendor))?
    };

    Ok(ProviderPlan {
        protocol,
        base_url,
        vendor: Some(vendor.to_owned()),
        metadata_vendor,
        discovery_mode,
        models,
        default_model,
        suggested_base_url,
    })
}

/// Resolves the Models of a custom Provider connection.
pub(super) async fn custom_plan(
    context: &ProvidersEnv<'_>,
    _provider: Id,
    input: CustomPlan,
) -> Result<ProviderPlan, ApiError> {
    let catalog = if let Some(vendor) = &input.metadata_vendor {
        let catalog = context
            .plugins
            .catalog
            .catalog()
            .await
            .map_err(|error| ApiError::invalid_argument(error.to_string()))?;
        if catalog.provider(vendor).is_none() {
            return Err(ApiError::invalid_argument(format!(
                "the catalog has no vendor {vendor:?}"
            )));
        }
        Some(catalog)
    } else {
        // Custom Providers without an explicit metadata vendor still match
        // known Model ids across the local catalog best-effort so proxies and
        // multi-vendor gateways get accurate capabilities and limits out of
        // the box without failing if the catalog cache is unreadable.
        context.plugins.catalog.catalog().await.ok()
    };

    let (declarations, discovered, discovery_mode, suggested_base_url) = if input.discover {
        let (discovered, suggested) = discover_for_plan(
            &input.base_url,
            &input.api_key,
            input.protocol,
            context.core.config.policy.security.clone(),
            input.preview,
        )
        .await
        .map_err(discovery_error)?;
        let mut discovered = filter_discovered_chat_models(
            discovered,
            catalog.as_deref(),
            input.metadata_vendor.as_deref(),
            input.protocol,
        );
        if !input.selected_models.is_empty() {
            let selected: HashSet<&str> =
                input.selected_models.iter().map(String::as_str).collect();
            let missing: Vec<&str> = input
                .selected_models
                .iter()
                .map(String::as_str)
                .filter(|name| !discovered.iter().any(|model| model.name == *name))
                .collect();
            if !missing.is_empty() {
                return Err(ApiError::invalid_argument(format!(
                    "the endpoint does not list {}",
                    missing.join(", ")
                )));
            }
            discovered.retain(|model| selected.contains(model.name.as_str()));
        }
        let declarations = discovered
            .iter()
            .map(|model| ModelDeclaration {
                name: model.name.clone(),
                overrides: ModelOverrides::default(),
            })
            .collect();
        (
            declarations,
            Some(discovered),
            ProviderDiscoveryMode::Discover,
            suggested,
        )
    } else if !input.declarations.is_empty() {
        (input.declarations, None, ProviderDiscoveryMode::Named, None)
    } else {
        return Err(ApiError::invalid_argument(
            "a Provider needs at least one Model",
        ));
    };

    let mut seen = HashSet::new();
    for declaration in &declarations {
        if !seen.insert(declaration.name.clone()) {
            return Err(ApiError::invalid_argument(format!(
                "the Model {:?} is declared twice",
                declaration.name
            )));
        }
    }

    let discovered_by_name: HashMap<&str, &DiscoveredModel> = discovered
        .as_ref()
        .map(|models| {
            models
                .iter()
                .map(|model| (model.name.as_str(), model))
                .collect()
        })
        .unwrap_or_default();
    let mut models = declarations
        .iter()
        .map(|declaration| {
            let catalog_model = lookup_catalog_model(
                catalog.as_deref(),
                input.metadata_vendor.as_deref(),
                &declaration.name,
                input.protocol,
            );
            resolve_model(
                &declaration.name,
                catalog_model.as_ref(),
                discovered_by_name.get(declaration.name.as_str()).copied(),
                &declaration.overrides,
                input.protocol,
            )
        })
        .collect::<Result<Vec<_>, ApiError>>()?;

    apply_enabled_models(&mut models, &input.enabled_models)?;
    let default_model = resolve_default_model(
        &models,
        input.default_model,
        input.metadata_vendor.as_deref(),
    )?;

    Ok(ProviderPlan {
        protocol: input.protocol,
        base_url: input.base_url,
        vendor: None,
        metadata_vendor: input.metadata_vendor,
        discovery_mode,
        models,
        default_model,
        suggested_base_url,
    })
}

/// Chooses the default Model from a Provider's usable Models.
///
/// The shared catalog policy ranks a general Model before a vertical or
/// specialized one, a known vendor's mainline family before the partner
/// families it hosts, and a mainline variant before fast or experimental
/// variants, so a quick connect or CLI command does not land on a vertical
/// or co-branded Model.
pub(super) fn choose_default(
    models: &[ResolvedModel],
    vendor: Option<&str>,
) -> Result<String, ApiError> {
    let usable: Vec<&ResolvedModel> = models
        .iter()
        .filter(|model| {
            !model.is_voice_only() && model.tools && model.overrides.enabled != Some(false)
        })
        .collect();
    if usable.is_empty() {
        return Err(ApiError::invalid_argument(
            "the Provider names no Model that can call tools",
        ));
    }
    let active: Vec<&ResolvedModel> = usable
        .iter()
        .copied()
        .filter(|model| model.status.as_deref() != Some("deprecated"))
        .collect();
    let pool = if active.is_empty() { &usable } else { &active };
    let chosen = pool
        .iter()
        .copied()
        .max_by(|left, right| {
            compare_default_models(
                vendor,
                &DefaultModelCandidate {
                    id: &left.name,
                    display_name: left.display_name.as_deref(),
                    release_date: left.release_date.as_deref(),
                    reads_images: left.reads_images,
                },
                &DefaultModelCandidate {
                    id: &right.name,
                    display_name: right.display_name.as_deref(),
                    release_date: right.release_date.as_deref(),
                    reads_images: right.reads_images,
                },
            )
        })
        .expect("the usable Model list is not empty");
    Ok(chosen.name.clone())
}

pub(super) fn discovery_error(error: DiscoveryError) -> ApiError {
    match error {
        DiscoveryError::Transport => ApiError::unavailable(error.to_string()),
        _ => ApiError::invalid_argument(error.to_string()),
    }
}

pub(super) fn resolved_view(
    id: Id,
    provider: Id,
    model: &ResolvedModel,
    is_default: bool,
    scope: ProviderScope,
) -> ModelView {
    ModelView {
        id,
        provider,
        name: model.name.clone(),
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks: model.thinks(),
        tools: model.tools,
        thinking: model.thinking.clone(),
        thinking_levels: legacy_thinking_levels(model.thinking.as_ref()),
        source: Some(model.source.clone()),
        overrides: (!model.overrides.is_empty()).then(|| model.overrides.clone()),
        display_name: model.display_name.clone(),
        status: model.status.clone(),
        release_date: model.release_date.clone(),
        speech: model.speech,
        realtime: model.realtime,
        metadata_unavailable: Some(model.metadata_unavailable),
        field_sources: Some(model.field_sources.clone()),
        pricing: model.pricing.clone(),
        scope,
        is_default,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FALLBACK_CONTEXT_LIMIT, FALLBACK_MAX_OUTPUT, ResolvedModel, choose_default,
        filter_discovered_chat_models, lookup_catalog_model, resolve_default_model, resolve_model,
    };
    use crate::catalog::CatalogStore;
    use crate::config::{CatalogConfig, SecurityPolicy};
    use neha::surface::{ModelFieldSources, ModelOverrides, ModelSource, ProviderProtocol};
    use neha_model_client::DiscoveredModel;
    use neha_model_client::catalog::CatalogLookup;
    use neha_model_client::catalog::{base_model_id, normalized_model_id, strict_majority};

    #[test]
    fn discovery_keeps_chat_and_speech_models() {
        let discovered = [
            "gpt-4o-transcribe",
            "whisper-1",
            "tts-1",
            "claude-sonnet-4",
            "text-embedding-3-large",
            "gpt-4o-realtime-preview",
            "gpt-4o-audio-preview",
            "dall-e-3",
        ]
        .into_iter()
        .map(|name| DiscoveredModel {
            name: name.to_owned(),
            display_name: None,
            context_limit: None,
            max_output: None,
            speech: None,
        })
        .collect::<Vec<_>>();
        let kept: Vec<String> = filter_discovered_chat_models(
            discovered,
            None,
            None,
            ProviderProtocol::ChatCompletions,
        )
        .into_iter()
        .map(|model| model.name)
        .collect();
        assert_eq!(
            kept,
            ["gpt-4o-transcribe", "whisper-1", "tts-1", "claude-sonnet-4",]
        );
    }

    #[test]
    fn an_unknown_speech_model_cannot_become_the_chat_default() {
        let overrides = ModelOverrides::default();
        let chat = resolve_model(
            "custom-chat",
            None,
            None,
            &overrides,
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        let stt = resolve_model(
            "my-whisper",
            None,
            None,
            &overrides,
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        let tts = resolve_model(
            "my-tts",
            None,
            None,
            &overrides,
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert!(chat.tools);
        assert!(
            !stt.tools,
            "an unknown speech-to-text Model cannot call tools"
        );
        assert!(!tts.tools, "an unknown speech Model cannot call tools");
        assert_eq!(
            choose_default(&[stt, chat, tts], None).unwrap(),
            "custom-chat"
        );
    }

    fn catalog_with_speech(role: Option<neha::model::SpeechRole>) -> CatalogLookup {
        CatalogLookup {
            vendor: "vendor".to_owned(),
            model: "custom-voice".to_owned(),
            display_name: None,
            context_limit: None,
            max_output: None,
            reads_images: false,
            tools: true,
            speech: role,
            thinking: None,
            review_effort_support: Default::default(),
            status: None,
            release_date: None,
            pricing: None,
            exact: true,
        }
    }

    fn discovered_with_speech(role: Option<neha::model::SpeechRole>) -> DiscoveredModel {
        DiscoveredModel {
            name: "custom-voice".to_owned(),
            display_name: None,
            context_limit: None,
            max_output: None,
            speech: role,
        }
    }

    #[test]
    fn speech_precedence_is_override_then_catalog_then_discovered_then_name() {
        use neha::model::SpeechRole::{Synthesize, Transcribe};
        use neha::surface::ProviderProtocol::ChatCompletions;

        let override_role = ModelOverrides {
            speech: Some(Synthesize),
            ..ModelOverrides::default()
        };
        let resolved = resolve_model(
            "whisper-1",
            Some(&catalog_with_speech(Some(Transcribe))),
            Some(&discovered_with_speech(Some(Transcribe))),
            &override_role,
            ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(Synthesize));
        assert_eq!(
            resolved
                .field_sources
                .speech
                .as_ref()
                .map(|speech| (speech.role, speech.source.as_str())),
            Some((Some(Synthesize), "custom"))
        );
        assert!(!resolved.tools);

        let resolved = resolve_model(
            "whisper-1",
            Some(&catalog_with_speech(Some(Synthesize))),
            Some(&discovered_with_speech(Some(Transcribe))),
            &ModelOverrides::default(),
            ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(Synthesize));
        assert_eq!(
            resolved
                .field_sources
                .speech
                .as_ref()
                .map(|speech| (speech.role, speech.source.as_str())),
            Some((Some(Synthesize), "catalog"))
        );

        let resolved = resolve_model(
            "custom-voice",
            Some(&catalog_with_speech(None)),
            Some(&discovered_with_speech(Some(Synthesize))),
            &ModelOverrides::default(),
            ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(Synthesize));
        assert_eq!(
            resolved
                .field_sources
                .speech
                .as_ref()
                .map(|speech| (speech.role, speech.source.as_str())),
            Some((Some(Synthesize), "discovered"))
        );

        let resolved = resolve_model(
            "whisper-1",
            None,
            None,
            &ModelOverrides::default(),
            ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(Transcribe));
        assert_eq!(
            resolved
                .field_sources
                .speech
                .as_ref()
                .map(|speech| (speech.role, speech.source.as_str())),
            Some((Some(Transcribe), "name"))
        );
    }

    #[test]
    fn speech_roles_are_protocol_gated_and_conflicting_tools_are_refused() {
        let overrides = ModelOverrides {
            speech: Some(neha::model::SpeechRole::Transcribe),
            ..ModelOverrides::default()
        };
        let error = resolve_model(
            "custom-voice",
            None,
            None,
            &overrides,
            ProviderProtocol::AnthropicMessages,
        )
        .expect_err("explicit speech on a non-speech protocol is refused");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);

        let name_only = resolve_model(
            "whisper-1",
            None,
            None,
            &ModelOverrides::default(),
            ProviderProtocol::AnthropicMessages,
        )
        .unwrap();
        assert_eq!(
            name_only.speech, None,
            "a name-derived role is gated by the protocol"
        );
        assert!(name_only.tools);

        let conflict = ModelOverrides {
            speech: Some(neha::model::SpeechRole::Synthesize),
            tools: Some(true),
            ..ModelOverrides::default()
        };
        let error = resolve_model(
            "custom-voice",
            None,
            None,
            &conflict,
            ProviderProtocol::ChatCompletions,
        )
        .expect_err("a speech Model cannot also state tools=true");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }

    #[test]
    fn derived_speech_clears_a_stale_tools_override() {
        let stale = ModelOverrides {
            tools: Some(true),
            ..ModelOverrides::default()
        };
        let resolved = resolve_model(
            "whisper-1",
            None,
            None,
            &stale,
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(neha::model::SpeechRole::Transcribe));
        assert!(!resolved.tools);
        assert_eq!(resolved.overrides.tools, None);
        assert_eq!(resolved.field_sources.tools, "fallback");

        let resolved = resolve_model(
            "custom-voice",
            Some(&catalog_with_speech(Some(
                neha::model::SpeechRole::Synthesize,
            ))),
            None,
            &stale,
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(resolved.speech, Some(neha::model::SpeechRole::Synthesize));
        assert!(!resolved.tools);
        assert_eq!(
            resolved.overrides.tools, None,
            "a derived catalog speech Model also drops the stale override"
        );

        let explicit = ModelOverrides {
            speech: Some(neha::model::SpeechRole::Transcribe),
            tools: Some(true),
            ..ModelOverrides::default()
        };
        let error = resolve_model(
            "custom-voice",
            None,
            None,
            &explicit,
            ProviderProtocol::ChatCompletions,
        )
        .expect_err("an explicit speech role with tools=true is still refused");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
    }

    #[test]
    fn explicit_discovered_speech_is_kept_only_on_a_speech_protocol() {
        let discovered = vec![
            DiscoveredModel {
                name: "gpt-4o".to_owned(),
                display_name: None,
                context_limit: None,
                max_output: None,
                speech: None,
            },
            DiscoveredModel {
                name: "audio-typed".to_owned(),
                display_name: None,
                context_limit: None,
                max_output: None,
                speech: Some(neha::model::SpeechRole::Synthesize),
            },
        ];
        let kept: Vec<String> = filter_discovered_chat_models(
            discovered.clone(),
            None,
            None,
            ProviderProtocol::ChatCompletions,
        )
        .into_iter()
        .map(|model| model.name)
        .collect();
        assert_eq!(kept, ["gpt-4o", "audio-typed"]);
        let gated: Vec<String> = filter_discovered_chat_models(
            discovered,
            None,
            None,
            ProviderProtocol::AnthropicMessages,
        )
        .into_iter()
        .map(|model| model.name)
        .collect();
        assert_eq!(
            gated,
            ["gpt-4o"],
            "typed speech is not kept on a protocol without speech endpoints"
        );
        let only_typed = vec![DiscoveredModel {
            name: "audio-typed".to_owned(),
            display_name: None,
            context_limit: None,
            max_output: None,
            speech: Some(neha::model::SpeechRole::Synthesize),
        }];
        assert!(
            filter_discovered_chat_models(
                only_typed,
                None,
                None,
                ProviderProtocol::AnthropicMessages
            )
            .is_empty(),
            "even the all-filtered fallback does not resurrect gated speech"
        );
    }

    #[test]
    fn speech_only_default_is_none_but_an_explicit_speech_default_is_refused() {
        let speech = resolve_model(
            "custom-voice",
            None,
            None,
            &ModelOverrides {
                speech: Some(neha::model::SpeechRole::Transcribe),
                ..ModelOverrides::default()
            },
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(
            resolve_default_model(std::slice::from_ref(&speech), None, None).unwrap(),
            None
        );
        let error = resolve_default_model(&[speech], Some("custom-voice".to_owned()), None)
            .expect_err("a speech Model cannot be named the default");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);

        let chat = resolve_model(
            "custom-chat",
            None,
            None,
            &ModelOverrides::default(),
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(
            resolve_default_model(std::slice::from_ref(&chat), None, None).unwrap(),
            Some("custom-chat".to_owned())
        );
    }

    #[test]
    fn realtime_models_are_voice_only_and_never_the_default() {
        let realtime = resolve_model(
            "gpt-realtime",
            None,
            None,
            &ModelOverrides {
                speech: Some(neha::model::SpeechRole::Synthesize),
                tools: Some(true),
                ..ModelOverrides::default()
            },
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(
            realtime.realtime,
            Some(neha::model::RealtimeDialogKind::OpenAiRealtime)
        );
        assert_eq!(realtime.speech, None, "realtime is not STT/TTS");
        assert!(!realtime.tools, "realtime cannot call chat tools");
        assert_eq!(realtime.overrides.speech, None);
        assert_eq!(realtime.overrides.tools, None);

        let gated = resolve_model(
            "gpt-realtime",
            None,
            None,
            &ModelOverrides::default(),
            ProviderProtocol::AnthropicMessages,
        )
        .unwrap();
        assert_eq!(
            gated.realtime, None,
            "a protocol with no speech endpoints carries no realtime kind"
        );

        let chat = resolve_model(
            "custom-chat",
            None,
            None,
            &ModelOverrides::default(),
            ProviderProtocol::ChatCompletions,
        )
        .unwrap();
        assert_eq!(
            resolve_default_model(&[chat.clone(), realtime.clone()], None, None).unwrap(),
            Some("custom-chat".to_owned()),
            "a mixed Provider chooses its chat Model"
        );
        assert_eq!(
            resolve_default_model(std::slice::from_ref(&realtime), None, None).unwrap(),
            None,
            "a realtime-only Provider connects without a default"
        );
        let error = resolve_default_model(
            std::slice::from_ref(&realtime),
            Some("gpt-realtime".to_owned()),
            None,
        )
        .expect_err("a realtime Model cannot be named the default");
        assert_eq!(error.code(), neha::error::ErrorCode::InvalidArgument);
        assert!(error.message().contains("realtime"), "{error:?}");

        let discovered = vec![DiscoveredModel {
            name: "gpt-realtime".to_owned(),
            display_name: None,
            context_limit: None,
            max_output: None,
            speech: None,
        }];
        let kept: Vec<String> = filter_discovered_chat_models(
            discovered.clone(),
            None,
            None,
            ProviderProtocol::ChatCompletions,
        )
        .into_iter()
        .map(|model| model.name)
        .collect();
        assert_eq!(kept, ["gpt-realtime"]);
        assert!(
            filter_discovered_chat_models(
                discovered,
                None,
                None,
                ProviderProtocol::AnthropicMessages
            )
            .is_empty(),
            "a non-speech protocol drops the realtime Model"
        );
    }

    #[test]
    fn normalized_model_ids_fold_dots_dashes_and_dates() {
        assert_eq!(
            normalized_model_id("DeepSeek-V4.1_Flash"),
            "deepseek-v4-1-flash"
        );
        assert_eq!(
            base_model_id("deepseek-v4.1-flash-1017"),
            "deepseek-v4-1-flash"
        );
        assert_eq!(
            base_model_id("deepseek-v4-1-flash-261017"),
            "deepseek-v4-1-flash"
        );
        assert_eq!(base_model_id("gpt-4o-2024-05-13"), "gpt-4o");
        assert_eq!(base_model_id("deepseek-v4.1-flash"), "deepseek-v4-1-flash");
    }

    #[test]
    fn strict_majority_requires_more_than_half() {
        assert_eq!(strict_majority([true, true, false]), Some(true));
        assert_eq!(strict_majority([true, false]), None);
        assert_eq!(strict_majority([true]), Some(true));
        assert_eq!(strict_majority([false, false, true]), Some(false));
        let empty: [bool; 0] = [];
        assert_eq!(strict_majority(empty), None);
    }

    #[tokio::test]
    async fn the_metadata_reference_finds_deepseek_v4_1_flash_across_the_catalog() {
        let directory = tempfile::tempdir().unwrap();
        let store = CatalogStore::open(
            directory.path(),
            &CatalogConfig::default(),
            SecurityPolicy::default(),
        )
        .with_full_seed_for_test();
        let catalog = store.catalog().await.unwrap();

        let exact = lookup_catalog_model(
            Some(&catalog),
            Some("deepseek"),
            "deepseek-v4-flash",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the exact deepseek Model");
        assert!(exact.exact);
        assert!(exact.reads_images);

        let fallback = lookup_catalog_model(
            Some(&catalog),
            Some("deepseek"),
            "deepseek-v4.1-flash",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the cross-vendor metadata reference");
        assert!(!fallback.exact);
        assert!(fallback.reads_images, "the fallback keeps the vision flag");
        assert!(fallback.tools);
        assert_eq!(fallback.vendor, "deepseek");
        assert_eq!(fallback.model, "deepseek-v4.1-flash");
        assert_eq!(fallback.context_limit, Some(1_000_000));
        assert_eq!(fallback.max_output, Some(384_000));

        let dated = lookup_catalog_model(
            Some(&catalog),
            Some("deepseek"),
            "deepseek-v4-flash-1017",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the dated variant of the vendor's own Model");
        assert!(!dated.exact);
        assert!(dated.reads_images);

        assert!(
            lookup_catalog_model(
                Some(&catalog),
                Some("deepseek"),
                "no-such-model-xyz",
                ProviderProtocol::ChatCompletions,
            )
            .is_none()
        );
    }

    #[test]
    fn a_cross_vendor_metadata_fallback_borrows_only_capabilities_and_limits() {
        let catalog: super::Catalog = serde_json::from_value(serde_json::json!({
            "providers": {
                "deepseek": {
                    "id": "deepseek",
                    "name": "DeepSeek",
                    "npm": "@ai-sdk/openai-compatible",
                    "api": null,
                    "env": [],
                    "doc": null,
                    "models": {
                        "deepseek-v5-1": {
                            "id": "deepseek-v5-1",
                            "name": "DeepSeek V5.1",
                            "reasoning": true,
                            "tool_call": true,
                            "reads_images": true,
                            "context_limit": 128000,
                            "context_limit_stated": true,
                            "max_output": 16384,
                            "max_output_stated": true,
                            "reasoning_options": [],
                            "release_date": "2026-01-02",
                            "status": "beta",
                            "pricing": {"input": 150000, "output": 600000}
                        }
                    }
                },
                "reseller": {
                    "id": "reseller",
                    "name": "Reseller",
                    "npm": "@ai-sdk/openai-compatible",
                    "api": null,
                    "env": [],
                    "doc": null,
                    "models": {
                        "deepseek-v4.1-flash": {
                            "id": "deepseek-v4.1-flash",
                            "name": "DeepSeek V4.1 Flash",
                            "reasoning": true,
                            "tool_call": true,
                            "reads_images": true,
                            "context_limit": 1000000,
                            "context_limit_stated": true,
                            "max_output": 384000,
                            "max_output_stated": true,
                            "reasoning_options": [],
                            "release_date": "2026-09-10",
                            "status": "deprecated",
                            "pricing": {"input": 200000, "output": 800000}
                        }
                    }
                }
            }
        }))
        .expect("the synthetic catalog deserializes");

        let local = lookup_catalog_model(
            Some(&catalog),
            Some("deepseek"),
            "deepseek-v5.1",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the same-vendor normalized fallback");
        assert!(!local.exact);
        assert_eq!(local.status.as_deref(), Some("beta"));
        assert_eq!(local.release_date.as_deref(), Some("2026-01-02"));
        assert_eq!(
            local
                .pricing
                .as_ref()
                .map(|pricing| (pricing.input, pricing.output)),
            Some((150_000, 600_000))
        );

        let cross = lookup_catalog_model(
            Some(&catalog),
            Some("deepseek"),
            "deepseek-v4.1-flash",
            ProviderProtocol::ChatCompletions,
        )
        .expect("the cross-vendor fallback");
        assert!(!cross.exact);
        assert!(cross.reads_images);
        assert!(cross.tools);
        assert_eq!(cross.context_limit, Some(1_000_000));
        assert_eq!(cross.max_output, Some(384_000));
        assert_eq!(cross.status, None, "a reseller's status is not borrowed");
        assert_eq!(
            cross.release_date, None,
            "a reseller's release date is not borrowed"
        );
        assert_eq!(cross.pricing, None, "a reseller's pricing is not borrowed");
    }

    fn model(name: &str, release_date: Option<&str>) -> ResolvedModel {
        ResolvedModel {
            name: name.to_owned(),
            context_limit: FALLBACK_CONTEXT_LIMIT,
            max_output: FALLBACK_MAX_OUTPUT,
            reads_images: false,
            tools: true,
            thinking: None,
            speech: None,
            realtime: None,
            display_name: None,
            status: None,
            release_date: release_date.map(str::to_owned),
            metadata_unavailable: false,
            field_sources: ModelFieldSources::default(),
            pricing: None,
            source: ModelSource::Discovered,
            overrides: ModelOverrides::default(),
        }
    }

    #[test]
    fn choose_default_avoids_vertical_and_cobranded_models() {
        let volcengine = vec![
            model("kimi-k3-1-pro-261024", Some("2026-10-23")),
            model("deepseek-v4-1-flash-261017", Some("2026-10-17")),
            model("deepseek-v4-pro-ga-260813", Some("2026-08-13")),
            model("doubao-seed-2-1-lite-260915", Some("2026-09-15")),
            model("doubao-seed-2-1-pro-260915", Some("2026-06-23")),
        ];
        assert_eq!(
            choose_default(&volcengine, Some("volcengine")).unwrap(),
            "doubao-seed-2-1-pro-260915",
            "Volcengine quick connect keeps Seed ahead of the hosted Kimi co-brand"
        );

        let zhipuai = vec![
            model("glm-5.3-flashx-legal", Some("2026-11-02")),
            model("glm-5.3-flashx", Some("2026-09-18")),
            model("glm-5.3", Some("2026-08-14")),
        ];
        assert_eq!(
            choose_default(&zhipuai, Some("zhipuai")).unwrap(),
            "glm-5.3",
            "Zhipu AI quick connect keeps the GLM main line, not the legal variant"
        );

        let openai = vec![
            model("gpt-6.2-sol-healthcare", Some("2026-11-24")),
            model("gpt-6.2-sol", Some("2026-11-17")),
        ];
        assert_eq!(
            choose_default(&openai, Some("openai")).unwrap(),
            "gpt-6.2-sol",
            "OpenAI quick connect keeps the general model, not healthcare"
        );

        let unknown = vec![
            model("acme-flash", Some("2026-11-01")),
            model("acme-legal", Some("2026-10-15")),
            model("acme-pro", Some("2026-10-01")),
        ];
        assert_eq!(
            choose_default(&unknown, None).unwrap(),
            "acme-pro",
            "an unknown endpoint still prefers its main line and avoids vertical models"
        );
    }
}
