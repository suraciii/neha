//! Cross-vendor catalog Model lookup and search.
//!
//! Resolves a Model identifier against the loaded catalog with one authoritative
//! rule shared by Space and Control Plane providers:
//! 1. An exact entry in a preferred vendor wins with full vendor metadata.
//! 2. Normalized or undated spellings inside the preferred vendor follow.
//! 3. Otherwise (including custom Providers with no preferred vendor), matching
//!    entries across the catalog are combined conservatively, borrowing only
//!    capabilities and token limits—never a third-party vendor's pricing,
//!    lifecycle status, or release date.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use neha::model::{SpeechRole, realtime_dialog_kind_for_name};
use neha::surface::{
    ProviderProtocol, ReviewEffortSupport, Thinking, ThinkingLevel, ThinkingOption,
};
use neha::usage::ModelPricing;

use super::{Catalog, CatalogModel};
use crate::discovery::is_likely_chat_model;

/// Lazily built lookup index over a [`Catalog`]'s providers and Models.
///
/// Keying by `normalized_tail_id` and `base_model_id` turns cross-vendor
/// lookups from O(N) scans across 10,000+ entries into O(1) lookups during
/// multi-hundred-Model `/models` discovery and refreshes.
#[derive(Default)]
pub(super) struct LookupIndexCell(OnceLock<CatalogLookupIndex>);

impl Clone for LookupIndexCell {
    fn clone(&self) -> Self {
        Self(OnceLock::new())
    }
}

impl std::fmt::Debug for LookupIndexCell {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LookupIndexCell")
            .field("initialized", &self.0.get().is_some())
            .finish()
    }
}

struct CatalogLookupIndex {
    by_tail: HashMap<String, Vec<(String, String)>>,
    by_base_tail: HashMap<String, Vec<(String, String)>>,
}

impl CatalogLookupIndex {
    fn build(catalog: &Catalog) -> Self {
        let mut by_tail: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut by_base_tail: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for provider in catalog.providers() {
            for (model_key, model) in &provider.models {
                let tail = normalized_tail_id(&model.id);
                let base_tail = base_model_id(&tail);
                let entry = (provider.id.clone(), model_key.clone());
                by_tail.entry(tail).or_default().push(entry.clone());
                by_base_tail.entry(base_tail).or_default().push(entry);
            }
        }
        Self {
            by_tail,
            by_base_tail,
        }
    }
}

/// Pure routing suffixes some gateways append to a Model id without changing
/// the underlying Model's capabilities.
///
/// Capability-changing suffixes such as `:thinking`, `:vision`, or `:online`
/// are deliberately excluded so a plain Model id never borrows their specs.
const ROUTING_SUFFIXES: &[&str] = &["free", "nitro", "floor", "exacto", "extended", "beta"];

/// Generic router/alias names that unscoped (vendorless) catalog matching must
/// never hijack, because custom gateways routinely reuse them for local routes.
const GENERIC_PLACEHOLDERS: &[&str] = &[
    "auto",
    "custom",
    "default",
    "router",
    "chat",
    "model",
    "test",
    "local",
    "free",
    "fast",
    "smart",
    "pro",
    "mini",
    "flash",
    "base",
    "main",
    "general",
    "assistant",
];

/// Relative tolerance (6%) used to group decimal vs binary capacity spellings
/// (`1_000_000` vs `1_048_576`, `64_000` vs `65_536`, `384_000` vs `393_216`).
const LIMIT_CLUSTER_TOLERANCE_NUM: u64 = 6;
const LIMIT_CLUSTER_TOLERANCE_DEN: u64 = 100;

/// Resolved catalog metadata for one Model identifier.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogLookup {
    /// The catalog vendor attributed to this match.
    pub vendor: String,
    /// The matched Model identifier.
    pub model: String,
    /// Human-readable label, when available.
    pub display_name: Option<String>,
    /// Stated input context window, or `None` when no consensus exists.
    pub context_limit: Option<u32>,
    /// Stated maximum output tokens, or `None` when no consensus exists.
    pub max_output: Option<u32>,
    /// Whether the Model accepts image inputs.
    pub reads_images: bool,
    /// Whether the Model supports tool calling.
    pub tools: bool,
    /// The speech role the catalog states, only when the protocol serves speech.
    pub speech: Option<SpeechRole>,
    /// Resolved thinking levels for the target protocol, if supported.
    pub thinking: Option<Thinking>,
    /// Whether the catalog explicitly declares OpenAI's `"none"` effort, or
    /// declares only other effort levels, or declares none at all.
    pub review_effort_support: ReviewEffortSupport,
    /// Lifecycle status (only for exact/same-vendor matches).
    pub status: Option<String>,
    /// Release date (only for exact/same-vendor matches).
    pub release_date: Option<String>,
    /// Pricing schedule (only for exact/same-vendor matches).
    pub pricing: Option<ModelPricing>,
    /// True only when the preferred vendor matched this exact Model key.
    pub exact: bool,
}

/// One deduplicated catalog Model entry returned by [`Catalog::search_models`].
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogModelSearchHit {
    /// Representative Model identifier (unprefixed when available).
    pub id: String,
    /// Human-readable display label, when it differs from `id`.
    pub display_name: Option<String>,
    /// Representative catalog vendor id.
    pub vendor: String,
    /// Resolved context window in tokens, when stated by the catalog.
    pub context_limit: Option<u32>,
    /// Resolved maximum output in tokens, when stated by the catalog.
    pub max_output: Option<u32>,
    /// Whether the Model reads images.
    pub reads_images: bool,
    /// Whether the Model supports tool calls.
    pub tools: bool,
    /// Resolved thinking levels for the requested protocol, when supported.
    pub thinking: Option<Thinking>,
}

impl CatalogLookup {
    /// Builds an exact preferred-vendor match with full vendor metadata.
    #[must_use]
    pub fn exact(vendor: &str, model: &CatalogModel, protocol: ProviderProtocol) -> Self {
        Self {
            vendor: vendor.to_owned(),
            model: model.id.clone(),
            display_name: Some(model.name.clone()),
            context_limit: model.context_limit_stated.then_some(model.context_limit),
            max_output: model.max_output_stated.then_some(model.max_output),
            reads_images: model.reads_images,
            tools: model.tool_call,
            speech: protocol.serves_speech().then_some(model.speech).flatten(),
            thinking: model.thinking_for(protocol),
            review_effort_support: model.review_effort_support(protocol),
            status: model.status.clone(),
            release_date: model.release_date.clone(),
            pricing: model.pricing.clone(),
            exact: true,
        }
    }

    /// Combines one or more matching catalog entries conservatively.
    fn from_candidates(
        vendor: &str,
        name: &str,
        candidates: &[&CatalogModel],
        protocol: ProviderProtocol,
        cross_vendor: bool,
    ) -> Option<Self> {
        if candidates.is_empty() {
            return None;
        }
        // Capability flags decide what the Model can do, so a tie or weak
        // plurality refuses the fallback entirely instead of guessing.
        let reads_images = strict_majority(candidates.iter().map(|model| model.reads_images))?;
        let tools = strict_majority(candidates.iter().map(|model| model.tool_call))?;
        let context_limit = tolerant_limit_consensus(
            candidates
                .iter()
                .filter(|model| model.context_limit_stated)
                .map(|model| model.context_limit),
        );
        let max_output = tolerant_limit_consensus(
            candidates
                .iter()
                .filter(|model| model.max_output_stated)
                .map(|model| model.max_output),
        );
        let thinking = consensus_thinking(candidates, protocol);
        let review_effort_support = consensus_review_effort_support(candidates, protocol);
        let speech = protocol
            .serves_speech()
            .then(|| strict_majority(candidates.iter().map(|model| model.speech)))
            .flatten()
            .flatten();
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
            speech,
            thinking,
            review_effort_support,
            status,
            release_date,
            pricing,
            exact: false,
        })
    }
}

/// Lowercases a Model id and folds dots and underscores to single dashes.
#[must_use]
pub fn normalized_model_id(id: &str) -> String {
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

/// Strips a leading namespace/org path (`org/model`) and any pure routing tag
/// (`:free`, `:nitro`, `:floor`, `:exacto`, `:extended`, `:beta`).
#[must_use]
pub fn strip_model_prefix_and_route(id: &str) -> &str {
    let trimmed = id.trim();
    let after_slash = match trimmed.rsplit_once('/') {
        Some((_, tail)) if !tail.is_empty() => tail,
        _ => trimmed,
    };
    if let Some((head, tag)) = after_slash.rsplit_once(':')
        && !head.is_empty()
        && ROUTING_SUFFIXES
            .iter()
            .any(|suffix| tag.eq_ignore_ascii_case(suffix))
    {
        return head;
    }
    after_slash
}

/// Normalizes a Model id after stripping namespace prefixes and routing tags.
#[must_use]
pub fn normalized_tail_id(id: &str) -> String {
    normalized_model_id(strip_model_prefix_and_route(id))
}

/// Removes a trailing date suffix from a normalized Model id.
///
/// Catalog ids carry release dates as `-MMDD`, `-YYMMDD`, `-YYYYMMDD`, or
/// `-YYYY-MM-DD`; treating the dated and undated spellings as one Model lets
/// the fallback match an endpoint's dated id to the catalog's undated entry
/// and the reverse.
#[must_use]
pub fn base_model_id(id: &str) -> String {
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

/// Returns whether a normalized tail id is too generic to match without an
/// explicit vendor (e.g. `auto`, `custom`, `default`, `m1`), while exempting
/// short canonical first-party ids such as `o1`, `o3`, and `o4`.
fn is_generic_placeholder(tail: &str) -> bool {
    (tail.len() < 3 && first_party_vendors_for(tail).is_empty())
        || GENERIC_PLACEHOLDERS.contains(&tail)
}

/// Returns canonical first-party catalog vendor ids that own a Model family.
fn first_party_vendors_for(tail: &str) -> &'static [&'static str] {
    let o_series = |prefix: &str| {
        tail == prefix
            || tail
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('-'))
    };
    if tail.starts_with("gpt-")
        || tail.starts_with("chatgpt-")
        || tail.starts_with("codex-")
        || o_series("o1")
        || o_series("o3")
        || o_series("o4")
    {
        &["openai"]
    } else if tail.starts_with("claude-") {
        &["anthropic"]
    } else if tail.starts_with("gemini-") {
        &["google"]
    } else if tail.starts_with("deepseek-") {
        &["deepseek"]
    } else if tail.starts_with("qwen") || tail.starts_with("qwq") {
        &["alibaba", "alibaba-cn"]
    } else if tail.starts_with("glm-") {
        &["zhipuai", "zai"]
    } else if tail.starts_with("kimi-") || tail.starts_with("moonshot-") {
        &["moonshotai", "moonshotai-cn"]
    } else if tail.starts_with("minimax-") {
        &["minimax", "minimax-cn"]
    } else if tail.starts_with("grok-") {
        &["xai"]
    } else if tail.starts_with("mistral-")
        || tail.starts_with("ministral-")
        || tail.starts_with("codestral-")
        || tail.starts_with("devstral-")
        || tail.starts_with("magistral-")
        || tail.starts_with("pixtral-")
    {
        &["mistral"]
    } else if tail.starts_with("doubao-") || tail.starts_with("seed-") {
        &["volcengine"]
    } else if tail.starts_with("step-") {
        &["stepfun"]
    } else if tail.starts_with("command-") {
        &["cohere"]
    } else if tail.starts_with("mimo-") {
        &["xiaomi"]
    } else {
        &[]
    }
}

/// Returns the value a strict majority (`> 50%`) of the inputs agree on.
#[must_use]
pub fn strict_majority<T: PartialEq + Clone>(values: impl IntoIterator<Item = T>) -> Option<T> {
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

/// Returns the conservative consensus of positive token limits, using a
/// sliding 6% tolerance window so decimal (`1_000_000`, `64_000`, `384_000`)
/// and binary (`1_048_576`, `65_536`, `393_216`) spellings agree on the lower
/// bound without a low outlier splitting the majority cluster.
#[must_use]
pub fn tolerant_limit_consensus(values: impl IntoIterator<Item = u32>) -> Option<u32> {
    let mut sorted: Vec<u32> = values.into_iter().filter(|&v| v > 0).collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_unstable();
    let total = sorted.len();

    let mut best_min = 0_u32;
    let mut best_count = 0_usize;
    let mut right = 0_usize;

    for left in 0..total {
        let ceiling = u64::from(sorted[left])
            + u64::from(sorted[left]) * LIMIT_CLUSTER_TOLERANCE_NUM / LIMIT_CLUSTER_TOLERANCE_DEN;
        while right < total && u64::from(sorted[right]) <= ceiling {
            right += 1;
        }
        let count = right - left;
        if count > best_count {
            best_count = count;
            best_min = sorted[left];
        }
    }

    (best_count * 2 > total).then_some(best_min)
}

/// Resolves a consensus [`Thinking`] mapping from matching catalog entries.
///
/// Decouples whether the Model thinks from minor reseller differences in
/// `reasoning_options`: if a strict majority agrees the Model supports
/// reasoning, an exact-majority mapping wins first, followed by the levels
/// supported by a strict majority of reasoning entries.
fn consensus_thinking(
    candidates: &[&CatalogModel],
    protocol: ProviderProtocol,
) -> Option<Thinking> {
    if strict_majority(candidates.iter().map(|model| model.reasoning)) != Some(true) {
        return None;
    }
    let mappings: Vec<Thinking> = candidates
        .iter()
        .filter(|model| model.reasoning)
        .filter_map(|model| model.thinking_for(protocol))
        .collect();
    if mappings.is_empty() {
        return None;
    }
    if let Some(majority) = strict_majority(mappings.iter().cloned()) {
        return Some(majority);
    }
    let non_empty: Vec<&Thinking> = mappings
        .iter()
        .filter(|mapping| mapping.is_thinking())
        .collect();
    if non_empty.len() * 2 <= mappings.len() {
        return None;
    }
    let mut levels = Vec::new();
    for level in [
        ThinkingLevel::Minimal,
        ThinkingLevel::Low,
        ThinkingLevel::Medium,
        ThinkingLevel::High,
        ThinkingLevel::Max,
    ] {
        let mut counts: Vec<(ThinkingOption, usize)> = Vec::new();
        for mapping in &non_empty {
            if let Some(option) = mapping.option(level) {
                if let Some((_, count)) = counts.iter_mut().find(|(known, _)| known == option) {
                    *count += 1;
                } else {
                    counts.push((option.clone(), 1));
                }
            }
        }
        if let Some((option, _)) = counts
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .filter(|(_, count)| *count * 2 > non_empty.len())
        {
            levels.push(option);
        }
    }
    if levels.is_empty() {
        return None;
    }
    levels.insert(
        0,
        ThinkingOption {
            level: ThinkingLevel::Off,
            api: None,
        },
    );
    Some(Thinking { levels })
}

/// Resolves what the reasoning candidates agree on for review effort support.
///
/// A strict majority must agree on `ExplicitNone`, `Declared`, or
/// `Unspecified`; a split falls back to `Unspecified` so review omits the
/// reasoning field rather than sending a value the Model may reject.
fn consensus_review_effort_support(
    candidates: &[&CatalogModel],
    protocol: ProviderProtocol,
) -> ReviewEffortSupport {
    if protocol == ProviderProtocol::AnthropicMessages {
        return ReviewEffortSupport::Unspecified;
    }
    let reasoning: Vec<&CatalogModel> = candidates
        .iter()
        .copied()
        .filter(|model| model.reasoning)
        .collect();
    if reasoning.is_empty() {
        return ReviewEffortSupport::Unspecified;
    }
    strict_majority(
        reasoning
            .into_iter()
            .map(|model| model.review_effort_support(protocol)),
    )
    .unwrap_or(ReviewEffortSupport::Unspecified)
}

/// Returns the one value every input carries, or `None` when any differs.
fn unanimous<T: PartialEq>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut values = values.into_iter();
    let first = values.next()?;
    values.all(|value| value == first).then_some(first)
}

/// Picks the canonical first-party subset of cross-vendor matches when present,
/// and chooses the representative catalog vendor id for attribution.
fn resolve_cross_vendor<'a>(
    preferred_vendor: Option<&str>,
    name: &str,
    wanted_tail: &str,
    matches: &[(&'a str, &'a CatalogModel)],
    protocol: ProviderProtocol,
) -> Option<CatalogLookup> {
    if matches.is_empty() {
        return None;
    }
    let first_party = first_party_vendors_for(wanted_tail);
    let first_party_matches: Vec<(&str, &CatalogModel)> = matches
        .iter()
        .copied()
        .filter(|(vendor, _)| first_party.contains(vendor))
        .collect();
    let chosen: &[(&str, &CatalogModel)] = if first_party_matches.is_empty() {
        matches
    } else {
        &first_party_matches
    };
    let attributed_vendor = preferred_vendor.unwrap_or_else(|| {
        chosen
            .iter()
            .map(|(vendor, _)| *vendor)
            .min()
            .unwrap_or("catalog")
    });
    let models: Vec<&CatalogModel> = chosen.iter().map(|(_, model)| *model).collect();
    CatalogLookup::from_candidates(attributed_vendor, name, &models, protocol, true)
}

impl Catalog {
    /// Finds catalog metadata for one Model id, optionally preferring one vendor.
    ///
    /// When `vendor` is `Some`, checks that vendor's exact key, normalized id,
    /// and undated base id first before falling back across the catalog. When
    /// `vendor` is `None` (custom Providers), matches across the catalog while
    /// skipping generic router placeholders and borrowing only capabilities and
    /// token limits—never pricing, status, or release date.
    #[must_use]
    pub fn lookup_model(
        &self,
        vendor: Option<&str>,
        name: &str,
        protocol: ProviderProtocol,
    ) -> Option<CatalogLookup> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let wanted = normalized_model_id(trimmed);
        let base = base_model_id(trimmed);

        if let Some(preferred) = vendor
            && let Some(provider) = self.provider(preferred)
        {
            if let Some(model) = provider.models.get(trimmed) {
                return Some(CatalogLookup::exact(preferred, model, protocol));
            }
            let normalized: Vec<&CatalogModel> = provider
                .models
                .values()
                .filter(|model| normalized_model_id(&model.id) == wanted)
                .collect();
            if !normalized.is_empty() {
                return CatalogLookup::from_candidates(
                    preferred,
                    trimmed,
                    &normalized,
                    protocol,
                    false,
                );
            }
            let undated: Vec<&CatalogModel> = provider
                .models
                .values()
                .filter(|model| base_model_id(&model.id) == base)
                .collect();
            if !undated.is_empty() {
                return CatalogLookup::from_candidates(
                    preferred, trimmed, &undated, protocol, false,
                );
            }
        }

        let wanted_tail = normalized_tail_id(trimmed);
        if is_generic_placeholder(&wanted_tail) {
            return None;
        }
        let base_tail = base_model_id(&wanted_tail);
        if is_generic_placeholder(&base_tail) {
            return None;
        }

        let index = self
            .lookup_index
            .0
            .get_or_init(|| CatalogLookupIndex::build(self));

        // Cross-vendor Tier 1: unify unprefixed first-party entries and
        // prefixed reseller entries under the stripped normalized tail id.
        if let Some(entries) = index.by_tail.get(&wanted_tail) {
            let tail_matches: Vec<(&str, &CatalogModel)> = entries
                .iter()
                .filter_map(|(pid, mid)| {
                    self.provider(pid)
                        .and_then(|provider| provider.models.get(mid))
                        .map(|model| (pid.as_str(), model))
                })
                .collect();
            if let Some(found) =
                resolve_cross_vendor(vendor, trimmed, &wanted_tail, &tail_matches, protocol)
            {
                return Some(found);
            }
        }

        // Cross-vendor Tier 2: undated base tail id across catalog.
        if let Some(entries) = index.by_base_tail.get(&base_tail) {
            let undated_matches: Vec<(&str, &CatalogModel)> = entries
                .iter()
                .filter_map(|(pid, mid)| {
                    self.provider(pid)
                        .and_then(|provider| provider.models.get(mid))
                        .map(|model| (pid.as_str(), model))
                })
                .collect();
            if let Some(found) =
                resolve_cross_vendor(vendor, trimmed, &wanted_tail, &undated_matches, protocol)
            {
                return Some(found);
            }
        }

        None
    }

    /// Searches deduplicated chat/tool Models across the catalog for filling in
    /// an alias or custom Model's specs (never returning third-party pricing).
    #[must_use]
    pub fn search_models(
        &self,
        query: &str,
        protocol: ProviderProtocol,
        limit: usize,
    ) -> Vec<CatalogModelSearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(normalized_tail_id)
            .filter(|token| !token.is_empty())
            .collect();
        let full_query = tokens.join("-");

        // Group catalog entries by normalized tail id so one logical Model
        // (offered by dozens of resellers) appears once.
        let mut groups: HashMap<String, Vec<(&str, &CatalogModel)>> = HashMap::new();
        for provider in self.providers() {
            for model in provider.models.values() {
                if model.speech.is_some()
                    || realtime_dialog_kind_for_name(&model.id).is_some()
                    || !is_likely_chat_model(&model.id)
                {
                    continue;
                }
                let tail = normalized_tail_id(&model.id);
                if is_generic_placeholder(&tail) {
                    continue;
                }
                groups
                    .entry(tail)
                    .or_default()
                    .push((provider.id.as_str(), model));
            }
        }

        struct Candidate<'a> {
            tail: String,
            rep_id: String,
            display_name: Option<String>,
            vendor: &'a str,
            first_party: bool,
            provider_count: usize,
            release_date: Option<&'a str>,
            match_tier: u8,
            entries: Vec<(&'a str, &'a CatalogModel)>,
        }

        let mut matched: Vec<Candidate<'_>> = Vec::new();
        for (tail, entries) in groups {
            let first_party_vendors = first_party_vendors_for(&tail);
            let fp_entry = entries
                .iter()
                .copied()
                .filter(|(vendor, _)| first_party_vendors.contains(vendor))
                .min_by(|(va, ma), (vb, mb)| va.cmp(vb).then_with(|| ma.id.cmp(&mb.id)));

            // Pick a clean representative spelling: first-party entry if
            // available, otherwise the most frequent unprefixed tail spelling.
            let (rep_id, display_name, vendor, first_party) = if let Some((v, m)) = fp_entry {
                let id = strip_model_prefix_and_route(&m.id).to_owned();
                let label = (m.name != id && !m.name.trim().is_empty()).then(|| m.name.clone());
                (id, label, v, true)
            } else {
                let mut counts: BTreeMap<&str, (usize, &str, &CatalogModel)> = BTreeMap::new();
                for &(v, m) in &entries {
                    let spelling = strip_model_prefix_and_route(&m.id);
                    counts
                        .entry(spelling)
                        .and_modify(|(count, _, _)| *count += 1)
                        .or_insert((1, v, m));
                }
                let (spelling, (_, v, m)) = counts
                    .into_iter()
                    .max_by(|(sa, (ca, va, _)), (sb, (cb, vb, _))| {
                        ca.cmp(cb).then_with(|| vb.cmp(va)).then_with(|| sb.cmp(sa))
                    })
                    .unwrap();
                let label =
                    (m.name != spelling && !m.name.trim().is_empty()).then(|| m.name.clone());
                (spelling.to_owned(), label, v, false)
            };

            let searchable_id = normalized_model_id(&rep_id);
            let searchable_name = display_name
                .as_deref()
                .map(normalized_model_id)
                .unwrap_or_default();
            let searchable_vendor = normalized_model_id(vendor);

            let match_tier = if tokens.is_empty() {
                3
            } else {
                let all_hit = tokens.iter().all(|token| {
                    tail.contains(token.as_str())
                        || searchable_id.contains(token.as_str())
                        || searchable_name.contains(token.as_str())
                        || searchable_vendor.contains(token.as_str())
                });
                if !all_hit {
                    continue;
                }
                if !full_query.is_empty() && (tail == full_query || searchable_id == full_query) {
                    0
                } else if !full_query.is_empty()
                    && (tail.starts_with(&full_query) || searchable_id.starts_with(&full_query))
                {
                    1
                } else {
                    2
                }
            };

            let release_date = entries
                .iter()
                .filter_map(|(_, model)| model.release_date.as_deref())
                .max();
            let provider_count = entries.len();
            matched.push(Candidate {
                tail,
                rep_id,
                display_name,
                vendor,
                first_party,
                provider_count,
                release_date,
                match_tier,
                entries,
            });
        }

        matched.sort_by(|left, right| {
            left.match_tier
                .cmp(&right.match_tier)
                .then_with(|| right.first_party.cmp(&left.first_party))
                .then_with(|| right.provider_count.cmp(&left.provider_count))
                .then_with(|| match (left.release_date, right.release_date) {
                    (Some(a), Some(b)) => b.cmp(a),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => Ordering::Equal,
                })
                .then_with(|| left.rep_id.cmp(&right.rep_id))
        });

        let mut results = Vec::with_capacity(limit.min(matched.len()));
        for candidate in matched {
            if results.len() >= limit {
                break;
            }
            let Some(resolved) = resolve_cross_vendor(
                None,
                &candidate.rep_id,
                &candidate.tail,
                &candidate.entries,
                protocol,
            ) else {
                continue;
            };
            // Only offer Models that have at least one stated limit or useful
            // capability so empty placeholder rows never clutter the chooser.
            if resolved.context_limit.is_none() && resolved.max_output.is_none() {
                continue;
            }
            results.push(CatalogModelSearchHit {
                id: candidate.rep_id,
                display_name: candidate.display_name,
                vendor: candidate.vendor.to_owned(),
                context_limit: resolved.context_limit,
                max_output: resolved.max_output,
                reads_images: resolved.reads_images,
                tools: resolved.tools,
                thinking: resolved.thinking,
            });
        }
        results
    }
}
