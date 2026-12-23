//! Single-active web tool routing for one Model step.
//!
//! Every Model step is offered exactly one search supply: either the current
//! Model's vendor-native search, or the Space's own `web_search` tool backed by
//! a dedicated search API. The two never appear together. `web_fetch` is
//! orthogonal: it is kept whenever the active supply cannot read a URL itself,
//! and turned off only in explicit offline mode.

use std::sync::Arc;

use neha::id::Id;
use neha::model::NativeWebSearchSpec;
use neha::surface::{
    StoredWebSearchConfig, WebSearchConfigView, WebSearchMode, WebSearchProviderKind,
};
use neha::usage::ProviderScope;
use neha_model_client::web::{
    NativeSearchCapability, NativeSearchCost, NativeSearchStrategy, SearchBackend,
};
use neha_record::billing::DelegatedModels;
use neha_record::state::{ProviderView, State, StateCollections as _};

/// The most vendor-native web calls one reply may make.
pub(crate) const NATIVE_WEB_SEARCH_MAX_USES: u32 = 6;

/// DeepSeek's standalone search price in micro-USD per 1,000 successful calls.
pub(crate) const DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD: u64 = 750_000;

/// The DeepSeek API base address a dedicated Search key uses.
const DEEPSEEK_DEFAULT_BASE_URL: &str = "https://api.deepseek.com";

/// The Tavily API base address; the dedicated adapter uses its fixed endpoint.
const TAVILY_DEFAULT_BASE_URL: &str = "https://api.tavily.com";

/// The Brave Search API base address; the dedicated adapter uses its fixed
/// endpoint.
const BRAVE_DEFAULT_BASE_URL: &str = "https://api.search.brave.com";

/// Where the built-in `web_search` tool sends its query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ClientSearchSource {
    /// A dedicated backend through a Space or Personal key slot, or a reused
    /// same-scope DeepSeek Provider key.
    Dedicated {
        /// The backend this supply serves.
        provider: WebSearchProviderKind,
        /// The Provider scope whose key and ledger the search uses.
        scope: ProviderScope,
    },
    /// The Deployment's hosted standalone search, billed through the Control
    /// Plane.
    Deployment {
        /// The backend the hosted supply serves.
        provider: WebSearchProviderKind,
    },
}

/// The web tools one Run step offers and the runtime note it carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WebToolPlan {
    /// The vendor-native web tools the Model request enables, when any.
    pub native_web_search: Option<NativeWebSearchSpec>,
    /// Whether the built-in `web_search` tool is offered.
    pub offer_web_search: bool,
    /// Whether the built-in `web_fetch` tool is offered.
    pub offer_web_fetch: bool,
    /// The client search supply `offer_web_search` routes to.
    pub client_search: Option<ClientSearchSource>,
    /// A one-line factual note for the Run's instruction, when the Run has no
    /// web search source or the configured one is unavailable.
    pub note: Option<String>,
}

/// The dedicated search backend one call uses.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ResolvedClientSearch {
    /// The dedicated backend this supply calls.
    pub provider: WebSearchProviderKind,
    /// The base address of the search API.
    pub base_url: String,
    /// The unsealed API key, held transiently in memory.
    pub api_key: String,
    /// The Provider identifier the usage ledger attributes.
    pub provider_id: Id,
    /// The backend name the usage ledger snapshots.
    pub provider_name: String,
    /// The Provider scope that owns and pays for the search.
    pub scope: ProviderScope,
    /// The per-1,000-call price in micro-USD.
    pub price_per_1k_micro_usd: u64,
}

impl std::fmt::Debug for ResolvedClientSearch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedClientSearch")
            .field("provider", &self.provider)
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("provider_id", &self.provider_id)
            .field("provider_name", &self.provider_name)
            .field("scope", &self.scope)
            .field("price_per_1k_micro_usd", &self.price_per_1k_micro_usd)
            .finish()
    }
}

impl ResolvedClientSearch {
    /// The routing source this supply stands for.
    #[must_use]
    pub(crate) fn source(&self) -> ClientSearchSource {
        if self.scope == ProviderScope::Deployment {
            ClientSearchSource::Deployment {
                provider: self.provider,
            }
        } else {
            ClientSearchSource::Dedicated {
                provider: self.provider,
                scope: self.scope,
            }
        }
    }
}

/// The same-scope DeepSeek Providers a container may reuse, snapshotted
/// outside the state lock so key reads may await without holding it.
#[derive(Clone, Debug, Default)]
pub(crate) struct ClientSearchScope {
    /// Whether the Space allows Personal Providers.
    pub allow_personal_providers: bool,
    /// The acting User's stored Personal search configuration, when one
    /// exists. The key slot is bound to this configuration's backend.
    pub personal_config: Option<StoredWebSearchConfig>,
    /// The Space's stored search configuration, when one exists. The Space
    /// key slot is bound to this configuration's backend.
    pub space_config: Option<StoredWebSearchConfig>,
    /// The acting User's enabled Personal DeepSeek Provider, when one exists.
    pub personal_provider: Option<ProviderView>,
    /// The Space's enabled Space DeepSeek Provider, when one exists.
    pub space_provider: Option<ProviderView>,
}

impl ClientSearchScope {
    /// Snapshots the reusable DeepSeek Providers for one acting User.
    #[must_use]
    pub(crate) fn from_state(state: &State, acting: Id, include_personal: bool) -> Self {
        let personal_provider = include_personal
            .then(|| {
                state
                    .providers
                    .values()
                    .find(|provider| {
                        provider.scope == ProviderScope::Personal
                            && provider.owner == Some(acting)
                            && provider.enabled != Some(false)
                            && provider_is_deepseek(provider)
                    })
                    .cloned()
            })
            .flatten();
        let space_provider = state
            .providers
            .values()
            .find(|provider| {
                provider.scope == ProviderScope::Space
                    && provider.enabled != Some(false)
                    && provider_is_deepseek(provider)
            })
            .cloned();
        let personal_config = include_personal
            .then(|| state.user_web_search(&acting).cloned())
            .flatten();
        Self {
            allow_personal_providers: state.allow_personal_providers(),
            personal_config,
            space_config: state.space_web_search(),
            personal_provider,
            space_provider,
        }
    }
}

/// Determines the deterministic ledger Provider id a dedicated scope slot uses.
fn dedicated_search_provider_id(scope: ProviderScope) -> Id {
    let label = match scope {
        ProviderScope::Personal => "personal-web-search",
        ProviderScope::Space => "space-web-search",
        ProviderScope::Deployment => "deployment-web-search",
    };
    Id::from_deterministic(0, &[label.as_bytes()])
}

/// Whether a Provider is an official direct DeepSeek endpoint whose key can
/// serve the standalone search API.
fn provider_is_deepseek(provider: &ProviderView) -> bool {
    let vendor = provider
        .vendor
        .as_deref()
        .or(provider.metadata_vendor.as_deref())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if vendor != "deepseek" {
        return false;
    }
    reqwest::Url::parse(&provider.base_url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("api.deepseek.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443)
    })
}

/// Maps a resolved dedicated backend to the model client's backend selector.
#[must_use]
pub(crate) const fn search_backend(provider: WebSearchProviderKind) -> SearchBackend {
    match provider {
        // An Automatic supply is resolved to a concrete backend; a Deployment
        // Automatic runtime is the PR 1 DeepSeek hosted reuse.
        WebSearchProviderKind::Auto | WebSearchProviderKind::DeepSeek => SearchBackend::DeepSeek,
        WebSearchProviderKind::Tavily => SearchBackend::Tavily,
        WebSearchProviderKind::Brave => SearchBackend::Brave,
        WebSearchProviderKind::Searxng => SearchBackend::Searxng,
    }
}

/// The per-1,000-call price of one Space or Personal dedicated backend.
///
/// Only DeepSeek's standalone API is billed by Neha; the other backends are
/// paid by the User directly while their request count still reaches Usage.
const fn search_price_per_1k_micro_usd(provider: WebSearchProviderKind) -> u64 {
    match provider {
        WebSearchProviderKind::DeepSeek => DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD,
        _ => 0,
    }
}

/// Whether a resolved backend is inside its process-local cooldown window.
fn provider_is_cooling_down(provider: WebSearchProviderKind, base_url: &str) -> bool {
    neha_model_client::web::is_cooling_down(search_backend(provider), base_url)
}

/// Builds a supply paid by a dedicated Space or Personal key slot.
fn dedicated_supply(
    provider: WebSearchProviderKind,
    base_url: String,
    api_key: String,
    scope: ProviderScope,
) -> ResolvedClientSearch {
    ResolvedClientSearch {
        provider,
        base_url,
        api_key,
        provider_id: dedicated_search_provider_id(scope),
        provider_name: provider_label(provider).to_owned(),
        scope,
        price_per_1k_micro_usd: search_price_per_1k_micro_usd(provider),
    }
}

/// Builds a DeepSeek supply from a reused same-scope Model Provider key.
fn provider_supply(
    base_url: String,
    api_key: String,
    scope: ProviderScope,
    provider_id: Id,
) -> ResolvedClientSearch {
    ResolvedClientSearch {
        provider: WebSearchProviderKind::DeepSeek,
        base_url,
        api_key,
        provider_id,
        provider_name: provider_label(WebSearchProviderKind::DeepSeek).to_owned(),
        scope,
        price_per_1k_micro_usd: DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD,
    }
}

/// Whether a scope's stored configuration binds its dedicated key slot to the
/// named backend.
///
/// A key slot is bound to the backend and base URL stored for its scope. An
/// `Auto` configuration still binds a legacy PR 1 DeepSeek standalone key.
fn key_slot_binds(config: Option<&StoredWebSearchConfig>, provider: WebSearchProviderKind) -> bool {
    config.is_some_and(|config| {
        config.provider == provider
            || (provider == WebSearchProviderKind::DeepSeek
                && config.provider == WebSearchProviderKind::Auto)
    })
}

/// Reads one scope's dedicated Search key when that slot is bound to the
/// requested backend.
async fn dedicated_key(
    secrets: &crate::secrets::Secrets,
    user: Option<Id>,
    config: Option<&StoredWebSearchConfig>,
    provider: WebSearchProviderKind,
) -> Option<String> {
    if !key_slot_binds(config, provider) {
        return None;
    }
    match secrets.web_search_key(user).await {
        Ok(Some(api_key)) if !api_key.trim().is_empty() => Some(api_key),
        _ => None,
    }
}

/// Turns a Deployment hosted runtime into a supply.
///
/// `expected` is the backend an explicit configuration named; `None` accepts
/// the runtime's own provider for Automatic. Explicit providers are never
/// silently served by a different backend. An Automatic hosted runtime is the
/// PR 1 DeepSeek reuse.
fn deployment_supply(
    runtime: neha_record::billing::DeploymentWebSearchRuntime,
    expected: Option<WebSearchProviderKind>,
) -> Option<ResolvedClientSearch> {
    let provider = match runtime.provider {
        WebSearchProviderKind::Auto => WebSearchProviderKind::DeepSeek,
        provider => provider,
    };
    if expected.is_some_and(|expected| expected != provider) {
        return None;
    }
    Some(ResolvedClientSearch {
        provider,
        base_url: runtime.base_url,
        api_key: runtime.api_key,
        provider_id: runtime.provider_id,
        provider_name: runtime.provider_name,
        scope: ProviderScope::Deployment,
        price_per_1k_micro_usd: runtime
            .price_per_1k_micro_usd
            .unwrap_or(search_price_per_1k_micro_usd(provider)),
    })
}

/// Resolves a Deployment hosted supply, when one is configured.
async fn resolve_deployment_search(
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    expected: Option<WebSearchProviderKind>,
) -> Option<ResolvedClientSearch> {
    let (space_id, delegated) = delegated?;
    let runtime = delegated
        .resolve_web_search_runtime(space_id)
        .await
        .ok()
        .flatten()?;
    deployment_supply(runtime, expected)
}

/// Resolves the dedicated client search supply one container may use.
///
/// The order is the acting User's own scope in their solo container, then the
/// Space's, then the Deployment's. A dedicated Search key takes precedence
/// over reusing a same-scope DeepSeek Model Provider key, and a shared
/// container never reads any Personal key or Personal Provider. An explicit
/// provider is never replaced by another backend; for Automatic, a candidate
/// already cooling down after a provider failure is skipped.
pub(crate) async fn resolve_client_search(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    solo: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
) -> Option<ResolvedClientSearch> {
    resolve_client_search_inner(
        scope,
        secrets,
        delegated,
        acting,
        solo,
        effective_scope,
        config,
        true,
    )
    .await
}

/// Resolves a diagnostic Test's source. Unlike routing, a Test still tries
/// Automatic candidates that are in their cooldown window.
pub(crate) async fn resolve_client_search_for_test(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    solo: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
) -> Option<ResolvedClientSearch> {
    resolve_client_search_inner(
        scope,
        secrets,
        delegated,
        acting,
        solo,
        effective_scope,
        config,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resolve_client_search_inner(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    solo: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
    respect_cooldown: bool,
) -> Option<ResolvedClientSearch> {
    let personal_allowed = solo
        && scope.allow_personal_providers
        && matches!(
            effective_scope,
            WebSearchScope::Personal | WebSearchScope::Default
        );
    let space_allowed = !matches!(effective_scope, WebSearchScope::Deployment);
    match config.provider {
        WebSearchProviderKind::Auto => {
            resolve_automatic_search(
                scope,
                secrets,
                delegated,
                acting,
                personal_allowed,
                space_allowed,
                respect_cooldown,
            )
            .await
        }
        WebSearchProviderKind::DeepSeek => {
            resolve_explicit_deepseek(
                scope,
                secrets,
                delegated,
                acting,
                personal_allowed,
                space_allowed,
            )
            .await
        }
        WebSearchProviderKind::Tavily | WebSearchProviderKind::Brave => {
            resolve_explicit_keyed(
                scope,
                secrets,
                delegated,
                acting,
                personal_allowed,
                space_allowed,
                config.provider,
            )
            .await
        }
        WebSearchProviderKind::Searxng => {
            resolve_explicit_searxng(delegated, personal_allowed, effective_scope, config).await
        }
    }
}

/// Resolves an Automatic supply: DeepSeek reuse first, then the Deployment's
/// hosted runtime. A candidate in cooldown is skipped.
async fn resolve_automatic_search(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    personal_allowed: bool,
    space_allowed: bool,
    respect_cooldown: bool,
) -> Option<ResolvedClientSearch> {
    use WebSearchProviderKind::DeepSeek;

    if personal_allowed {
        if let Some(api_key) = dedicated_key(
            secrets,
            Some(acting),
            scope.personal_config.as_ref(),
            DeepSeek,
        )
        .await
            && !(respect_cooldown && provider_is_cooling_down(DeepSeek, DEEPSEEK_DEFAULT_BASE_URL))
        {
            return Some(dedicated_supply(
                DeepSeek,
                DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
                api_key,
                ProviderScope::Personal,
            ));
        }
        if let Some(provider) = scope.personal_provider.as_ref()
            && !(respect_cooldown && provider_is_cooling_down(DeepSeek, &provider.base_url))
            && let Ok(api_key) = secrets.provider_key(provider.id).await
        {
            return Some(provider_supply(
                provider.base_url.clone(),
                api_key,
                ProviderScope::Personal,
                provider.id,
            ));
        }
    }
    if space_allowed {
        if let Some(api_key) =
            dedicated_key(secrets, None, scope.space_config.as_ref(), DeepSeek).await
            && !(respect_cooldown && provider_is_cooling_down(DeepSeek, DEEPSEEK_DEFAULT_BASE_URL))
        {
            return Some(dedicated_supply(
                DeepSeek,
                DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
                api_key,
                ProviderScope::Space,
            ));
        }
        if let Some(provider) = scope.space_provider.as_ref()
            && !(respect_cooldown && provider_is_cooling_down(DeepSeek, &provider.base_url))
            && let Ok(api_key) = secrets.provider_key(provider.id).await
        {
            return Some(provider_supply(
                provider.base_url.clone(),
                api_key,
                ProviderScope::Space,
                provider.id,
            ));
        }
    }
    let resolved = resolve_deployment_search(delegated, None).await?;
    if respect_cooldown && provider_is_cooling_down(resolved.provider, &resolved.base_url) {
        return None;
    }
    Some(resolved)
}

/// Resolves an explicit DeepSeek supply. It is never replaced by another
/// backend; the runtime reports its cooldown instead.
async fn resolve_explicit_deepseek(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    personal_allowed: bool,
    space_allowed: bool,
) -> Option<ResolvedClientSearch> {
    use WebSearchProviderKind::DeepSeek;

    if personal_allowed {
        if let Some(api_key) = dedicated_key(
            secrets,
            Some(acting),
            scope.personal_config.as_ref(),
            DeepSeek,
        )
        .await
        {
            return Some(dedicated_supply(
                DeepSeek,
                DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
                api_key,
                ProviderScope::Personal,
            ));
        }
        if let Some(provider) = scope.personal_provider.as_ref()
            && let Ok(api_key) = secrets.provider_key(provider.id).await
        {
            return Some(provider_supply(
                provider.base_url.clone(),
                api_key,
                ProviderScope::Personal,
                provider.id,
            ));
        }
    }
    if space_allowed {
        if let Some(api_key) =
            dedicated_key(secrets, None, scope.space_config.as_ref(), DeepSeek).await
        {
            return Some(dedicated_supply(
                DeepSeek,
                DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
                api_key,
                ProviderScope::Space,
            ));
        }
        if let Some(provider) = scope.space_provider.as_ref()
            && let Ok(api_key) = secrets.provider_key(provider.id).await
        {
            return Some(provider_supply(
                provider.base_url.clone(),
                api_key,
                ProviderScope::Space,
                provider.id,
            ));
        }
    }
    resolve_deployment_search(delegated, Some(DeepSeek)).await
}

/// Resolves an explicit Tavily or Brave supply from its scope's dedicated key
/// slot, then the Deployment's hosted supply.
async fn resolve_explicit_keyed(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    acting: Id,
    personal_allowed: bool,
    space_allowed: bool,
    provider: WebSearchProviderKind,
) -> Option<ResolvedClientSearch> {
    let base_url = match provider {
        WebSearchProviderKind::Tavily => TAVILY_DEFAULT_BASE_URL,
        WebSearchProviderKind::Brave => BRAVE_DEFAULT_BASE_URL,
        _ => return None,
    };
    if personal_allowed
        && let Some(api_key) = dedicated_key(
            secrets,
            Some(acting),
            scope.personal_config.as_ref(),
            provider,
        )
        .await
    {
        return Some(dedicated_supply(
            provider,
            base_url.to_owned(),
            api_key,
            ProviderScope::Personal,
        ));
    }
    if space_allowed
        && let Some(api_key) =
            dedicated_key(secrets, None, scope.space_config.as_ref(), provider).await
    {
        return Some(dedicated_supply(
            provider,
            base_url.to_owned(),
            api_key,
            ProviderScope::Space,
        ));
    }
    resolve_deployment_search(delegated, Some(provider)).await
}

/// Resolves an explicit SearXNG supply. SearXNG is keyless: its base URL comes
/// from the effective stored configuration.
async fn resolve_explicit_searxng(
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    personal_allowed: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
) -> Option<ResolvedClientSearch> {
    if effective_scope == WebSearchScope::Deployment {
        return resolve_deployment_search(delegated, Some(WebSearchProviderKind::Searxng)).await;
    }
    let base_url = config.base_url.as_deref()?.trim().to_owned();
    let scope = match effective_scope {
        WebSearchScope::Personal if personal_allowed => ProviderScope::Personal,
        WebSearchScope::Personal => return None,
        WebSearchScope::Space | WebSearchScope::Default => ProviderScope::Space,
        WebSearchScope::Deployment => return None,
    };
    Some(dedicated_supply(
        WebSearchProviderKind::Searxng,
        base_url,
        String::new(),
        scope,
    ))
}

/// Returns the sentence a Run with no search source carries.
fn no_search_note(config: &StoredWebSearchConfig, can_configure: bool) -> String {
    let base = if can_configure {
        NO_SEARCH_CAN_CONFIGURE_NOTE
    } else {
        NO_SEARCH_ASK_ADMIN_NOTE
    };
    if config.names_provider() {
        let backend = provider_label(config.provider);
        let missing = match config.provider {
            WebSearchProviderKind::Searxng => "has no usable base URL",
            _ => "has no usable API key",
        };
        format!("The configured {backend} web search backend {missing}. {base}")
    } else {
        base.to_owned()
    }
}

/// The sentence a Run reads when it has no web search source and its User can
/// connect one in Settings.
pub(crate) const NO_SEARCH_CAN_CONFIGURE_NOTE: &str = "No web search source is connected for this Run, so there is no live web search and you \
     cannot browse the web. Never invent URLs or cite sources you did not read. If the User \
     needs current web information, say that web search is not connected yet and call \
     present_action with target {\"kind\":\"settings\",\"section\":\"models\"} so they can \
     connect a Search backend or a DeepSeek Provider.";

/// The sentence a Run reads when its User cannot configure web search here.
pub(crate) const NO_SEARCH_ASK_ADMIN_NOTE: &str = "No web search source is connected for this Space, so there is no live web search and you \
     cannot browse the web. Never invent URLs or cite sources you did not read. If the User \
     needs current web information, say that a Space Admin must enable web search in Settings \
     -> Models.";

/// The human-readable name of one dedicated backend.
#[must_use]
pub(crate) fn provider_label(provider: WebSearchProviderKind) -> &'static str {
    match provider {
        WebSearchProviderKind::Auto => "Automatic",
        WebSearchProviderKind::DeepSeek => "DeepSeek Search",
        WebSearchProviderKind::Tavily => "Tavily",
        WebSearchProviderKind::Brave => "Brave Search",
        WebSearchProviderKind::Searxng => "SearXNG",
    }
}

/// Which scope's stored configuration took effect for one Run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebSearchScope {
    /// The acting User's own configuration in their solo container.
    Personal,
    /// The Space's configuration.
    Space,
    /// The Deployment's hosted configuration.
    Deployment,
    /// No scope stored a configuration, so automatic defaults apply.
    Default,
}

/// Resolves the web search configuration one Run container uses.
///
/// A Personal configuration applies only in the owner's own solo container
/// and only while the Space allows Personal Providers. A shared container
/// never reads any User's Personal configuration. Otherwise the Space's
/// configuration wins over the Deployment's, and an absent one reads as
/// automatic mode.
#[must_use]
pub(crate) fn effective_web_search(
    state: &State,
    acting: Id,
    solo: bool,
    deployment: Option<&WebSearchConfigView>,
) -> (StoredWebSearchConfig, WebSearchScope) {
    if solo
        && state.allow_personal_providers()
        && let Some(config) = state.user_web_search(&acting)
    {
        return (config.clone(), WebSearchScope::Personal);
    }
    if let Some(config) = state.space_web_search() {
        return (config, WebSearchScope::Space);
    }
    if let Some(view) = deployment
        && (view.mode != WebSearchMode::Auto
            || view.provider != WebSearchProviderKind::Auto
            || view.has_api_key)
    {
        return (
            StoredWebSearchConfig {
                mode: view.mode,
                provider: view.provider,
                base_url: view.base_url.clone(),
                price_per_1k_micro_usd: view.price_per_1k_micro_usd,
            },
            WebSearchScope::Deployment,
        );
    }
    (StoredWebSearchConfig::default(), WebSearchScope::Default)
}

/// Whether the acting User can change a web search configuration themselves.
///
/// An Admin always can. A Member can when the Space allows Personal Providers
/// and the Run's container is the Member's own solo one.
#[must_use]
pub(crate) fn can_user_configure_search(state: &State, acting: Id, solo: bool) -> bool {
    let admin = state.user(&acting).is_some_and(|user| user.is_admin());
    admin || (state.allow_personal_providers() && solo)
}

/// Whether a capability can be activated as vendor-native search.
///
/// A separate-API Provider (Kimi) is never injected into the Model loop: it
/// would need a recursive tool call or an unverified endpoint.
fn native_usable(capability: NativeSearchCapability, blocked: bool) -> bool {
    !blocked
        && capability.supports_search
        && capability.strategy != NativeSearchStrategy::SeparateApi
}

/// Decides one Model step's web tools from the effective configuration.
///
/// `client_search` is the dedicated search supply this container may use, or
/// `None` when no key or hosted backend resolved. `can_configure` says whether
/// the acting User can open Settings -> Models themselves.
#[must_use]
pub(crate) fn plan_step_web_tools(
    config: &StoredWebSearchConfig,
    capability: NativeSearchCapability,
    client_search: Option<ClientSearchSource>,
    native_blocked: bool,
    can_configure: bool,
) -> WebToolPlan {
    if config.mode == WebSearchMode::Off {
        return WebToolPlan::default();
    }
    let native = native_usable(capability, native_blocked);
    let client_available = client_search.is_some();
    let explicit_provider = config.names_provider();

    let use_native = match config.mode {
        WebSearchMode::Off => false,
        WebSearchMode::PreferNative => native,
        WebSearchMode::Auto => {
            if explicit_provider {
                // An explicit search backend is a privacy and cost choice the
                // User made: never bypass it with the Model's own search.
                false
            } else if native && capability.per_call_cost == NativeSearchCost::Free {
                // Free vendor-native search (DeepSeek) costs nothing per call.
                true
            } else if client_available {
                // A cheap dedicated backend beats a paid native search, and is
                // the only supply when the Model has no native search.
                false
            } else {
                native
            }
        }
    };

    if use_native {
        let spec = NativeWebSearchSpec {
            enable_search: true,
            enable_fetch: capability.supports_fetch,
            max_uses: NATIVE_WEB_SEARCH_MAX_USES,
        };
        // A vendor-native fetch needs no built-in page reader; every other
        // vendor still gets the safe built-in `web_fetch`.
        WebToolPlan {
            native_web_search: Some(spec),
            offer_web_search: false,
            offer_web_fetch: !capability.supports_fetch,
            client_search: None,
            note: None,
        }
    } else if let Some(source) = client_search {
        WebToolPlan {
            native_web_search: None,
            offer_web_search: true,
            offer_web_fetch: true,
            client_search: Some(source),
            note: None,
        }
    } else {
        // No search supply at all: keep the free built-in page reader and tell
        // the Model the truth in one line.
        WebToolPlan {
            native_web_search: None,
            offer_web_search: false,
            offer_web_fetch: true,
            client_search: None,
            note: Some(no_search_note(config, can_configure)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(mode: WebSearchMode, provider: WebSearchProviderKind) -> StoredWebSearchConfig {
        StoredWebSearchConfig {
            mode,
            provider,
            base_url: None,
            price_per_1k_micro_usd: None,
        }
    }

    fn capability(
        supports_search: bool,
        supports_fetch: bool,
        cost: NativeSearchCost,
        strategy: NativeSearchStrategy,
    ) -> NativeSearchCapability {
        NativeSearchCapability {
            supports_search,
            supports_fetch,
            per_call_cost: cost,
            strategy,
        }
    }

    fn deepseek() -> NativeSearchCapability {
        capability(
            true,
            true,
            NativeSearchCost::Free,
            NativeSearchStrategy::ServerTools,
        )
    }

    fn dedicated(provider: WebSearchProviderKind, scope: ProviderScope) -> ClientSearchSource {
        ClientSearchSource::Dedicated { provider, scope }
    }

    fn deployment(provider: WebSearchProviderKind) -> ClientSearchSource {
        ClientSearchSource::Deployment { provider }
    }

    fn openai() -> NativeSearchCapability {
        capability(
            true,
            false,
            NativeSearchCost::Paid,
            NativeSearchStrategy::ServerTools,
        )
    }

    #[test]
    fn off_turns_off_both_built_in_web_tools() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Off, WebSearchProviderKind::Auto),
            deepseek(),
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        assert_eq!(plan, WebToolPlan::default());
        assert!(!plan.offer_web_search && !plan.offer_web_fetch);
    }

    #[test]
    fn free_native_search_wins_in_automatic_mode() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            deepseek(),
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        let spec = plan.native_web_search.expect("native search");
        assert!(spec.enable_search && spec.enable_fetch);
        assert!(!plan.offer_web_search, "never two search supplies");
        assert!(!plan.offer_web_fetch, "DeepSeek reads URLs natively");
        assert!(plan.note.is_none());
    }

    #[test]
    fn paid_native_search_yields_to_a_cheap_client_supply() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            openai(),
            Some(deployment(WebSearchProviderKind::DeepSeek)),
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(plan.offer_web_search && plan.offer_web_fetch);
        assert_eq!(
            plan.client_search,
            Some(deployment(WebSearchProviderKind::DeepSeek))
        );
    }

    #[test]
    fn paid_native_search_is_used_when_no_client_supply_exists() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            openai(),
            None,
            false,
            true,
        );
        let spec = plan.native_web_search.expect("native search");
        assert!(spec.enable_search);
        assert!(!spec.enable_fetch, "OpenAI has no native fetch");
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch, "built-in fetch fills the gap");
    }

    #[test]
    fn explicit_provider_is_respected_even_before_native_search() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::DeepSeek),
            deepseek(),
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(plan.offer_web_search && plan.offer_web_fetch);
    }

    #[test]
    fn every_explicit_provider_is_respected_before_native_search() {
        for provider in [
            WebSearchProviderKind::DeepSeek,
            WebSearchProviderKind::Tavily,
            WebSearchProviderKind::Brave,
            WebSearchProviderKind::Searxng,
        ] {
            let source = dedicated(provider, ProviderScope::Space);
            let plan = plan_step_web_tools(
                &config(WebSearchMode::Auto, provider),
                deepseek(),
                Some(source.clone()),
                false,
                true,
            );
            assert!(plan.native_web_search.is_none(), "{provider:?}");
            assert!(
                plan.offer_web_search && plan.offer_web_fetch,
                "{provider:?}"
            );
            assert_eq!(plan.client_search, Some(source));
        }
    }

    #[test]
    fn an_unusable_explicit_provider_never_falls_back_to_native_search() {
        for provider in [
            WebSearchProviderKind::DeepSeek,
            WebSearchProviderKind::Tavily,
            WebSearchProviderKind::Brave,
            WebSearchProviderKind::Searxng,
        ] {
            let plan = plan_step_web_tools(
                &config(WebSearchMode::Auto, provider),
                deepseek(),
                None,
                false,
                true,
            );
            assert!(plan.native_web_search.is_none(), "{provider:?}");
            assert!(!plan.offer_web_search, "{provider:?}");
            let note = plan.note.expect("a note explains the missing search");
            assert!(
                note.contains(provider_label(provider)),
                "{provider:?}: {note}"
            );
            if provider == WebSearchProviderKind::Searxng {
                assert!(note.contains("base URL"), "{note}");
                assert!(!note.contains("API key"), "{note}");
            } else {
                assert!(note.contains("API key"), "{note}");
            }
        }
    }

    #[test]
    fn search_backends_and_prices_map_from_the_provider_kind() {
        assert_eq!(
            search_backend(WebSearchProviderKind::Auto),
            SearchBackend::DeepSeek
        );
        assert_eq!(
            search_backend(WebSearchProviderKind::DeepSeek),
            SearchBackend::DeepSeek
        );
        assert_eq!(
            search_backend(WebSearchProviderKind::Tavily),
            SearchBackend::Tavily
        );
        assert_eq!(
            search_backend(WebSearchProviderKind::Brave),
            SearchBackend::Brave
        );
        assert_eq!(
            search_backend(WebSearchProviderKind::Searxng),
            SearchBackend::Searxng
        );
        assert_eq!(
            search_price_per_1k_micro_usd(WebSearchProviderKind::DeepSeek),
            DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD
        );
        for provider in [
            WebSearchProviderKind::Tavily,
            WebSearchProviderKind::Brave,
            WebSearchProviderKind::Searxng,
        ] {
            assert_eq!(search_price_per_1k_micro_usd(provider), 0, "{provider:?}");
        }
    }

    #[test]
    fn a_resolved_source_carries_its_provider_and_redacts_the_key() {
        let resolved = ResolvedClientSearch {
            provider: WebSearchProviderKind::Searxng,
            base_url: "https://searxng.example".to_owned(),
            api_key: "sk-secret-sentinel".to_owned(),
            provider_id: Id::new(),
            provider_name: "SearXNG".to_owned(),
            scope: ProviderScope::Space,
            price_per_1k_micro_usd: 0,
        };
        assert_eq!(
            resolved.source(),
            ClientSearchSource::Dedicated {
                provider: WebSearchProviderKind::Searxng,
                scope: ProviderScope::Space,
            }
        );
        let debug = format!("{resolved:?}");
        assert!(debug.contains("Searxng"));
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains("sk-secret-sentinel"));

        let hosted = ResolvedClientSearch {
            scope: ProviderScope::Deployment,
            provider: WebSearchProviderKind::Tavily,
            api_key: String::new(),
            ..resolved
        };
        assert_eq!(
            hosted.source(),
            ClientSearchSource::Deployment {
                provider: WebSearchProviderKind::Tavily,
            }
        );
    }

    #[test]
    fn an_unusable_explicit_provider_explains_the_truth() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::DeepSeek),
            deepseek(),
            None,
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
        let note = plan.note.expect("a note explains the missing search");
        assert!(note.contains("DeepSeek Search"));
        assert!(note.contains("present_action"));
    }

    #[test]
    fn a_member_without_config_authority_is_told_to_ask_an_admin() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            capability(
                false,
                false,
                NativeSearchCost::Free,
                NativeSearchStrategy::Unsupported,
            ),
            None,
            false,
            false,
        );
        let note = plan.note.expect("a note explains the missing search");
        assert!(note.contains("Admin"));
        assert!(!note.contains("present_action"));
    }

    #[test]
    fn prefer_native_uses_native_when_available_and_falls_back_otherwise() {
        let native = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            openai(),
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Personal,
            )),
            false,
            true,
        );
        assert!(native.native_web_search.is_some());
        let fallback = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            openai(),
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Personal,
            )),
            true,
            true,
        );
        assert!(fallback.native_web_search.is_none());
        assert!(fallback.offer_web_search);
    }

    #[test]
    fn prefer_native_without_any_search_source_keeps_fetch_and_explains_the_gap() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            NativeSearchCapability::default(),
            None,
            false,
            false,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
        assert!(
            plan.note
                .expect("a note explains the missing search")
                .contains("Admin")
        );
    }

    #[test]
    fn a_kimi_separate_api_never_enters_the_model_loop() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            capability(
                true,
                false,
                NativeSearchCost::Paid,
                NativeSearchStrategy::SeparateApi,
            ),
            None,
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
    }

    #[test]
    fn a_blocked_provider_falls_back_to_the_built_in_tools() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            deepseek(),
            None,
            true,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
    }

    #[test]
    fn personal_configuration_applies_only_in_the_owners_solo_container() {
        let user = Id::new();
        let personal = config(WebSearchMode::Off, WebSearchProviderKind::DeepSeek);
        let space = config(WebSearchMode::Auto, WebSearchProviderKind::Auto);
        let mut state = State::default();
        state.allow_personal_providers_setting = Some(true);
        state.user_web_search.insert(user, personal.clone());
        state.space_web_search = Some(space.clone());

        assert_eq!(
            effective_web_search(&state, user, true, None),
            (personal, WebSearchScope::Personal)
        );
        assert_eq!(
            effective_web_search(&state, user, false, None),
            (space, WebSearchScope::Space)
        );
    }

    #[test]
    fn shared_scope_does_not_even_snapshot_a_personal_provider() {
        let user = Id::new();
        let provider = ProviderView {
            id: Id::new(),
            protocol: "chat_completions".to_owned(),
            base_url: "https://api.deepseek.com".to_owned(),
            vendor: Some("deepseek".to_owned()),
            metadata_vendor: None,
            discovery_mode: None,
            owner: Some(user),
            scope: ProviderScope::Personal,
            name: None,
            enabled: None,
        };
        let mut state = State::default();
        state.providers.insert(provider.id, provider);

        assert!(
            ClientSearchScope::from_state(&state, user, true)
                .personal_provider
                .is_some()
        );
        assert!(
            ClientSearchScope::from_state(&state, user, false)
                .personal_provider
                .is_none()
        );
    }
}
