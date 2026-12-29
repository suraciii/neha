//! The catalog reads and the connection probes: what a Provider would
//! serve before its Models are recorded.

use super::*;
use neha_space_api::responses::{
    PreviewModel, ProviderPreviewResult, ProviderTestResult, ProviderTestStatus,
};

/// Shows what a catalog vendor would write, without writing.
pub(in crate::commands) async fn catalog_show(
    context: &ProvidersEnv<'_>,
    vendor: String,
    protocol: Option<ProviderProtocol>,
) -> Result<Outcome, ApiError> {
    let catalog = context
        .plugins
        .catalog
        .catalog()
        .await
        .map_err(catalog_error)?;
    let provider = catalog.provider(&vendor).ok_or_else(|| {
        ApiError::invalid_argument(format!("the catalog has no vendor {vendor:?}"))
    })?;
    let protocol = protocol.or_else(|| provider.protocol()).ok_or_else(|| {
        ApiError::invalid_argument(format!(
            "the catalog vendor {vendor:?} speaks no protocol Neha implements"
        ))
    })?;
    let models = provider
        .models
        .values()
        .map(|model| {
            resolve_model(
                &model.id,
                Some(&CatalogLookup::exact(&vendor, model, protocol)),
                None,
                &ModelOverrides::default(),
                protocol,
            )
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Outcome::read(neha_space_api::responses::CatalogPreview {
        vendor,
        protocol,
        base_url: provider.base_url(),
        models: models.iter().map(preview_model).collect(),
        default_model: provider.default_model_name(),
    })
}

/// Searches deduplicated catalog Model specs for filling in custom Models.
pub(in crate::commands) async fn catalog_search(
    context: &ProvidersEnv<'_>,
    query: String,
    protocol: ProviderProtocol,
    limit: Option<u32>,
) -> Result<Outcome, ApiError> {
    const MAX_QUERY_BYTES: usize = 256;
    const DEFAULT_LIMIT: usize = 20;
    const MAX_LIMIT: usize = 50;
    if query.len() > MAX_QUERY_BYTES || query.contains('\0') {
        return Err(ApiError::invalid_argument(
            "catalog search query must be at most 256 bytes without null characters",
        ));
    }
    let limit = limit
        .map(|value| usize::try_from(value).unwrap_or(MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT);
    let catalog = context
        .plugins
        .catalog
        .catalog()
        .await
        .map_err(catalog_error)?;
    let hits: Vec<neha_space_api::responses::CatalogModelMatch> = catalog
        .search_models(&query, protocol, limit)
        .into_iter()
        .map(|hit| neha_space_api::responses::CatalogModelMatch {
            id: hit.id,
            display_name: hit.display_name,
            vendor: hit.vendor,
            context_limit: hit.context_limit,
            max_output: hit.max_output,
            reads_images: hit.reads_images,
            tools: hit.tools,
            thinking: hit.thinking,
        })
        .collect();
    Outcome::read(hits)
}

/// Resolves a catalog vendor or custom connection without writing it.
pub(in crate::commands) async fn provider_preview(
    context: &ProvidersEnv<'_>,
    preview: ProviderPreview,
) -> Result<Outcome, ApiError> {
    if preview.discover && !preview.models.is_empty() {
        return Err(ApiError::invalid_argument(
            "a preview either names its Models or discovers them, not both",
        ));
    }
    let plan = if let Some(vendor) = preview.vendor {
        if !preview.models.is_empty() {
            return Err(ApiError::invalid_argument(
                "a catalog vendor preview cannot mix manual Models with a vendor preset",
            ));
        }
        if preview.metadata_vendor.is_some() {
            return Err(ApiError::invalid_argument(
                "a catalog vendor is already the metadata source",
            ));
        }
        let base_url = Some(preview.base_url).filter(|url| !url.trim().is_empty());
        vendor_plan(
            context,
            VendorPlan {
                vendor,
                base_url,
                protocol: preview.protocol,
                api_key: preview.api_key.unwrap_or_default(),
                discover: preview.discover,
                enabled_models: Vec::new(),
                default_model: None,
                preview: true,
            },
        )
        .await?
    } else {
        let protocol = preview.protocol.ok_or_else(|| {
            ApiError::invalid_argument("a custom Provider preview requires a protocol")
        })?;
        custom_plan(
            context,
            Id::new(),
            CustomPlan {
                protocol,
                base_url: preview.base_url,
                api_key: preview.api_key.unwrap_or_default(),
                metadata_vendor: preview.metadata_vendor,
                declarations: preview.models,
                discover: preview.discover,
                selected_models: Vec::new(),
                enabled_models: Vec::new(),
                default_model: None,
                preview: true,
            },
        )
        .await?
    };
    Outcome::read(ProviderPreviewResult {
        vendor: plan.vendor,
        protocol: plan.protocol,
        base_url: plan.base_url,
        metadata_vendor: plan.metadata_vendor,
        discovery_mode: plan.discovery_mode,
        models: plan.models.iter().map(preview_model).collect(),
        default_model: plan.default_model,
        suggested_base_url: plan.suggested_base_url,
    })
}

/// Probes one saved Provider or one unsaved draft without writing anything.
///
/// The probe reuses the discovery client, so it holds the same egress policy,
/// no-redirect rule, and 10-second budget per request. An OpenAI 404 on a base without
/// `/v1` tries the `/v1` sibling once and reports the address to adopt.
pub(in crate::commands) async fn provider_test(
    context: &ProvidersEnv<'_>,
    account: &Account,
    arguments: ProviderTest,
) -> Result<Outcome, ApiError> {
    let (base_url, protocol, api_key, model) = if let Some(provider) = arguments.provider {
        let (saved_base_url, saved_protocol) = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let view = state
                .providers
                .get(&provider)
                .cloned()
                .ok_or_else(|| ApiError::not_found("no such Provider"))?;
            if view.scope == ProviderScope::Deployment {
                return Err(ApiError::invalid_argument(
                    "a Deployment-hosted Provider has no key in this Space to test",
                ));
            }
            require_provider_write_access(&state, &view, account, "tests a Provider", false)?;
            let protocol = provider_protocol(&view)?;
            (view.base_url, protocol)
        };
        let sealed_key = context
            .secrets
            .provider_keys
            .provider_key(provider)
            .await
            .map_err(|_| ApiError::internal("the Provider key is missing"))?;
        // A saved Provider's form may test a new address, protocol, or key
        // before saving it. An absent field keeps the saved value, and a blank
        // key reuses the sealed one so a probe never sends an empty
        // credential.
        let base_url = arguments
            .base_url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
            .unwrap_or(saved_base_url);
        let protocol = arguments.protocol.unwrap_or(saved_protocol);
        let api_key = match arguments.api_key {
            key if key.trim().is_empty() => sealed_key,
            key => key,
        };
        (base_url, protocol, api_key, arguments.model)
    } else {
        let allow_personal = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .allow_personal_providers();
        if !account.is_admin && !allow_personal {
            return Err(ApiError::forbidden("only the Admin tests a Provider draft"));
        }
        let (vendor_base, vendor_protocol) = if let Some(vendor) = &arguments.vendor {
            let catalog = context
                .plugins
                .catalog
                .catalog()
                .await
                .map_err(catalog_error)?;
            let entry = catalog.provider(vendor).ok_or_else(|| {
                ApiError::invalid_argument(format!("the catalog has no vendor {vendor:?}"))
            })?;
            (entry.base_url(), entry.protocol())
        } else {
            (None, None)
        };
        let base_url = arguments
            .base_url
            .map(|url| url.trim().to_owned())
            .filter(|url| !url.is_empty())
            .or(vendor_base)
            .ok_or_else(|| ApiError::invalid_argument("testing a draft needs a base URL"))?;
        let protocol = arguments
            .protocol
            .or(vendor_protocol)
            .unwrap_or(ProviderProtocol::ChatCompletions);
        (base_url, protocol, arguments.api_key, arguments.model)
    };
    checked_provider_base_url(&base_url)?;

    let started = Instant::now();
    let first = discover_models_with_timeout(
        &base_url,
        &api_key,
        protocol,
        context.core.config.policy.security.clone(),
        std::time::Duration::from_secs(10),
    )
    .await;
    let mut outcome = probe_outcome(first, model.as_deref());
    // A 404 on an OpenAI-compatible base without `/v1` usually means the
    // address is a level too high. Ask the `/v1` sibling once, using the same
    // policy and credential, and report what it found.
    if outcome.http_status == Some(404)
        && matches!(
            protocol,
            ProviderProtocol::ChatCompletions | ProviderProtocol::OpenAiResponses
        )
    {
        // An OpenAI base without `/v1` usually lacks one path level. Ask the
        // sibling once and report the address to adopt. A base that already
        // ends in `/v1`, or one whose sibling also answers 404, simply has no
        // readable listing: that is a connected endpoint, not a dead one.
        match suggested_v1_base(&base_url) {
            Some(suggested) => {
                let retry = discover_models_with_timeout(
                    &suggested,
                    &api_key,
                    protocol,
                    context.core.config.policy.security.clone(),
                    std::time::Duration::from_secs(10),
                )
                .await;
                match retry {
                    Ok(models) => {
                        outcome = ProbeOutcome {
                            ok: false,
                            status: ProviderTestStatus::MissingV1,
                            http_status: Some(404),
                            model_count: Some(models.len()),
                            models: probe_model_names(&models),
                            model_found: model_found(&models, model.as_deref()),
                            suggested_base_url: Some(suggested),
                            message: Some(
                                "the endpoint lists its Models under /v1; adopt the suggested base URL"
                                    .to_owned(),
                            ),
                        };
                    }
                    Err(DiscoveryError::HttpStatus(code @ (401 | 403))) => {
                        outcome = ProbeOutcome {
                            ok: false,
                            status: ProviderTestStatus::MissingV1,
                            http_status: Some(code),
                            model_count: None,
                            models: Vec::new(),
                            model_found: None,
                            suggested_base_url: Some(suggested),
                            message: Some(
                                "the endpoint answers under /v1; adopt the suggested base URL"
                                    .to_owned(),
                            ),
                        };
                    }
                    Err(_) => outcome = unsupported_probe(Some(404)),
                }
            }
            None => outcome = unsupported_probe(Some(404)),
        }
    }
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Outcome::read(ProviderTestResult {
        ok: outcome.ok,
        status: outcome.status,
        http_status: outcome.http_status,
        latency_ms,
        model_count: outcome.model_count,
        models: (!outcome.models.is_empty()).then_some(outcome.models),
        model_found: outcome.model_found,
        suggested_base_url: outcome.suggested_base_url,
        message: outcome.message,
    })
}

/// The structured answer one listing probe produced.
struct ProbeOutcome {
    ok: bool,
    status: ProviderTestStatus,
    http_status: Option<u16>,
    model_count: Option<usize>,
    models: Vec<String>,
    model_found: Option<bool>,
    suggested_base_url: Option<String>,
    message: Option<String>,
}

/// Names a probe may hand back for the Add Model picker. The cap keeps the
/// command frame bounded when an endpoint lists thousands of Models.
fn probe_model_names(models: &[DiscoveredModel]) -> Vec<String> {
    let mut names = Vec::new();
    let mut bytes = 0usize;
    for model in models {
        bytes = bytes.saturating_add(model.name.len());
        if names.len() >= 500 || bytes > 64 * 1024 {
            break;
        }
        names.push(model.name.clone());
    }
    names
}

/// A reachable endpoint without a readable Model listing.
fn unsupported_probe(http_status: Option<u16>) -> ProbeOutcome {
    ProbeOutcome {
        // The endpoint answered: it just does not publish a readable Model
        // list. That is not a failed connection, and a manual Model still
        // connects.
        ok: true,
        status: ProviderTestStatus::UnsupportedListing,
        http_status,
        model_count: None,
        models: Vec::new(),
        model_found: None,
        suggested_base_url: None,
        message: Some(
            "the endpoint answered, but its /models listing is not readable; connect it manually"
                .to_owned(),
        ),
    }
}

/// Classifies one discovery answer into the probe vocabulary.
fn probe_outcome(
    result: Result<Vec<DiscoveredModel>, DiscoveryError>,
    model: Option<&str>,
) -> ProbeOutcome {
    let status = |status: ProviderTestStatus, http_status: Option<u16>, message: Option<&str>| {
        ProbeOutcome {
            ok: false,
            status,
            http_status,
            model_count: None,
            models: Vec::new(),
            model_found: None,
            suggested_base_url: None,
            message: message.map(str::to_owned),
        }
    };
    match result {
        Ok(models) => ProbeOutcome {
            ok: true,
            status: ProviderTestStatus::Ok,
            http_status: None,
            model_count: Some(models.len()),
            models: probe_model_names(&models),
            model_found: model_found(&models, model),
            suggested_base_url: None,
            message: None,
        },
        Err(DiscoveryError::HttpStatus(code @ (401 | 403))) => status(
            ProviderTestStatus::AuthFailed,
            Some(code),
            Some("the API key was rejected; check it and try again"),
        ),
        Err(DiscoveryError::HttpStatus(404)) => status(
            ProviderTestStatus::NotFound,
            Some(404),
            Some("the endpoint answered 404 for its Model list; check the base URL"),
        ),
        Err(DiscoveryError::HttpStatus(code)) if code >= 500 => status(
            ProviderTestStatus::ServerError,
            Some(code),
            Some("the Provider failed; retry later or check its status"),
        ),
        Err(DiscoveryError::HttpStatus(code)) => status(
            ProviderTestStatus::NotFound,
            Some(code),
            Some("the Provider refused the Model list"),
        ),
        Err(DiscoveryError::Transport | DiscoveryError::AddressNotAllowed) => status(
            ProviderTestStatus::Unreachable,
            None,
            Some("the endpoint could not be reached; check the address, network, or proxy"),
        ),
        Err(DiscoveryError::InvalidBaseUrl) => status(
            ProviderTestStatus::Unreachable,
            None,
            Some("the Provider base URL is not a valid HTTP(S) address"),
        ),
        Err(
            DiscoveryError::InvalidJson
            | DiscoveryError::InvalidListing
            | DiscoveryError::ResponseTooLarge,
        ) => unsupported_probe(None),
    }
}

fn model_found(models: &[DiscoveredModel], model: Option<&str>) -> Option<bool> {
    let model = model?.trim();
    if model.is_empty() {
        return None;
    }
    Some(models.iter().any(|entry| entry.name == model))
}

fn preview_model(model: &ResolvedModel) -> PreviewModel {
    PreviewModel {
        name: model.name.clone(),
        context_limit: model.context_limit,
        max_output: model.max_output,
        reads_images: model.reads_images,
        thinks: model.thinks(),
        tools: model.tools,
        speech: model.speech,
        realtime: model.realtime,
        thinking: model.thinking.clone(),
        thinking_levels: legacy_thinking_levels(model.thinking.as_ref()),
        source: Some(model.source.clone()),
        metadata_unavailable: Some(model.metadata_unavailable),
        field_sources: Some(model.field_sources.clone()),
        overrides: (!model.overrides.is_empty()).then(|| model.overrides.clone()),
        display_name: model.display_name.clone(),
        status: model.status.clone(),
        release_date: model.release_date.clone(),
        pricing: model.pricing.clone(),
    }
}
