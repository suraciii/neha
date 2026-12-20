//! The catalog-first Provider and Model commands.
//!
//! Every Model value is resolved when it is written: an explicit override wins,
//! then the catalog entry a connection names, then the endpoint's discovery
//! answer, then a conservative default. The record keeps the resolved values
//! and the sparse choices that produced them, so a Run never reads the catalog
//! and a refresh can re-apply the choices to a newer catalog.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use neha::id::Id;
use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    MAX_FRAME_BYTES, ModelDeclaration, ModelFieldSources, ModelOverrideField, ModelOverrides,
    ModelSet, ModelSetEnabled, ModelSource, ModelSpec, ProviderAdd, ProviderConnect,
    ProviderDiscoveryMode, ProviderPreview, ProviderProtocol, ProviderTest, Thinking,
    ThinkingLevel, ThinkingOverride,
};
use neha::usage::{ModelPricing, ProviderScope};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::identity::Account;
use neha_model_client::catalog::{
    Catalog, CatalogModel, DefaultModelCandidate, compare_default_models,
};
use neha_model_client::{
    DiscoveredModel, DiscoveryError, discover_models, discover_models_with_timeout,
    is_likely_chat_model, is_unsupported_listing, suggested_v1_base,
};
use neha_record::state::{ModelView, ProviderView, legacy_thinking_levels};
use neha_record_sql::store::{AppendRequest, QuotaPolicyWrite};

use super::providers::{
    catalog_error, check_provider_replay_access, checked_provider_base_url, checked_provider_name,
    checked_thinking, effective_space_default_model_id, require_provider_write_access,
    try_load_deployment_catalog, with_primary_bot_offer,
};
use super::{
    CommandContext, Outcome, alternate_provider_add_fingerprint, append, append_request, existing,
    existing_compatible, existing_outcome, json_error, recorded_outcome, store_error,
};
use neha_bot::run::provider_protocol;

/// The context window a Model gets when no source names one.
const FALLBACK_CONTEXT_LIMIT: u32 = 128_000;
/// The reply limit a Model gets when no source names one.
const FALLBACK_MAX_OUTPUT: u32 = 8_192;

/// One Model with every inherited and stated field resolved.
#[derive(Clone, Debug, PartialEq)]
struct ResolvedModel {
    name: String,
    context_limit: u32,
    max_output: u32,
    reads_images: bool,
    tools: bool,
    thinking: Option<Thinking>,
    display_name: Option<String>,
    status: Option<String>,
    release_date: Option<String>,
    metadata_unavailable: bool,
    field_sources: ModelFieldSources,
    pricing: Option<ModelPricing>,
    source: ModelSource,
    overrides: ModelOverrides,
}

impl ResolvedModel {
    fn thinks(&self) -> bool {
        self.thinking.as_ref().is_some_and(Thinking::is_thinking)
    }
}

/// The catalog metadata one Model resolution reads.
///
/// An exact entry keeps its vendor and values. A conservative fallback (a
/// normalized id in the preferred vendor or another vendor's entry for the
/// same normalized Model id) carries only values the matching entries agree
/// on, so a conflicting catalog never invents capability or limits. A
/// cross-vendor fallback borrows only the Model's capabilities and context or
/// output limits; another vendor's status, release date, and pricing stay
/// unset because they describe that vendor's listing, not the Model.
#[derive(Clone, Debug)]
struct CatalogMetadata {
    vendor: String,
    model: String,
    display_name: Option<String>,
    /// Only stated limits are Some; `None` lets discovery or the conservative
    /// fallback supply the value.
    context_limit: Option<u32>,
    max_output: Option<u32>,
    reads_images: bool,
    tools: bool,
    thinking: Option<Thinking>,
    status: Option<String>,
    release_date: Option<String>,
    pricing: Option<ModelPricing>,
    /// Whether the preferred vendor names this exact id.
    exact: bool,
}

impl CatalogMetadata {
    fn exact(vendor: &str, model: &CatalogModel, protocol: ProviderProtocol) -> Self {
        Self {
            vendor: vendor.to_owned(),
            model: model.id.clone(),
            display_name: Some(model.name.clone()),
            context_limit: model.context_limit_stated.then_some(model.context_limit),
            max_output: model.max_output_stated.then_some(model.max_output),
            reads_images: model.reads_images,
            tools: model.tool_call,
            thinking: model.thinking_for(protocol),
            status: model.status.clone(),
            release_date: model.release_date.clone(),
            pricing: model.pricing.clone(),
            exact: true,
        }
    }

    fn fallback(
        vendor: &str,
        name: &str,
        candidates: &[&CatalogModel],
        protocol: ProviderProtocol,
        cross_vendor: bool,
    ) -> Option<Self> {
        if candidates.is_empty() {
            return None;
        }
        // Capability flags decide what the Model can do, so a tie or a weak
        // plurality refuses the fallback entirely instead of guessing.
        let reads_images = strict_majority(candidates.iter().map(|model| model.reads_images))?;
        let tools = strict_majority(candidates.iter().map(|model| model.tool_call))?;
        let context_limit = strict_majority(
            candidates
                .iter()
                .filter(|model| model.context_limit_stated)
                .map(|model| model.context_limit),
        );
        let max_output = strict_majority(
            candidates
                .iter()
                .filter(|model| model.max_output_stated)
                .map(|model| model.max_output),
        );
        let thinking =
            unanimous(candidates.iter().map(|model| model.thinking_for(protocol))).flatten();
        let (status, release_date, pricing) = if cross_vendor {
            (None, None, None)
        } else {
            (
                unanimous(candidates.iter().map(|model| model.status.clone())).flatten(),
                unanimous(candidates.iter().map(|model| model.release_date.clone())).flatten(),
                unanimous(candidates.iter().map(|model| model.pricing.clone())).flatten(),
            )
        };
        Some(Self {
            vendor: vendor.to_owned(),
            model: name.to_owned(),
            display_name: None,
            context_limit,
            max_output,
            reads_images,
            tools,
            thinking,
            status,
            release_date,
            pricing,
            exact: false,
        })
    }
}

/// Returns the value a strict majority of the inputs agree on.
fn strict_majority<T: Eq + Clone>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut counts: Vec<(T, usize)> = Vec::new();
    let mut total = 0_usize;
    for value in values {
        total += 1;
        if let Some((_, count)) = counts.iter_mut().find(|(known, _)| *known == value) {
            *count += 1;
        } else {
            counts.push((value, 1));
        }
    }
    let (value, count) = counts
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .filter(|(_, count)| *count * 2 > total)?;
    debug_assert!(count > 0);
    Some(value)
}

/// Returns the one value every input carries, or `None` when any differs.
fn unanimous<T: PartialEq>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut values = values.into_iter();
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

/// Lowercases a Model id and folds dots and underscores to single dashes.
fn normalized_model_id(id: &str) -> String {
    let mut normalized = String::with_capacity(id.len());
    for character in id.trim().to_ascii_lowercase().chars() {
        let mapped = match character {
            '.' | '_' => '-',
            other => other,
        };
        if mapped == '-' {
            if !normalized.is_empty() && !normalized.ends_with('-') {
                normalized.push('-');
            }
        } else {
            normalized.push(mapped);
        }
    }
    while normalized.ends_with('-') {
        normalized.pop();
    }
    normalized
}

/// Removes a trailing date suffix from a normalized Model id.
///
/// Catalog ids carry release dates as `-MMDD`, `-YYMMDD`, `-YYYYMMDD`, or
/// `-YYYY-MM-DD`; treating the dated and undated spellings as one Model lets
/// the fallback match an endpoint's dated id to the catalog's undated entry
/// and the reverse.
fn base_model_id(id: &str) -> String {
    let normalized = normalized_model_id(id);
    let tokens: Vec<&str> = normalized.split('-').collect();
    let digits = |token: &str| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit());
    let year = |token: &str| {
        digits(token)
            && token.len() == 4
            && (token.starts_with("19") || token.starts_with("20") || token.starts_with("21"))
    };
    let month = |token: &str| {
        digits(token) && token.len() == 2 && (1..=12).contains(&token.parse::<u8>().unwrap_or(0))
    };
    let day = |token: &str| {
        digits(token) && token.len() == 2 && (1..=31).contains(&token.parse::<u8>().unwrap_or(0))
    };
    let month_day =
        |token: &str| digits(token) && token.len() == 4 && month(&token[..2]) && day(&token[2..]);
    let mut keep = tokens.len();
    if keep >= 4 && year(tokens[keep - 3]) && month(tokens[keep - 2]) && day(tokens[keep - 1]) {
        keep -= 3;
    } else if keep >= 2 {
        let last = tokens[keep - 1];
        let date_like = match last.len() {
            4 => year(last) || month_day(last),
            6 => digits(last),
            8 => digits(last) && year(&last[..4]),
            _ => false,
        };
        if date_like {
            keep -= 1;
        }
    }
    tokens[..keep].join("-")
}

/// Finds the catalog metadata for one Model id.
///
/// The preferred vendor's exact id wins. When only that vendor's catalog is
/// missing the id (for example `deepseek-v4.1-flash` before `deepseek` lists
/// it), a normalized spelling in the vendor is tried next, then the same
/// normalized id across the catalog, and finally the undated base id. A
/// fallback adopts only values a strict majority of matches agree on and
/// refuses capability conflicts.
fn lookup_catalog_model(
    catalog: Option<&Catalog>,
    vendor: Option<&str>,
    name: &str,
    protocol: ProviderProtocol,
) -> Option<CatalogMetadata> {
    let catalog = catalog?;
    let vendor = vendor?;
    if let Some(model) = catalog
        .provider(vendor)
        .and_then(|provider| provider.models.get(name))
    {
        return Some(CatalogMetadata::exact(vendor, model, protocol));
    }
    let wanted = normalized_model_id(name);
    let base = base_model_id(name);
    if let Some(provider) = catalog.provider(vendor) {
        let normalized: Vec<&CatalogModel> = provider
            .models
            .values()
            .filter(|model| normalized_model_id(&model.id) == wanted)
            .collect();
        if !normalized.is_empty() {
            return CatalogMetadata::fallback(vendor, name, &normalized, protocol, false);
        }
        let undated: Vec<&CatalogModel> = provider
            .models
            .values()
            .filter(|model| base_model_id(&model.id) == base)
            .collect();
        if !undated.is_empty() {
            return CatalogMetadata::fallback(vendor, name, &undated, protocol, false);
        }
    }
    let normalized: Vec<&CatalogModel> = catalog
        .providers()
        .flat_map(|provider| provider.models.values())
        .filter(|model| normalized_model_id(&model.id) == wanted)
        .collect();
    if !normalized.is_empty() {
        return CatalogMetadata::fallback(vendor, name, &normalized, protocol, true);
    }
    let undated: Vec<&CatalogModel> = catalog
        .providers()
        .flat_map(|provider| provider.models.values())
        .filter(|model| base_model_id(&model.id) == base)
        .collect();
    if !undated.is_empty() {
        return CatalogMetadata::fallback(vendor, name, &undated, protocol, true);
    }
    None
}

/// What one Provider write will record.
#[derive(Clone, Debug)]
struct ProviderPlan {
    protocol: ProviderProtocol,
    base_url: String,
    vendor: Option<String>,
    metadata_vendor: Option<String>,
    discovery_mode: ProviderDiscoveryMode,
    /// A legacy `models` list keeps the field absent, so an older reader sees
    /// the shape it published; refresh infers discovery from the absence.
    legacy_compat: bool,
    models: Vec<ResolvedModel>,
    default_model: Option<String>,
    suggested_base_url: Option<String>,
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

/// The fields a custom Provider connection declares.
#[derive(Clone, Debug)]
struct CustomPlan {
    protocol: ProviderProtocol,
    base_url: String,
    api_key: String,
    metadata_vendor: Option<String>,
    declarations: Vec<ModelDeclaration>,
    legacy_models: Vec<ModelSpec>,
    discover: bool,
    selected_models: Vec<String>,
    enabled_models: Vec<String>,
    default_model: Option<String>,
    /// Previews allow a `/v1` sibling retry and a shorter timeout.
    preview: bool,
}

/// The fields a catalog vendor connection or preview declares.
#[derive(Clone, Debug)]
struct VendorPlan {
    vendor: String,
    base_url: Option<String>,
    protocol: Option<ProviderProtocol>,
    api_key: String,
    discover: bool,
    enabled_models: Vec<String>,
    default_model: Option<String>,
    preview: bool,
}

pub(super) async fn provider_add(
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
    let alternate = alternate_provider_add_fingerprint(&arguments)?;
    if let Some(record) = existing_compatible(
        context.store,
        command_id,
        &fingerprint,
        alternate.as_deref(),
    )
    .await?
    {
        check_provider_replay_owner(&record, account, owner)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let outcome = {
        let _provider_write = context.locks.provider_writes().await;
        if let Some(record) = existing_compatible(
            context.store,
            command_id,
            &fingerprint,
            alternate.as_deref(),
        )
        .await?
        {
            check_provider_replay_owner(&record, account, owner)?;
            return existing_outcome(context.store, command_id, record).await;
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
                    legacy_models: arguments.models,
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

pub(super) async fn provider_connect(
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
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_owner(&record, account, owner)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let outcome = {
        let _provider_write = context.locks.provider_writes().await;
        if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
            check_provider_replay_owner(&record, account, owner)?;
            return existing_outcome(context.store, command_id, record).await;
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
            .state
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
    let named = !arguments.models.is_empty() || !arguments.declarations.is_empty();
    if arguments.discover && named {
        return Err(ApiError::invalid_argument(
            "a Provider either names its Models or discovers them, not both",
        ));
    }
    if !arguments.models.is_empty() && !arguments.declarations.is_empty() {
        return Err(ApiError::invalid_argument(
            "a Provider declares its Models once, not in two lists",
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

/// Resolves one Model from the four layers.
fn resolve_model(
    name: &str,
    catalog: Option<&CatalogMetadata>,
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
    let tools = overrides
        .tools
        .or_else(|| catalog.map(|metadata| metadata.tools))
        .unwrap_or(true);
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
        tools: field(overrides.tools.is_some(), catalog_capabilities),
        thinking: field(overrides.thinking.is_some(), catalog_capabilities),
        pricing: pricing_source,
    };

    Ok(ResolvedModel {
        name: name.to_owned(),
        context_limit,
        max_output,
        reads_images,
        tools,
        thinking,
        display_name,
        status,
        release_date,
        metadata_unavailable: context_fallback || output_fallback || capability_fallback,
        field_sources,
        pricing,
        source,
        overrides: overrides.clone(),
    })
}

/// Filters clear non-chat utility/media endpoints from a live `/models`
/// response without dropping any Model the catalog knows can call tools.
///
/// If every entry on an unusual proxy would be filtered out, keeps the
/// original list so discovery never turns a non-empty response empty.
fn filter_discovered_chat_models(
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
            catalog_supports_tools || is_likely_chat_model(&model.name)
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        discovered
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
    legacy_compat: bool,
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
                if !model.tools {
                    return Err(ApiError::invalid_argument(
                        "the default Model cannot call tools, so a Bot cannot use it",
                    ));
                }
                Ok(Some(name))
            } else if legacy_compat {
                // An older client always sent a name, often a stale one. Keep
                // it usable by choosing the same way a fresh connection does;
                // a current client's missing name is a mistake worth naming.
                Ok(Some(choose_default(models, vendor)?))
            } else {
                Err(ApiError::invalid_argument(
                    "the default Model is not declared",
                ))
            }
        }
        None => Ok(Some(choose_default(models, vendor)?)),
    }
}

/// Resolves a catalog vendor connection or preview, using live `/models`
/// discovery when requested and falling back to the vendor's catalog snapshot
/// only when the endpoint exposes no readable listing.
async fn vendor_plan(
    context: &CommandContext<'_>,
    input: VendorPlan,
) -> Result<ProviderPlan, ApiError> {
    let catalog = context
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
                    Some(&CatalogMetadata::exact(vendor, model, protocol)),
                    None,
                    &ModelOverrides::default(),
                    protocol,
                )
            })
            .collect()
    };

    let (mut models, discovery_mode, metadata_vendor, suggested_base_url) = if input.discover {
        match discover_for_plan(
            &base_url,
            &input.api_key,
            protocol,
            context.config.policy.security.clone(),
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
        let chosen = provider.default_model_name();
        if chosen.is_none() {
            return Err(ApiError::invalid_argument(format!(
                "the catalog vendor {vendor:?} names no Model that can call tools"
            )));
        }
        chosen
    } else {
        resolve_default_model(&models, input.default_model, false, Some(vendor))?
    };

    Ok(ProviderPlan {
        protocol,
        base_url,
        vendor: Some(vendor.to_owned()),
        metadata_vendor,
        discovery_mode,
        legacy_compat: false,
        models,
        default_model,
        suggested_base_url,
    })
}

/// Resolves the Models of a custom Provider connection.
async fn custom_plan(
    context: &CommandContext<'_>,
    _provider: Id,
    input: CustomPlan,
) -> Result<ProviderPlan, ApiError> {
    let catalog = if let Some(vendor) = &input.metadata_vendor {
        let catalog = context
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
        None
    };

    let legacy_compat =
        !input.discover && input.declarations.is_empty() && !input.legacy_models.is_empty();
    let (declarations, discovered, discovery_mode, suggested_base_url) = if input.discover {
        let (discovered, suggested) = discover_for_plan(
            &input.base_url,
            &input.api_key,
            input.protocol,
            context.config.policy.security.clone(),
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
    } else if !input.legacy_models.is_empty() {
        (
            input
                .legacy_models
                .iter()
                .map(|model| ModelDeclaration {
                    name: model.name.clone(),
                    overrides: legacy_overrides(model, input.protocol),
                })
                .collect(),
            None,
            // An older client's Provider refreshed by listing the endpoint;
            // keep that behavior so its manual declaration becomes overrides
            // on top of what the endpoint reports.
            ProviderDiscoveryMode::Discover,
            None,
        )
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
        legacy_compat,
        input.metadata_vendor.as_deref(),
    )?;

    Ok(ProviderPlan {
        protocol: input.protocol,
        base_url: input.base_url,
        vendor: None,
        metadata_vendor: input.metadata_vendor,
        discovery_mode,
        legacy_compat,
        models,
        default_model,
        suggested_base_url,
    })
}

fn legacy_overrides(model: &ModelSpec, protocol: ProviderProtocol) -> ModelOverrides {
    let thinking = if let Some(mapping) = &model.thinking {
        Some(ThinkingOverride::Mapping(mapping.clone()))
    } else if model.thinks {
        let defaults = Thinking::defaults(protocol);
        let mapping = if model.thinking_levels.is_empty() {
            defaults
        } else {
            defaults.restrict(&model.thinking_levels)
        };
        Some(ThinkingOverride::Mapping(mapping))
    } else {
        Some(ThinkingOverride::Disabled)
    };
    ModelOverrides {
        context_limit: Some(model.context_limit),
        max_output: Some(model.max_output),
        reads_images: Some(model.reads_images),
        tools: Some(model.tools),
        thinking,
        pricing: None,
        enabled: None,
    }
}

/// Chooses the default Model from a Provider's usable Models.
///
/// The shared catalog policy ranks a general Model before a vertical or
/// specialized one, a known vendor's mainline family before the partner
/// families it hosts, and a mainline variant before fast or experimental
/// variants, so a quick connect or CLI command does not land on a vertical
/// or co-branded Model.
fn choose_default(models: &[ResolvedModel], vendor: Option<&str>) -> Result<String, ApiError> {
    let usable: Vec<&ResolvedModel> = models
        .iter()
        .filter(|model| model.tools && model.overrides.enabled != Some(false))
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

fn discovery_error(error: DiscoveryError) -> ApiError {
    match error {
        DiscoveryError::Transport => ApiError::unavailable(error.to_string()),
        _ => ApiError::invalid_argument(error.to_string()),
    }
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
    let policy = context.store.quota_policy().await.map_err(store_error)?;
    let deployment = try_load_deployment_catalog(context.delegated_models()).await?;
    let has_default = context
        .state
        .read()
        .map(|state| {
            effective_space_default_model_id(&state, &policy, deployment.as_ref()).is_some()
        })
        .unwrap_or(false);
    let entries: Vec<(ModelView, Value)> = plan
        .models
        .iter()
        .map(|model| {
            let view = resolved_view(Id::new(), provider, model, false, scope);
            (view.clone(), recorded_model_view(&view))
        })
        .collect();
    let (default_model, default_model_name, thinking) = if owner.is_some() || has_default {
        (Value::Null, None, None)
    } else {
        let default_index = plan
            .default_model
            .as_ref()
            .and_then(|name| plan.models.iter().position(|model| &model.name == name))
            .unwrap_or(0);
        let default_view = entries
            .get(default_index)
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
        if !default_view.tools {
            return Err(ApiError::invalid_argument(
                "the Model cannot call tools, so a Bot cannot use it",
            ));
        }
        (
            json!(default_view.id),
            plan.default_model.clone(),
            thinking.or(Some(ThinkingLevel::Medium)),
        )
    };
    let models: Vec<Value> = entries.into_iter().map(|(_, data)| data).collect();
    let _decisions = context.locks.approvals().await;
    let protocol = serde_json::to_value(plan.protocol).map_err(json_error)?;
    let mut data = json!({
        "provider": provider,
        "protocol": protocol,
        "base_url": plan.base_url,
        "models": models,
        "default_model": default_model,
        "thinking": thinking,
        "vendor": plan.vendor,
        "metadata_vendor": plan.metadata_vendor,
        "discovery_mode": (!plan.legacy_compat).then_some(plan.discovery_mode),
    });
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let mut result = json!({
        "provider": provider,
        "protocol": plan.protocol,
        "base_url": plan.base_url,
        "models": models,
        "default_model": default_model_name,
        "scope": scope,
    });
    if let Some(owner) = owner {
        result["owner"] = json!(owner);
    }
    if let Some(name) = &name {
        result["name"] = json!(name);
    }
    let secret_write = context
        .secrets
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
        .with_result(result.clone())
        .with_secret_writes(vec![secret_write]);
    // If a Space Provider sets an explicit Space default Model, clear any
    // previous Space Deployment default override in the same transaction so
    // the new Space default wins atomically.
    if owner.is_none() && !default_model.is_null() {
        request = request.with_quota_policy_write(QuotaPolicyWrite::ClearDefaultDeploymentModel {
            updated_at: context.expiry.clock().now().as_microseconds(),
            updated_by: Some(account.id),
        });
    }
    let _commit = context.locks.provider_commit().await;
    let appended = append_request(context.store, request).await?;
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

fn resolved_view(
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
        metadata_unavailable: Some(model.metadata_unavailable),
        field_sources: Some(model.field_sources.clone()),
        pricing: model.pricing.clone(),
        scope,
        is_default,
    }
}

/// Serializes one Model as a Provider event entry.
pub(super) fn recorded_model_view(view: &ModelView) -> Value {
    let mut value = json!({
        "id": view.id,
        "name": view.name,
        "context_limit": view.context_limit,
        "max_output": view.max_output,
        "reads_images": view.reads_images,
        "thinks": view.thinks,
        "tools": view.tools,
        "thinking": view.thinking,
        "thinking_levels": view.thinking_levels,
    });
    if let Some(source) = &view.source {
        value["source"] = serde_json::to_value(source).unwrap_or(Value::Null);
    }
    if let Some(overrides) = &view.overrides
        && !overrides.is_empty()
    {
        value["overrides"] = serde_json::to_value(overrides).unwrap_or(Value::Null);
    }
    if let Some(display_name) = &view.display_name {
        value["display_name"] = json!(display_name);
    }
    if let Some(status) = &view.status {
        value["status"] = json!(status);
    }
    if let Some(release_date) = &view.release_date {
        value["release_date"] = json!(release_date);
    }
    if let Some(metadata_unavailable) = view.metadata_unavailable {
        value["metadata_unavailable"] = json!(metadata_unavailable);
    }
    if let Some(field_sources) = &view.field_sources {
        value["field_sources"] = json!(field_sources);
    }
    if let Some(pricing) = &view.pricing {
        value["pricing"] = json!(pricing);
    }
    value
}

/// Refreshes a Provider's Model list in its recorded mode.
pub(super) async fn provider_refresh(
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
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let (view, old_models) = {
        let state = context
            .state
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
        .secrets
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
                        Some(&CatalogMetadata::exact(vendor, model, protocol)),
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
                context.config.policy.security.clone(),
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
    // A Provider that did not hold the Space's default must not take it away
    // from the Provider that does. Only a Provider that was the default keeps
    // (or replaces) its mark. Personal Providers never hold a Space default.
    let default_name = if view.owner.is_none() && default_before.is_some() {
        Some(
            default_before
                .filter(|name| {
                    models
                        .iter()
                        .any(|model| &model.name == name && model.overrides.enabled != Some(false))
                })
                .or_else(|| {
                    choose_default(
                        &models,
                        view.metadata_vendor.as_deref().or(view.vendor.as_deref()),
                    )
                    .ok()
                })
                .ok_or_else(|| {
                    ApiError::invalid_argument("the Provider names no Model that can call tools")
                })?,
        )
    } else {
        None
    };
    let scope = view.scope;
    let entries: Vec<(ModelView, Value)> = models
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
            (view.clone(), recorded_model_view(&view))
        })
        .collect();
    let default_id = default_name.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|(view, _)| view.name == name)
            .map(|(view, _)| json!(view.id))
    });
    let default_view = default_name.as_deref().and_then(|name| {
        entries
            .iter()
            .find(|(view, _)| view.name == name)
            .map(|(view, _)| view)
    });
    let _decisions = context.locks.approvals().await;
    if let Some(view) = default_view
        && !view.tools
    {
        return Err(ApiError::invalid_argument(
            "the new default Model cannot call tools, so a Bot cannot use it",
        ));
    }
    let models: Vec<Value> = entries.into_iter().map(|(_, data)| data).collect();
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
        context,
        account,
        command_id,
        fingerprint,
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
    ResolvedModel {
        name: old.name.clone(),
        context_limit: old.context_limit,
        max_output: old.max_output,
        reads_images: old.reads_images,
        tools: old.tools,
        thinking: old.thinking.clone(),
        display_name: old.display_name.clone(),
        status: old.status.clone(),
        release_date: old.release_date.clone(),
        metadata_unavailable: old.metadata_unavailable.unwrap_or(false),
        field_sources: old
            .field_sources
            .clone()
            .unwrap_or_else(|| legacy_field_sources(old)),
        pricing: old.pricing.clone(),
        source: old.source.clone().unwrap_or(ModelSource::Legacy),
        overrides: old.overrides.clone().unwrap_or_default(),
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
    }
}

/// Keeps the sources a legacy record already published, marks the fields the
/// edit states as custom, and turns a cleared override back into a legacy
/// value. A field reset to fallback keeps that recorded fallback.
fn legacy_edit_field_sources(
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
    sources
}

async fn catalog_for(
    context: &CommandContext<'_>,
    provider: &ProviderView,
) -> Result<Option<std::sync::Arc<Catalog>>, ApiError> {
    if provider.vendor.is_none() && provider.metadata_vendor.is_none() {
        return Ok(None);
    }
    Ok(Some(context.catalog.catalog().await.map_err(|error| {
        ApiError::invalid_argument(error.to_string())
    })?))
}

fn merge_overrides(base: &ModelOverrides, patch: &ModelOverrides) -> ModelOverrides {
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
        enabled,
    }
}

fn clear_overrides(base: &ModelOverrides, fields: &[ModelOverrideField]) -> ModelOverrides {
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
            ModelOverrideField::Enabled => next.enabled = None,
        }
    }
    next
}

/// Resets named fields of a legacy Model without touching the others.
fn reset_legacy_fields(
    resolved: &mut ResolvedModel,
    fields: &[ModelOverrideField],
    entry: Option<&CatalogMetadata>,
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
                resolved.tools = entry.is_none_or(|metadata| metadata.tools);
                resolved.field_sources.tools = if entry.is_some() {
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
            ModelOverrideField::Enabled => {}
        }
    }
}

pub(super) async fn model_set(
    context: &CommandContext<'_>,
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
pub(super) async fn model_set_enabled(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    set: ModelSetEnabled,
) -> Result<Outcome, ApiError> {
    if set.models.is_empty() {
        return Err(ApiError::invalid_argument("no Models were named"));
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.locks.provider_writes().await;
    let _decisions = context.locks.approvals().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    // The Model a Space must keep enabled is the effective default: a
    // Deployment default wins over the local one, so the local Model that
    // carries the `is_default` flag is not always the one this command may not
    // disable. The check only matters when the command disables Models.
    let effective_default = if set.enabled {
        None
    } else {
        let policy = context.store.quota_policy().await.map_err(store_error)?;
        let deployment = try_load_deployment_catalog(context.delegated_models()).await?;
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        effective_space_default_model_id(&state, &policy, deployment.as_ref())
    };
    let requested: HashSet<Id> = set.models.iter().copied().collect();
    let (provider_view, provider_models, default_name) = {
        let state = context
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
    let mut models = Vec::with_capacity(provider_models.len());
    for model in &provider_models {
        let mut edited = model.clone();
        if requested.contains(&model.id) {
            if !set.enabled && effective_default == Some(model.id) {
                skipped_default.push(model.id);
                models.push(recorded_model_view(&edited));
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
        models.push(recorded_model_view(&edited));
    }
    let default_model = default_name.map(|name| {
        provider_models
            .iter()
            .find(|model| model.name == name)
            .map_or_else(|| json!(null), |model| json!(model.id))
    });
    let mut data = json!({
        "provider": set.provider,
        "models": models,
        "default_model": default_model,
    });
    if let Some(owner) = provider_view.owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let mut result = data.clone();
    result["enabled"] = json!(set.enabled);
    result["updated"] = json!(updated);
    result["skipped_default"] = json!(skipped_default);
    let _commit = context.locks.provider_commit().await;
    let appended = append(
        context.store,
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

/// The Model list one incremental Provider edit records.
pub(super) struct ProviderModelsChange {
    /// Every Model value, unchanged Models first and additions last.
    pub(super) models: Vec<Value>,
    /// The Provider's default Model, when it still holds one.
    pub(super) default_model: Option<Value>,
}

/// Adds and removes Models of a custom Provider, preserving the rest.
///
/// A kept Model keeps its `ModelId`, `overrides`, and resolved fields exactly;
/// an addition resolves through the same catalog and discovery layers a
/// connection uses. The Space's default Model cannot be removed.
pub(super) async fn edit_provider_models(
    context: &CommandContext<'_>,
    provider: &ProviderView,
    add: Vec<ModelDeclaration>,
    remove: Vec<String>,
) -> Result<ProviderModelsChange, ApiError> {
    let mut kept: Vec<ModelView> = {
        let state = context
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
    if add.is_empty() {
        if !kept.iter().any(|model| model.tools) {
            return Err(ApiError::invalid_argument(
                "a Provider needs at least one Model that can call tools",
            ));
        }
        return Ok(ProviderModelsChange {
            default_model: kept
                .iter()
                .find(|model| model.is_default)
                .map(|model| json!(model.id)),
            models: kept.iter().map(recorded_model_view).collect(),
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
        match context.secrets.provider_key(provider.id).await {
            Ok(key) => discover_models(
                &provider.base_url,
                &key,
                protocol,
                context.config.policy.security.clone(),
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
    if !kept.iter().any(|model| model.tools) {
        return Err(ApiError::invalid_argument(
            "a Provider needs at least one Model that can call tools",
        ));
    }
    Ok(ProviderModelsChange {
        default_model: kept
            .iter()
            .find(|model| model.is_default)
            .map(|model| json!(model.id)),
        models: kept.iter().map(recorded_model_view).collect(),
    })
}

pub(super) async fn model_reset(
    context: &CommandContext<'_>,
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
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
    edit: Edit,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let _provider_write = context.locks.provider_writes().await;
    let _decisions = context.locks.approvals().await;
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let policy = context.store.quota_policy().await.map_err(store_error)?;
    // Only pausing a Space Model can move the effective default. A Personal
    // Model or any other edit must not depend on the hosting directory.
    let pausing = matches!(&edit, Edit::Set(patch) if patch.enabled == Some(false));
    let deployment = if pausing {
        let personal = {
            let state = context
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
            try_load_deployment_catalog(context.delegated_models()).await?
        }
    } else {
        None
    };
    let (selected, provider_view, effective_default) = {
        let state = context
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
            && patch.pricing.is_none());
    if availability_only {
        let Edit::Set(patch) = &edit else {
            unreachable!("availability-only edits are Sets");
        };
        let (models, default_model) = {
            let state = context
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            let base = selected.overrides.clone().unwrap_or_default();
            let overrides = merge_overrides(&base, patch);
            if overrides.enabled == Some(false) && effective_default == Some(selected.id) {
                return Err(ApiError::invalid_argument(
                    "the Space's default Model cannot be disabled; choose another default first",
                ));
            }
            let mut edited = selected.clone();
            edited.overrides = (!overrides.is_empty()).then_some(overrides);
            let mut provider_models: Vec<&ModelView> = state
                .models
                .values()
                .filter(|view| view.provider == provider_id)
                .collect();
            provider_models.sort_by_key(|view| view.id);
            let models = provider_models
                .iter()
                .map(|view| {
                    if view.id == model {
                        recorded_model_view(&edited)
                    } else {
                        recorded_model_view(view)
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
            let default_model =
                default_id.filter(|default| provider_models.iter().any(|view| view.id == *default));
            (models, default_model)
        };
        return append_models_updated(
            context,
            account,
            command_id,
            fingerprint,
            provider_id,
            provider_view.owner,
            models,
            default_model.map(|id| json!(id)),
            None,
        )
        .await;
    }

    let protocol = provider_protocol(&provider_view)?;
    let catalog = catalog_for(context, &provider_view).await?;
    let catalog_entry = catalog_model(&selected, &provider_view, catalog.as_deref(), protocol);
    let partial_catalog = matches!(selected.source, Some(ModelSource::Catalog { .. }))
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
        && (matches!(selected.source, Some(ModelSource::Discovered)) || partial_catalog);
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
    } else {
        None
    };
    let (provider, models, default_model) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let base = selected.overrides.clone().unwrap_or_default();
        let overrides = match &edit {
            Edit::Set(patch) => merge_overrides(&base, patch),
            Edit::Reset(fields) => clear_overrides(&base, fields),
        };
        if overrides.enabled == Some(false) && effective_default == Some(selected.id) {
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
            reset_legacy_fields(&mut resolved, fields, entry.as_ref());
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
        let models: Vec<Value> = provider_models
            .iter()
            .map(|view| {
                if view.id == model {
                    recorded_model_view(&edited)
                } else {
                    recorded_model_view(view)
                }
            })
            .collect();
        let default_model =
            default_id.filter(|default| provider_models.iter().any(|view| view.id == *default));
        if default_model == Some(model) && !edited.tools {
            return Err(ApiError::invalid_argument(
                "the default Model cannot call tools, so a Bot cannot use it",
            ));
        }
        (provider_id, models, default_model)
    };
    append_models_updated(
        context,
        account,
        command_id,
        fingerprint,
        provider,
        provider_view.owner,
        models,
        default_model.map(|id| json!(id)),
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
    if let Some(metadata) = catalog_model(selected, provider, catalog, protocol) {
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
            };
            let mut resolved =
                resolve_model(&selected.name, None, Some(&base), overrides, protocol)?;
            // The legacy record's capabilities live only in its resolved
            // values; editing one field must not reset the others.
            resolved.context_limit = overrides.context_limit.unwrap_or(selected.context_limit);
            resolved.max_output = overrides.max_output.unwrap_or(selected.max_output);
            resolved.reads_images = overrides.reads_images.unwrap_or(selected.reads_images);
            resolved.tools = overrides.tools.unwrap_or(selected.tools);
            if overrides.thinking.is_none() {
                resolved.thinking = selected.thinking.clone();
            }
            if overrides.pricing.is_none() {
                resolved.pricing = selected.pricing.clone();
            }
            resolved.source = ModelSource::Legacy;
            resolved.display_name = selected.display_name.clone();
            resolved.field_sources = legacy_edit_field_sources(selected, overrides);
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
    context: &CommandContext<'_>,
    provider: &ProviderView,
    name: &str,
    protocol: ProviderProtocol,
) -> Option<DiscoveredModel> {
    let api_key = context.secrets.provider_key(provider.id).await.ok()?;
    discover_models(
        &provider.base_url,
        &api_key,
        protocol,
        context.config.policy.security.clone(),
    )
    .await
    .ok()?
    .into_iter()
    .find(|model| model.name == name)
}

fn catalog_model(
    selected: &ModelView,
    provider: &ProviderView,
    catalog: Option<&Catalog>,
    protocol: ProviderProtocol,
) -> Option<CatalogMetadata> {
    let catalog = catalog?;
    let vendor = match &selected.source {
        Some(ModelSource::Catalog { vendor, .. }) => vendor.clone(),
        _ => provider
            .metadata_vendor
            .as_deref()
            .or(provider.vendor.as_deref())?
            .to_owned(),
    };
    lookup_catalog_model(Some(catalog), Some(&vendor), &selected.name, protocol)
}

pub(super) async fn model_thinking_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    model: Id,
    levels: Option<Vec<neha::surface::ThinkingLevelInput>>,
) -> Result<Outcome, ApiError> {
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        check_provider_replay_access(&record, account)?;
        return existing_outcome(context.store, command_id, record).await;
    }
    let (protocol, catalog_backed, had_mapping) = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let selected = state
            .models
            .get(&model)
            .ok_or_else(|| ApiError::not_found("no such Model"))?;
        let provider = state
            .providers
            .get(&selected.provider)
            .ok_or_else(|| ApiError::invalid_argument("the Model has no Provider"))?;
        if provider.owner.is_some() && provider.owner != Some(account.id) {
            return Err(ApiError::not_found("no such Model"));
        }
        require_provider_write_access(
            &state,
            provider,
            account,
            "changes a Model's thinking levels",
            false,
        )?;
        let catalog_backed = matches!(selected.source, Some(ModelSource::Catalog { .. }));
        (
            provider_protocol(provider)?,
            catalog_backed,
            selected.thinking.is_some(),
        )
    };
    let overrides = match levels {
        Some(levels) => {
            let options = levels
                .into_iter()
                .map(|input| {
                    Ok(neha::surface::ThinkingOption {
                        level: input.level,
                        api: super::providers::thinking_api_value(protocol, input.api)?,
                    })
                })
                .collect::<Result<Vec<_>, ApiError>>()?;
            ModelOverrides {
                thinking: Some(ThinkingOverride::Mapping(checked_thinking(
                    options, protocol,
                )?)),
                ..ModelOverrides::default()
            }
        }
        None if catalog_backed => {
            return model_reset(
                context,
                account,
                command_id,
                fingerprint,
                model,
                vec![ModelOverrideField::Thinking],
            )
            .await;
        }
        None if had_mapping => ModelOverrides {
            thinking: Some(ThinkingOverride::Mapping(Thinking::defaults(protocol))),
            ..ModelOverrides::default()
        },
        None => {
            return model_reset(
                context,
                account,
                command_id,
                fingerprint,
                model,
                vec![ModelOverrideField::Thinking],
            )
            .await;
        }
    };
    model_set(
        context,
        account,
        command_id,
        fingerprint,
        ModelSet { model, overrides },
    )
    .await
}

/// Shows what a catalog vendor would write, without writing.
pub(super) async fn catalog_show(
    context: &CommandContext<'_>,
    vendor: String,
    protocol: Option<ProviderProtocol>,
) -> Result<Outcome, ApiError> {
    let catalog = context.catalog.catalog().await.map_err(catalog_error)?;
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
                Some(&CatalogMetadata::exact(&vendor, model, protocol)),
                None,
                &ModelOverrides::default(),
                protocol,
            )
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Outcome {
        committed: None,
        result: json!({
            "vendor": vendor,
            "protocol": protocol,
            "base_url": provider.base_url(),
            "models": models.iter().map(preview_model).collect::<Vec<Value>>(),
            "default_model": provider.default_model_name(),
        }),
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Resolves a catalog vendor or custom connection without writing it.
pub(super) async fn provider_preview(
    context: &CommandContext<'_>,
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
                legacy_models: Vec::new(),
                discover: preview.discover,
                selected_models: Vec::new(),
                enabled_models: Vec::new(),
                default_model: None,
                preview: true,
            },
        )
        .await?
    };
    let mut result = json!({
        "protocol": plan.protocol,
        "base_url": plan.base_url,
        "metadata_vendor": plan.metadata_vendor,
        "discovery_mode": plan.discovery_mode,
        "models": plan.models.iter().map(preview_model).collect::<Vec<Value>>(),
        "default_model": plan.default_model,
    });
    if let Some(vendor) = plan.vendor {
        result["vendor"] = json!(vendor);
    }
    if let Some(suggested) = plan.suggested_base_url {
        result["suggested_base_url"] = json!(suggested);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Probes one saved Provider or one unsaved draft without writing anything.
///
/// The probe reuses the discovery client, so it holds the same egress policy,
/// no-redirect rule, and 10-second budget per request. An OpenAI 404 on a base without
/// `/v1` tries the `/v1` sibling once and reports the address to adopt.
pub(super) async fn provider_test(
    context: &CommandContext<'_>,
    account: &Account,
    arguments: ProviderTest,
) -> Result<Outcome, ApiError> {
    let (base_url, protocol, api_key, model) = if let Some(provider) = arguments.provider {
        let (saved_base_url, saved_protocol) = {
            let state = context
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
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .allow_personal_providers();
        if !account.is_admin && !allow_personal {
            return Err(ApiError::forbidden("only the Admin tests a Provider draft"));
        }
        let (vendor_base, vendor_protocol) = if let Some(vendor) = &arguments.vendor {
            let catalog = context.catalog.catalog().await.map_err(catalog_error)?;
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
        context.config.policy.security.clone(),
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
                    context.config.policy.security.clone(),
                    std::time::Duration::from_secs(10),
                )
                .await;
                match retry {
                    Ok(models) => {
                        outcome = ProbeOutcome {
                            ok: false,
                            status: "missing_v1".to_owned(),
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
                            status: "missing_v1".to_owned(),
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
    let mut result = json!({
        "ok": outcome.ok,
        "status": outcome.status,
        "latency_ms": latency_ms,
    });
    if let Some(status) = outcome.http_status {
        result["http_status"] = json!(status);
    }
    if let Some(count) = outcome.model_count {
        result["model_count"] = json!(count);
    }
    if !outcome.models.is_empty() {
        result["models"] = json!(outcome.models);
    }
    if let Some(found) = outcome.model_found {
        result["model_found"] = json!(found);
    }
    if let Some(suggested) = &outcome.suggested_base_url {
        result["suggested_base_url"] = json!(suggested);
    }
    if let Some(message) = &outcome.message {
        result["message"] = json!(message);
    }
    Ok(Outcome {
        committed: None,
        result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// The structured answer one listing probe produced.
struct ProbeOutcome {
    ok: bool,
    status: String,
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
        status: "unsupported_listing".to_owned(),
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
    let status = |status: &str, http_status: Option<u16>, message: Option<&str>| ProbeOutcome {
        ok: false,
        status: status.to_owned(),
        http_status,
        model_count: None,
        models: Vec::new(),
        model_found: None,
        suggested_base_url: None,
        message: message.map(str::to_owned),
    };
    match result {
        Ok(models) => ProbeOutcome {
            ok: true,
            status: "ok".to_owned(),
            http_status: None,
            model_count: Some(models.len()),
            models: probe_model_names(&models),
            model_found: model_found(&models, model),
            suggested_base_url: None,
            message: None,
        },
        Err(DiscoveryError::HttpStatus(code @ (401 | 403))) => status(
            "auth_failed",
            Some(code),
            Some("the API key was rejected; check it and try again"),
        ),
        Err(DiscoveryError::HttpStatus(404)) => status(
            "not_found",
            Some(404),
            Some("the endpoint answered 404 for its Model list; check the base URL"),
        ),
        Err(DiscoveryError::HttpStatus(code)) if code >= 500 => status(
            "server_error",
            Some(code),
            Some("the Provider failed; retry later or check its status"),
        ),
        Err(DiscoveryError::HttpStatus(code)) => status(
            "not_found",
            Some(code),
            Some("the Provider refused the Model list"),
        ),
        Err(DiscoveryError::Transport | DiscoveryError::AddressNotAllowed) => status(
            "unreachable",
            None,
            Some("the endpoint could not be reached; check the address, network, or proxy"),
        ),
        Err(DiscoveryError::InvalidBaseUrl) => status(
            "unreachable",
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

fn preview_model(model: &ResolvedModel) -> Value {
    let mut value = json!({
        "name": model.name,
        "context_limit": model.context_limit,
        "max_output": model.max_output,
        "reads_images": model.reads_images,
        "thinks": model.thinks(),
        "tools": model.tools,
        "thinking": model.thinking,
        "thinking_levels": legacy_thinking_levels(model.thinking.as_ref()),
        "source": model.source,
        "metadata_unavailable": model.metadata_unavailable,
        "field_sources": model.field_sources,
    });
    if !model.overrides.is_empty() {
        value["overrides"] = serde_json::to_value(&model.overrides).unwrap_or(Value::Null);
    }
    if let Some(display_name) = &model.display_name {
        value["display_name"] = json!(display_name);
    }
    if let Some(status) = &model.status {
        value["status"] = json!(status);
    }
    if let Some(release_date) = &model.release_date {
        value["release_date"] = json!(release_date);
    }
    if let Some(pricing) = &model.pricing {
        value["pricing"] = json!(pricing);
    }
    value
}

#[allow(clippy::too_many_arguments)]
async fn append_models_updated(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    provider: Id,
    owner: Option<Id>,
    models: Vec<Value>,
    default_model: Option<Value>,
    refreshed_from: Option<&str>,
) -> Result<Outcome, ApiError> {
    let mut data = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    if let Some(owner) = owner {
        data["owner"] = json!(owner);
    }
    ensure_event_fits(&data)?;
    let mut result = json!({
        "provider": provider,
        "models": models,
        "default_model": default_model,
    });
    if let Some(owner) = owner {
        result["owner"] = json!(owner);
    }
    if let Some(refreshed_from) = refreshed_from {
        result["refreshed_from"] = json!(refreshed_from);
    }
    let _commit = context.locks.provider_commit().await;
    let appended = append(
        context.store,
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

/// Refuses an event a subscriber could never decode, before the key or the
/// record changes. Discovery may accept 4 MiB, but one Event travels whole.
pub(super) fn ensure_event_fits(data: &Value) -> Result<(), ApiError> {
    let bytes = serde_json::to_vec(data).map_err(json_error)?;
    // The subscriber wraps this data in an Event and a Snapshot/Event frame.
    // Reserve enough for those envelopes, not only the JSON payload.
    if bytes.len() + 64 * 1024 > MAX_FRAME_BYTES {
        return Err(ApiError::invalid_argument(
            "the Provider's Model list is too large to record; select fewer Models",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        FALLBACK_CONTEXT_LIMIT, FALLBACK_MAX_OUTPUT, ResolvedModel, base_model_id, choose_default,
        lookup_catalog_model, normalized_model_id, strict_majority,
    };
    use crate::catalog::CatalogStore;
    use crate::config::{CatalogConfig, SecurityPolicy};
    use neha::surface::{ModelFieldSources, ModelOverrides, ModelSource, ProviderProtocol};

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
        neha_model_client::catalog::force_full_seed_for_test();
        let directory = tempfile::tempdir().unwrap();
        let store = CatalogStore::open(
            directory.path(),
            &CatalogConfig::default(),
            SecurityPolicy::default(),
        );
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
