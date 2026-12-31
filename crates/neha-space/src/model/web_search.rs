//! Single-active web tool routing for one Model step.
//!
//! Every Model step is offered exactly one search supply: the current Model's
//! vendor-native search inside the request, an auxiliary native search call on
//! the Run's active DeepSeek Model Provider through the built-in `web_search`
//! tool, or the Space's own `web_search` tool backed by a dedicated search API.
//! These never appear together. `web_fetch` is orthogonal: it is kept whenever
//! the active supply cannot read a URL itself, and turned off only in explicit
//! offline mode.

use std::sync::Arc;

use neha::id::Id;
use neha::model::{NativeWebSearchSpec, WebSearchUnavailable};
use neha::surface::{
    StoredWebSearchConfig, WebSearchConfigView, WebSearchMode, WebSearchProviderKind,
};
use neha::usage::{DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD, ProviderScope};
use neha_model_client::web::{
    NativeSearchCapability, NativeSearchCost, NativeSearchStrategy, SearchBackend,
};
use neha_record::billing::{DelegatedModels, DeploymentWebSearchSupply};
use neha_record::state::{ProviderView, State, StateCollections as _};

/// The most vendor-native web calls one reply may make.
pub(crate) const NATIVE_WEB_SEARCH_MAX_USES: u32 = 6;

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
    /// Auxiliary native search call executed on the Run's active DeepSeek Model
    /// Provider (never mixed into the main conversation's `tools` array).
    ModelNativeAux {
        /// The Provider scope of the Run's active Model Provider.
        scope: ProviderScope,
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
    /// Structured reason why live web search is unavailable for this Run (when
    /// web search is not explicitly turned off), so `neha-bot` builds role-
    /// and capability-scoped prompt guidance in one place.
    pub unavailable: Option<WebSearchUnavailable>,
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

/// The client search supply one resolution selected.
pub(crate) enum ClientSearchResolution {
    /// A hosted Deployment supply admitted for planning, without its key.
    Hosted(DeploymentWebSearchSupply),
    /// A supply with its transient key, ready to run.
    Resolved(ResolvedClientSearch),
}

impl ClientSearchResolution {
    /// The routing source this supply stands for.
    #[must_use]
    pub(crate) fn source(&self) -> ClientSearchSource {
        match self {
            Self::Hosted(supply) => ClientSearchSource::Deployment {
                provider: supply.provider,
            },
            Self::Resolved(resolved) => resolved.source(),
        }
    }

    /// Whether this supply is in its client-local cooldown window.
    fn is_cooling_down(&self, model: &neha_model_client::ModelClient) -> bool {
        match self {
            Self::Hosted(supply) => {
                provider_is_cooling_down(model, supply.provider, &supply.base_url)
            }
            Self::Resolved(resolved) => {
                provider_is_cooling_down(model, resolved.provider, &resolved.base_url)
            }
        }
    }

    /// The fully resolved supply, when this resolution carries its key.
    #[must_use]
    pub(crate) fn into_resolved(self) -> Option<ResolvedClientSearch> {
        match self {
            Self::Hosted(_) => None,
            Self::Resolved(resolved) => Some(resolved),
        }
    }
}

impl From<ResolvedClientSearch> for ClientSearchResolution {
    fn from(resolved: ResolvedClientSearch) -> Self {
        Self::Resolved(resolved)
    }
}

/// What a caller needs from one client search resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientSearchPurpose {
    /// Planning one Model step: a hosted Deployment supply is returned without
    /// opening its key.
    Plan,
    /// Executing one call: every supply carries its transient key.
    Execute,
    /// A diagnostic Test: like `Execute`, but Automatic candidates are tried
    /// even while cooling down.
    Test,
}

impl ClientSearchPurpose {
    fn respects_cooldown(self) -> bool {
        self != Self::Test
    }

    fn opens_hosted_key(self) -> bool {
        self != Self::Plan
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

/// Whether one acting User in one container may reuse a Personal web search
/// configuration or Personal DeepSeek Provider under `effective_scope`.
#[must_use]
fn allows_personal_search(
    solo: bool,
    allow_personal_providers: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
) -> bool {
    solo && allow_personal_providers
        && match effective_scope {
            // A Space that saved only the default Automatic configuration did
            // not choose a provider; its solo owner may still reuse a
            // Personal DeepSeek Provider.
            WebSearchScope::Space => !config.names_provider(),
            WebSearchScope::Personal | WebSearchScope::Default | WebSearchScope::Deployment => true,
        }
}

impl ClientSearchScope {
    /// Snapshots the reusable DeepSeek Providers permitted for one resolved
    /// container scope.
    #[must_use]
    pub(crate) fn for_effective(
        state: &State,
        acting: Id,
        solo: bool,
        effective_scope: WebSearchScope,
        config: &StoredWebSearchConfig,
    ) -> Self {
        let include_personal = allows_personal_search(
            solo,
            state.allow_personal_providers(),
            effective_scope,
            config,
        );
        Self::from_state(state, acting, include_personal)
    }

    /// Snapshots the reusable DeepSeek Providers for one acting User.
    #[must_use]
    fn from_state(state: &State, acting: Id, include_personal: bool) -> Self {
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

/// Whether a resolved backend is inside its client-local cooldown window.
fn provider_is_cooling_down(
    model: &neha_model_client::ModelClient,
    provider: WebSearchProviderKind,
    base_url: &str,
) -> bool {
    model.is_search_cooling_down(search_backend(provider), base_url)
}

/// Builds a supply paid by a dedicated Space or Personal key slot.
fn dedicated_supply(
    provider: WebSearchProviderKind,
    base_url: String,
    api_key: String,
    scope: ProviderScope,
) -> ClientSearchResolution {
    ClientSearchResolution::Resolved(ResolvedClientSearch {
        provider,
        base_url,
        api_key,
        provider_id: dedicated_search_provider_id(scope),
        provider_name: provider_label(provider).to_owned(),
        scope,
        price_per_1k_micro_usd: search_price_per_1k_micro_usd(provider),
    })
}

/// Builds a DeepSeek supply from a reused same-scope Model Provider key.
fn provider_supply(
    base_url: String,
    api_key: String,
    scope: ProviderScope,
    provider_id: Id,
) -> ClientSearchResolution {
    ClientSearchResolution::Resolved(ResolvedClientSearch {
        provider: WebSearchProviderKind::DeepSeek,
        base_url,
        api_key,
        provider_id,
        provider_name: provider_label(WebSearchProviderKind::DeepSeek).to_owned(),
        scope,
        price_per_1k_micro_usd: DEEPSEEK_SEARCH_PRICE_PER_1K_MICRO_USD,
    })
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
    subject: Option<String>,
    expected: Option<WebSearchProviderKind>,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
    let (space_id, delegated) = delegated?;
    if !purpose.opens_hosted_key() {
        let supply = delegated
            .web_search_supply(space_id, subject)
            .await
            .ok()
            .flatten()?;
        if expected.is_some_and(|expected| expected != supply.provider) {
            return None;
        }
        return Some(ClientSearchResolution::Hosted(supply));
    }
    let runtime = delegated
        .resolve_web_search_runtime(space_id, subject)
        .await
        .ok()
        .flatten()?;
    Some(deployment_supply(runtime, expected)?.into())
}

/// Resolves the dedicated client search supply one container may use.
///
/// The order is the acting User's own scope in their solo container, then the
/// Space's, then the Deployment's. A dedicated Search key takes precedence
/// over reusing a same-scope DeepSeek Model Provider key, and a shared
/// container never reads any Personal key or Personal Provider. An explicit
/// provider is never replaced by another backend; for Automatic, a candidate
/// already cooling down after a provider failure is skipped.
///
/// A planning resolution returns a hosted Deployment backend without opening
/// its sealed key; execution opens the transient key. Admission and cooldowns
/// are decided afresh for every call.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resolve_client_search(
    model: &neha_model_client::ModelClient,
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    subject: Option<String>,
    acting: Id,
    solo: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
    let personal_allowed = allows_personal_search(
        solo,
        scope.allow_personal_providers,
        effective_scope,
        config,
    );
    if effective_scope == WebSearchScope::Deployment {
        // The Deployment backend is an inherited hosted fallback, never a
        // local choice: reuse the local DeepSeek Providers first so a hosted
        // backend never overrides a Space's or Person's own DeepSeek key.
        return resolve_automatic_search(
            model,
            scope,
            secrets,
            delegated,
            subject,
            acting,
            personal_allowed,
            config.names_provider().then_some(config.provider),
            purpose,
        )
        .await;
    }
    match config.provider {
        WebSearchProviderKind::Auto => {
            resolve_automatic_search(
                model,
                scope,
                secrets,
                delegated,
                subject,
                acting,
                personal_allowed,
                None,
                purpose,
            )
            .await
        }
        WebSearchProviderKind::DeepSeek => {
            resolve_explicit_deepseek(
                scope,
                secrets,
                delegated,
                subject,
                acting,
                personal_allowed,
                purpose,
            )
            .await
        }
        WebSearchProviderKind::Tavily | WebSearchProviderKind::Brave => {
            resolve_explicit_keyed(
                scope,
                secrets,
                delegated,
                subject,
                acting,
                personal_allowed,
                config.provider,
                purpose,
            )
            .await
        }
        WebSearchProviderKind::Searxng => {
            resolve_explicit_searxng(
                delegated,
                subject,
                personal_allowed,
                effective_scope,
                config,
                purpose,
            )
            .await
        }
    }
}

/// Resolves an Automatic supply: DeepSeek reuse first, then the Deployment's
/// hosted runtime. A candidate in cooldown is skipped.
#[allow(clippy::too_many_arguments)]
async fn resolve_automatic_search(
    model: &neha_model_client::ModelClient,
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    subject: Option<String>,
    acting: Id,
    personal_allowed: bool,
    deployment_expected: Option<WebSearchProviderKind>,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
    use WebSearchProviderKind::DeepSeek;

    let respect_cooldown = purpose.respects_cooldown();
    if personal_allowed {
        if let Some(api_key) = dedicated_key(
            secrets,
            Some(acting),
            scope.personal_config.as_ref(),
            DeepSeek,
        )
        .await
            && !(respect_cooldown
                && provider_is_cooling_down(model, DeepSeek, DEEPSEEK_DEFAULT_BASE_URL))
        {
            return Some(dedicated_supply(
                DeepSeek,
                DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
                api_key,
                ProviderScope::Personal,
            ));
        }
        if let Some(provider) = scope.personal_provider.as_ref()
            && !(respect_cooldown && provider_is_cooling_down(model, DeepSeek, &provider.base_url))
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
    if let Some(api_key) = dedicated_key(secrets, None, scope.space_config.as_ref(), DeepSeek).await
        && !(respect_cooldown
            && provider_is_cooling_down(model, DeepSeek, DEEPSEEK_DEFAULT_BASE_URL))
    {
        return Some(dedicated_supply(
            DeepSeek,
            DEEPSEEK_DEFAULT_BASE_URL.to_owned(),
            api_key,
            ProviderScope::Space,
        ));
    }
    if let Some(provider) = scope.space_provider.as_ref()
        && !(respect_cooldown && provider_is_cooling_down(model, DeepSeek, &provider.base_url))
        && let Ok(api_key) = secrets.provider_key(provider.id).await
    {
        return Some(provider_supply(
            provider.base_url.clone(),
            api_key,
            ProviderScope::Space,
            provider.id,
        ));
    }
    let resolved =
        resolve_deployment_search(delegated, subject, deployment_expected, purpose).await?;
    if respect_cooldown && resolved.is_cooling_down(model) {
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
    subject: Option<String>,
    acting: Id,
    personal_allowed: bool,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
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
    if let Some(api_key) = dedicated_key(secrets, None, scope.space_config.as_ref(), DeepSeek).await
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
    resolve_deployment_search(delegated, subject, Some(DeepSeek), purpose).await
}

/// Resolves an explicit Tavily or Brave supply from its scope's dedicated key
/// slot, then the Deployment's hosted supply.
#[allow(clippy::too_many_arguments)]
async fn resolve_explicit_keyed(
    scope: &ClientSearchScope,
    secrets: &crate::secrets::Secrets,
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    subject: Option<String>,
    acting: Id,
    personal_allowed: bool,
    provider: WebSearchProviderKind,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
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
    if let Some(api_key) = dedicated_key(secrets, None, scope.space_config.as_ref(), provider).await
    {
        return Some(dedicated_supply(
            provider,
            base_url.to_owned(),
            api_key,
            ProviderScope::Space,
        ));
    }
    resolve_deployment_search(delegated, subject, Some(provider), purpose).await
}

/// Resolves an explicit SearXNG supply. SearXNG is keyless: its base URL comes
/// from the effective stored configuration.
async fn resolve_explicit_searxng(
    delegated: Option<(Id, &Arc<dyn DelegatedModels>)>,
    subject: Option<String>,
    personal_allowed: bool,
    effective_scope: WebSearchScope,
    config: &StoredWebSearchConfig,
    purpose: ClientSearchPurpose,
) -> Option<ClientSearchResolution> {
    if effective_scope == WebSearchScope::Deployment {
        return resolve_deployment_search(
            delegated,
            subject,
            Some(WebSearchProviderKind::Searxng),
            purpose,
        )
        .await;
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

/// The human-readable name of one dedicated backend.
#[must_use]
pub(crate) const fn provider_label(provider: WebSearchProviderKind) -> &'static str {
    provider.label()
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
/// A separate-API Provider is never injected into the Model loop as a server
/// tool: it either runs as an auxiliary call (DeepSeek) or stays unsupported
/// (Kimi).
fn native_usable(capability: NativeSearchCapability, blocked: bool) -> bool {
    !blocked
        && capability.supports_search
        && capability.strategy != NativeSearchStrategy::SeparateApi
}

/// Whether a capability can run an auxiliary native search through the built-in
/// `web_search` tool.
///
/// Only a free separate-API Provider (DeepSeek) qualifies. The auxiliary call
/// never mixes into the main conversation's `tools` array, while a paid
/// separate-API Provider (Kimi) stays unsupported.
fn native_aux_usable(capability: NativeSearchCapability, blocked: bool) -> bool {
    !blocked
        && capability.supports_search
        && capability.per_call_cost == NativeSearchCost::Free
        && capability.strategy == NativeSearchStrategy::SeparateApi
}

/// Whether a resolved configuration names a local provider itself.
///
/// Only a Space or Personal configuration that names a dedicated backend is a
/// local privacy and cost choice that outweighs the Model's own `$0` native
/// or auxiliary search. A backend inherited from the Deployment is a hosted
/// fallback and never suppresses the Model's free native search.
fn explicit_local_provider(config: &StoredWebSearchConfig, scope: WebSearchScope) -> bool {
    config.names_provider() && matches!(scope, WebSearchScope::Personal | WebSearchScope::Space)
}

/// Decides one Model step's web tools from the effective configuration.
///
/// `client_search` is the dedicated search supply this container may use, or
/// `None` when no key or hosted backend resolved. `model_scope` is the Provider
/// scope of the Run's active Model Provider, which pays for an auxiliary native
/// call. `native_blocked` covers both a remembered native refusal and an
/// auxiliary call in its cooldown window. `can_configure` says whether the
/// acting User can open Settings -> Models themselves. `scope` says where the
/// effective configuration came from: a Deployment backend inherited by a
/// Space does not override the Model's own free native or auxiliary search.
#[must_use]
pub(crate) fn plan_step_web_tools(
    config: &StoredWebSearchConfig,
    scope: WebSearchScope,
    capability: NativeSearchCapability,
    model_scope: ProviderScope,
    client_search: Option<ClientSearchSource>,
    native_blocked: bool,
    can_configure: bool,
) -> WebToolPlan {
    if config.mode == WebSearchMode::Off {
        return WebToolPlan::default();
    }
    let native = native_usable(capability, native_blocked);
    let aux = native_aux_usable(capability, native_blocked);
    let explicit_provider = explicit_local_provider(config, scope);
    // PreferNative always tries the Model first. Automatic prefers it when the
    // User named no explicit local backend and the Model's search is free or
    // no client supply exists: a cheap client backend still beats paid native
    // search.
    let prefer_model = config.mode == WebSearchMode::PreferNative
        || (!explicit_provider
            && (capability.per_call_cost == NativeSearchCost::Free || client_search.is_none()));

    if prefer_model && native {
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
            unavailable: None,
        }
    } else {
        // The built-in `web_search` tool routes to an auxiliary native call on
        // the Run's active DeepSeek Model Provider; the main request keeps
        // every client tool and adds no server-side search entries.
        let client_search = if prefer_model && aux {
            Some(ClientSearchSource::ModelNativeAux { scope: model_scope })
        } else {
            client_search
        };
        if let Some(source) = client_search {
            WebToolPlan {
                native_web_search: None,
                offer_web_search: true,
                offer_web_fetch: true,
                client_search: Some(source),
                unavailable: None,
            }
        } else {
            // No search supply at all: keep the free built-in page reader and
            // pass the structured gap so the prompt builder renders role- and
            // capability-scoped guidance.
            WebToolPlan {
                native_web_search: None,
                offer_web_search: false,
                offer_web_fetch: true,
                client_search: None,
                unavailable: Some(WebSearchUnavailable {
                    missing_provider: (scope != WebSearchScope::Deployment
                        && config.names_provider())
                    .then_some(config.provider),
                    can_configure,
                }),
            }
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
            false,
            NativeSearchCost::Free,
            NativeSearchStrategy::SeparateApi,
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
            WebSearchScope::Default,
            deepseek(),
            ProviderScope::Space,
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
    fn deepseek_auxiliary_search_wins_in_automatic_mode() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            deepseek(),
            ProviderScope::Personal,
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(plan.offer_web_search && plan.offer_web_fetch);
        assert_eq!(
            plan.client_search,
            Some(ClientSearchSource::ModelNativeAux {
                scope: ProviderScope::Personal,
            })
        );
        assert!(plan.unavailable.is_none());
    }

    #[test]
    fn paid_native_search_yields_to_a_cheap_client_supply() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            openai(),
            ProviderScope::Space,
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
            WebSearchScope::Default,
            openai(),
            ProviderScope::Space,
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
            WebSearchScope::Space,
            deepseek(),
            ProviderScope::Space,
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(plan.offer_web_search && plan.offer_web_fetch);
        assert_eq!(
            plan.client_search,
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            ))
        );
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
                WebSearchScope::Space,
                deepseek(),
                ProviderScope::Space,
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
                WebSearchScope::Space,
                deepseek(),
                ProviderScope::Space,
                None,
                false,
                true,
            );
            assert!(plan.native_web_search.is_none(), "{provider:?}");
            assert!(!plan.offer_web_search, "{provider:?}");
            assert_eq!(
                plan.unavailable,
                Some(WebSearchUnavailable {
                    missing_provider: Some(provider),
                    can_configure: true,
                }),
                "{provider:?}"
            );
        }
    }

    #[test]
    fn an_inherited_deployment_provider_never_suppresses_free_auxiliary_search() {
        for provider in [
            WebSearchProviderKind::Tavily,
            WebSearchProviderKind::Brave,
            WebSearchProviderKind::Searxng,
            WebSearchProviderKind::DeepSeek,
        ] {
            let plan = plan_step_web_tools(
                &config(WebSearchMode::Auto, provider),
                WebSearchScope::Deployment,
                deepseek(),
                ProviderScope::Space,
                Some(deployment(provider)),
                false,
                true,
            );
            assert!(plan.native_web_search.is_none(), "{provider:?}");
            assert!(
                plan.offer_web_search && plan.offer_web_fetch,
                "{provider:?}"
            );
            assert_eq!(
                plan.client_search,
                Some(ClientSearchSource::ModelNativeAux {
                    scope: ProviderScope::Space,
                }),
                "the Model's free auxiliary search wins: {provider:?}"
            );
        }
    }

    #[test]
    fn an_unavailable_inherited_deployment_falls_back_to_paid_native_search() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Searxng),
            WebSearchScope::Deployment,
            openai(),
            ProviderScope::Space,
            None,
            false,
            true,
        );
        let spec = plan.native_web_search.expect("paid native search is used");
        assert!(spec.enable_search && !spec.enable_fetch);
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch, "built-in fetch fills the gap");
    }

    #[test]
    fn an_unavailable_inherited_deployment_does_not_blame_a_local_key() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Tavily),
            WebSearchScope::Deployment,
            NativeSearchCapability::default(),
            ProviderScope::Space,
            None,
            false,
            false,
        );
        assert_eq!(
            plan.unavailable,
            Some(WebSearchUnavailable {
                // The inherited Deployment gap is not a missing local key; the
                // prompt names a provider only for a local explicit backend.
                missing_provider: None,
                can_configure: false,
            })
        );
    }

    #[test]
    fn an_explicit_local_provider_still_suppresses_free_auxiliary_search() {
        for scope in [WebSearchScope::Space, WebSearchScope::Personal] {
            let source = dedicated(WebSearchProviderKind::Searxng, ProviderScope::Space);
            let plan = plan_step_web_tools(
                &config(WebSearchMode::Auto, WebSearchProviderKind::Searxng),
                scope,
                deepseek(),
                ProviderScope::Space,
                Some(source.clone()),
                false,
                true,
            );
            assert!(
                plan.native_web_search.is_none(),
                "an explicit local backend is respected: {scope:?}"
            );
            assert!(plan.offer_web_search && plan.offer_web_fetch);
            assert_eq!(plan.client_search, Some(source), "{scope:?}");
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
            WebSearchScope::Space,
            deepseek(),
            ProviderScope::Space,
            None,
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
        assert_eq!(
            plan.unavailable,
            Some(WebSearchUnavailable {
                missing_provider: Some(WebSearchProviderKind::DeepSeek),
                can_configure: true,
            })
        );
    }

    #[test]
    fn a_member_without_config_authority_is_told_to_ask_an_admin() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            capability(
                false,
                false,
                NativeSearchCost::Free,
                NativeSearchStrategy::Unsupported,
            ),
            ProviderScope::Space,
            None,
            false,
            false,
        );
        assert_eq!(
            plan.unavailable,
            Some(WebSearchUnavailable {
                missing_provider: None,
                can_configure: false,
            })
        );
    }

    #[test]
    fn prefer_native_uses_native_when_available_and_falls_back_otherwise() {
        let native = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            openai(),
            ProviderScope::Space,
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
            WebSearchScope::Default,
            openai(),
            ProviderScope::Space,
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
    fn prefer_native_uses_free_auxiliary_search() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            deepseek(),
            ProviderScope::Space,
            Some(dedicated(
                WebSearchProviderKind::DeepSeek,
                ProviderScope::Space,
            )),
            false,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(plan.offer_web_search && plan.offer_web_fetch);
        assert_eq!(
            plan.client_search,
            Some(ClientSearchSource::ModelNativeAux {
                scope: ProviderScope::Space,
            })
        );
        assert!(plan.unavailable.is_none());
    }

    #[test]
    fn prefer_native_without_any_search_source_keeps_fetch_and_explains_the_gap() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::PreferNative, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            NativeSearchCapability::default(),
            ProviderScope::Space,
            None,
            false,
            false,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);
        assert_eq!(
            plan.unavailable,
            Some(WebSearchUnavailable {
                missing_provider: None,
                can_configure: false,
            })
        );
    }

    #[test]
    fn a_kimi_separate_api_never_enters_the_model_loop() {
        let plan = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            capability(
                true,
                false,
                NativeSearchCost::Paid,
                NativeSearchStrategy::SeparateApi,
            ),
            ProviderScope::Space,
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
            WebSearchScope::Default,
            deepseek(),
            ProviderScope::Space,
            None,
            true,
            true,
        );
        assert!(plan.native_web_search.is_none());
        assert!(!plan.offer_web_search);
        assert!(plan.offer_web_fetch);

        let source = dedicated(WebSearchProviderKind::DeepSeek, ProviderScope::Space);
        let fallback = plan_step_web_tools(
            &config(WebSearchMode::Auto, WebSearchProviderKind::Auto),
            WebSearchScope::Default,
            deepseek(),
            ProviderScope::Space,
            Some(source.clone()),
            true,
            true,
        );
        assert!(fallback.native_web_search.is_none());
        assert!(fallback.offer_web_search && fallback.offer_web_fetch);
        assert_eq!(fallback.client_search, Some(source));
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
