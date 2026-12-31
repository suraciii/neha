//! The Space-served `web_search` and `web_fetch` calls.
//!
//! Both run without touching a Computer. `web_search` sends the query to the
//! Run's active Model in isolation or to a standalone search service, and
//! records the corresponding Model tokens or search fees in the usage ledger.
//! `web_fetch` reads one public page through the safe fetcher under the
//! dedicated SSRF policy, refuses a URL that carries a Vault secret, and hands
//! the Run's taint and grounded hosts to the fetcher so a tainted Run cannot
//! follow a redirect to an unapproved host.

use std::sync::Arc;

use neha::billing::{CallEstimate, DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE, UsageMeter as _};
use neha::computer::{ActionResult, ToolOutput};
use neha::model::WebSource;
use neha::surface::WebSearchMode;
use neha::usage::{ModelPricing, ProviderScope, Usage, UsageCallKind};
use neha_bot::run::auto_review::{grounded_web_hosts, grounded_web_hosts_for_log, run_taint};
use neha_model_client::web::fetch::WebFetchOptions;
use neha_model_client::web::{
    self, DeepSeekAuxRequest, WebError, WebSearchResult, WebSearchResultItem,
};
use neha_record::billing::RunUsageMeter;
use neha_record::state::StateAccess as _;
use serde_json::json;

use super::RedactingRuntime;
use crate::model::web_search::{
    ClientSearchPurpose, ClientSearchSource, ResolvedClientSearch, effective_web_search,
    search_backend,
};

/// The most results one `web_search` output lists.
const MAX_WEB_SEARCH_RESULTS: usize = 10;
/// The longest result URL one `web_search` output keeps, in UTF-8 bytes.
const MAX_WEB_SEARCH_URL_BYTES: usize = 1024;
/// The most summary bytes one result keeps, in UTF-8.
const MAX_WEB_SEARCH_SUMMARY_BYTES: usize = 600;
/// The largest `web_search` JSON payload one call returns, in bytes.
///
/// It stays strictly below the Space's head-and-tail truncation limit so the
/// Model and the approval gate read one whole JSON document. Truncating the
/// middle would drop result URLs, and a gate that cannot parse the output
/// would lose the grounding the search earned.
const MAX_WEB_SEARCH_PAYLOAD_BYTES: usize =
    neha::computer::HEAD_BYTES + neha::computer::TAIL_BYTES - 1;
/// The sentence the Model reads beside the results.
const WEB_SEARCH_NOTE: &str = "Use only these result URLs as sources; never invent links.";

impl RedactingRuntime<'_> {
    /// Builds the usage meter one standalone search request is billed through.
    ///
    /// The row carries `UsageCallKind::WebSearch`, attributes the search
    /// supply's scope, Provider, and per-1k price, and shares the Space's
    /// in-flight quota reservations so concurrent searches cannot overspend.
    pub(super) async fn web_search_meter(
        &self,
        plane: &crate::commands::plane::CommandPlane,
        resolved: &ResolvedClientSearch,
        shared_audience: bool,
    ) -> Arc<RunUsageMeter> {
        let bot_name = self
            .state
            .read()
            .ok()
            .and_then(|state| state.bots.get(&self.bot).map(|bot| bot.name.clone()))
            .unwrap_or_default();
        let (space_id, delegated_models) = match plane.delegated_models() {
            Some((space_id, delegated)) => (Some(space_id), Some(Arc::clone(delegated))),
            None => (plane.space_id.parse().ok(), None),
        };
        let pricing = Some(ModelPricing {
            web_search_per_1k: Some(resolved.price_per_1k_micro_usd),
            ..ModelPricing::free()
        });
        let mut meter = RunUsageMeter::new(
            plane.store.record().clone(),
            plane.expiry.clock(),
            delegated_models,
            space_id,
            self.acting,
            self.bot,
            bot_name,
            self.run,
            UsageCallKind::WebSearch,
            resolved.scope,
            resolved.provider_id,
            resolved.provider_name.clone(),
            resolved.provider_id,
            resolved.provider_name.clone(),
            pricing,
        )
        .with_reservations(Arc::clone(&plane.quota_reservations))
        .with_unsynced_deployment(Arc::clone(&plane.unsynced_deployment))
        .with_subject_resolver(plane.identity.subject_resolver())
        .with_shared_audience(shared_audience);
        if let Some(worker) = plane.worker_runtime.as_ref() {
            meter = meter.with_billing_notifier(crate::workers::billing_notifier_weak(worker));
        }
        Arc::new(meter)
    }

    /// Builds a [`neha::redact::SecretSetBuilder`] seeded with the Run token
    /// and every readable Vault value for this Run, failing closed if any
    /// Vault entry cannot be read.
    async fn web_secret_builder(
        &self,
        tool: &str,
        not_sent_detail: &str,
    ) -> Result<neha::redact::SecretSetBuilder, String> {
        let selection = self.vault_selection().await?;
        if let Some(unreadable) = selection.unreadable.first() {
            return Err(format!(
                "{tool} refused: the Vault entry \"{}\" cannot be read, so {not_sent_detail}",
                unreadable.name
            ));
        }
        let mut builder = neha::redact::SecretSet::builder();
        if let Some(token) = self.secret.as_deref() {
            builder.add_secret(token);
        }
        for value in &selection.values {
            builder.add_secret(value.as_str());
        }
        Ok(builder)
    }

    /// Checks that a `web_search` query carries no Vault secret, run token, or
    /// provider API key (raw or percent-encoded) and returns the merged
    /// [`neha::redact::SecretSet`] for response and error redaction.
    async fn web_search_secrets(
        &self,
        query: &str,
        api_key: &str,
    ) -> Result<neha::redact::SecretSet, ActionResult> {
        let mut builder = self
            .web_secret_builder("web_search", "no query was searched")
            .await
            .map_err(ActionResult::failed)?;
        builder.add_secret(api_key);
        let secrets = builder.build();
        let decoded = percent_decode(query);
        if secrets.contains_in_text(query) || secrets.contains_in_text(&decoded) {
            return Err(ActionResult::failed(
                "web_search refused: the query carries a Vault secret, so it was not searched"
                    .to_owned(),
            ));
        }
        Ok(secrets)
    }

    /// Executes one `web_search` call through the Run's active search supply.
    pub(crate) async fn web_search_call(&self, query: &str) -> ActionResult {
        let (Some(plane), Some(context)) = (self.plane, &self.search_model) else {
            return ActionResult::failed("the Space's web search runtime is gone".to_owned());
        };
        let chat = {
            let Ok(state) = self.state.read() else {
                return ActionResult::failed("the Space state is locked".to_owned());
            };
            let Some(run) = state.runs.get(&self.run) else {
                return ActionResult::failed("the run is gone".to_owned());
            };
            run.chat
        };
        let tools = match plane
            .resolve_run_web_tools(
                self.state,
                &context.provider,
                &context.model,
                chat,
                self.acting,
                ClientSearchPurpose::Execute,
            )
            .await
        {
            Ok(tools) => tools,
            Err(error) => return ActionResult::failed(error),
        };
        let Some(source) = tools.plan.client_search else {
            if !tools.plan.offer_web_fetch && tools.plan.native_web_search.is_none() {
                return ActionResult::failed("web search is turned off for this Space");
            }
            return ActionResult::failed(
                "no web search source is connected for this Run; enable web search in Settings -> Models",
            );
        };
        if let ClientSearchSource::ModelNativeAux { scope } = source {
            let Ok(protocol) = neha_bot::run::provider_protocol(&context.provider) else {
                return ActionResult::failed("unsupported Model Provider protocol");
            };
            let secrets = match self
                .web_search_secrets(query, context.api_key.as_str())
                .await
            {
                Ok(secrets) => secrets,
                Err(refusal) => return refusal,
            };
            let request = DeepSeekAuxRequest {
                provider: &context.provider.id.to_string(),
                scope,
                protocol,
                base_url: &context.provider.base_url,
                model: &context.model.name,
                api_key: context.api_key.as_str(),
                query,
            };
            return metered_search(
                &context.meter.for_web_search(tools.shared_audience),
                CallEstimate {
                    estimated_input_tokens: (query.len() as u64).div_ceil(4) + 256,
                    max_output_tokens: web::MAX_AUX_OUTPUT_TOKENS,
                    ..CallEstimate::default()
                },
                &secrets,
                web::deepseek_aux_search(&plane.model, request),
            )
            .await;
        }
        let Some(resolved) = tools.dedicated else {
            return ActionResult::failed("the selected web search service is unavailable");
        };
        let secrets = match self.web_search_secrets(query, &resolved.api_key).await {
            Ok(secrets) => secrets,
            Err(refusal) => return refusal,
        };
        // A provider in its cooldown window is not called again: an explicit
        // backend is never silently replaced, so the call fails clearly and
        // the automatic planner skips it on the next step instead.
        let backend = search_backend(resolved.provider);
        if plane
            .model
            .is_search_cooling_down(backend, &resolved.base_url)
        {
            return ActionResult::failed(format!(
                "web_search failed: the {} search provider is cooling down after a recent failure; try again shortly",
                resolved.provider_name
            ));
        }
        let meter = self
            .web_search_meter(plane, &resolved, tools.shared_audience)
            .await;
        metered_search(
            &meter,
            CallEstimate {
                web_search_requests: 1,
                ..CallEstimate::default()
            },
            &secrets,
            web::search(
                &plane.model,
                backend,
                &resolved.base_url,
                &resolved.api_key,
                query,
            ),
        )
        .await
    }

    /// Executes one `web_fetch` call through the safe page fetcher.
    pub(crate) async fn web_fetch_call(
        &self,
        url: &str,
        offset: Option<usize>,
        max_chars: Option<usize>,
    ) -> ActionResult {
        let Some(plane) = self.plane else {
            return ActionResult::failed("the Space's web fetch runtime is gone".to_owned());
        };
        let target = match neha_loop::tools::validate_web_fetch_url(url) {
            Ok(target) => target,
            Err(error) => return ActionResult::failed(error),
        };
        // A local mode decides page reading on its own, just as it does when
        // offering the tool. Only an inherited mode needs the Account catalog.
        let settings = |deployment| {
            let state = self.state.read().map_err(|_| "the Space state is locked")?;
            let run = state.runs.get(&self.run).ok_or("the run is gone")?;
            let solo = state.is_solo_owner_container(run.chat, self.acting);
            Ok::<_, &'static str>(effective_web_search(&state, self.acting, solo, deployment))
        };
        let (local, scope) = match settings(None) {
            Ok(pair) => pair,
            Err(error) => return ActionResult::failed(error.to_owned()),
        };
        let mode = match plane.delegated_models() {
            Some((space_id, delegated))
                if scope == crate::model::web_search::WebSearchScope::Default =>
            {
                let subject = match plane.identity.delegated_subject(self.acting).await {
                    Ok(subject) => subject,
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.subject_lookup_failed",
                            %space_id,
                            user_id = %self.acting,
                            error = %error,
                            "failing closed because delegated subject could not be resolved for web_fetch"
                        );
                        return ActionResult::failed(
                            "web_fetch failed: cannot verify Account identity right now; try again shortly"
                                .to_owned(),
                        );
                    }
                };
                let deployment = match delegated.catalog(space_id, subject).await {
                    Ok(catalog) => Some(catalog.web_search),
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::billing",
                            event = "billing.catalog_lookup_failed",
                            %space_id,
                            user_id = %self.acting,
                            error = %error,
                            "failing closed because delegated catalog could not be loaded for web_fetch"
                        );
                        return ActionResult::failed(
                            "web_fetch failed: cannot verify Deployment web search settings right now; try again shortly"
                                .to_owned(),
                        );
                    }
                };
                match settings(deployment.as_ref()) {
                    Ok((config, _)) => config.mode,
                    Err(error) => return ActionResult::failed(error.to_owned()),
                }
            }
            _ => local.mode,
        };
        if mode == WebSearchMode::Off {
            return ActionResult::failed("web fetch is turned off for this Space".to_owned());
        }
        // A URL that carries a secret from the Run's Vault must never leave the
        // Space. Match both the spelling the Model wrote and its percent-decoded
        // form so an encoded copy cannot slip past.
        let secret_set = match self
            .web_secret_builder("web_fetch", "no URL was fetched")
            .await
        {
            Ok(builder) => builder.build(),
            Err(error) => return ActionResult::failed(error),
        };
        let decoded = percent_decode(&target.url);
        if secret_set.contains_in_text(&target.url) || secret_set.contains_in_text(&decoded) {
            return ActionResult::failed(
                "web_fetch refused: the URL carries a Vault secret, so it was not fetched"
                    .to_owned(),
            );
        }
        // The approval gate is the RunRecorder's: it decides this URL before
        // the loop reaches the runtime, and neither a one-time approval nor
        // Auto review's allow extends the grounded set. The fetcher still
        // enforces the taint gate on a cross-host redirect, so it receives the
        // Run's taint and grounded hosts instead of the runtime refusing the
        // first URL.
        let external_taint = run_taint(&plane.store, self.state, self.run).await.external;
        let grounded: std::collections::HashSet<String> = match self.log.as_ref() {
            Some(log) => grounded_web_hosts_for_log(log).await,
            None => {
                let Ok(state) = self.state.read() else {
                    return ActionResult::failed("the Space state is locked".to_owned());
                };
                state
                    .runs
                    .get(&self.run)
                    .map(|run| grounded_web_hosts(&state, run))
                    .unwrap_or_default()
            }
        };
        let options = web_fetch_options(offset, max_chars, grounded, external_taint);
        match neha_model_client::web::fetch::fetch(&plane.model, &target.url, options).await {
            Ok(page) => {
                let payload = json!({
                    "title": page.title,
                    "url": page.final_url,
                    "offset": page.offset,
                    "total_chars": page.total_chars,
                    "next_offset": page.next_offset,
                    "content": page.content,
                });
                ActionResult::succeeded(ToolOutput::full(payload.to_string()))
            }
            Err(error) => ActionResult::failed(format!("web_fetch failed: {error}")),
        }
    }
}

/// Reserve before polling the HTTP future and settle exactly the usage that
/// the loop will add to the Step, even when a Model returned no source block.
async fn metered_search(
    meter: &RunUsageMeter,
    estimate: CallEstimate,
    secrets: &neha::redact::SecretSet,
    search: impl Future<Output = Result<WebSearchResult, WebError>>,
) -> ActionResult {
    let _guard = match meter.begin_attempt(estimate).await {
        Ok(guard) => guard,
        Err(refusal) => return ActionResult::failed(refusal),
    };
    let (result, usage) = match search.await {
        Ok(found) => {
            let usage = found.auxiliary_usage.unwrap_or(Usage {
                web_search_requests: found.billable_requests,
                ..Usage::default()
            });
            let text = web_search_payload(&found.results, |value| secrets.scrub_text(value));
            let result = if secrets.contains_unredacted_in_text(&text) {
                ActionResult::failed("web_search refused: the Provider response exposed a secret")
            } else {
                ActionResult::succeeded(neha::computer::truncate(text))
            };
            (result, usage)
        }
        Err(error) => {
            let usage = match &error {
                WebError::NoSearchResults(usage) => *usage,
                _ => Usage::default(),
            };
            let detail = if meter.scope() == ProviderScope::Deployment {
                DEPLOYMENT_MODEL_UNAVAILABLE_MESSAGE.to_owned()
            } else {
                secrets.scrub_text(&error.to_string())
            };
            (
                ActionResult::failed(format!("web_search failed: {detail}")),
                usage,
            )
        }
    };
    if !usage.is_empty() {
        meter.record_attempt(1, usage, None).await;
    }
    result.with_usage(usage)
}

/// Builds the fetcher controls, carrying the Run's taint gate for redirects.
///
/// The loop already authorized the initial URL through the RunRecorder's
/// gate, so this function never refuses it: a one-time approval or Auto
/// review's allow does not add the host to `grounded`, and re-checking the
/// initial URL here would undo that decision. The fetcher uses the taint and
/// the grounded hosts to block a cross-host redirect, which the approval did
/// not cover.
fn web_fetch_options(
    offset: Option<usize>,
    max_chars: Option<usize>,
    grounded: std::collections::HashSet<String>,
    external_taint: bool,
) -> WebFetchOptions {
    WebFetchOptions {
        offset: offset.unwrap_or(0),
        max_chars: max_chars.unwrap_or(0),
        headers: Vec::new(),
        grounded_hosts: grounded.into_iter().collect(),
        external_taint,
    }
}

/// Builds the bounded JSON output one `web_search` call hands the Model and
/// the approval gate.
///
/// `scrub` runs over each value before it is clipped, so a secret can neither
/// leak nor grow the bounds. A result whose URL is not a plain http(s) URL or
/// is longer than [`MAX_WEB_SEARCH_URL_BYTES`] is skipped rather than clipped:
/// a truncated URL would name the wrong page. Title and snippet pass through
/// [`WebSource::new`], the summary is clipped to
/// [`MAX_WEB_SEARCH_SUMMARY_BYTES`], only the first
/// [`MAX_WEB_SEARCH_RESULTS`] survive, and trailing results are dropped until
/// the serialized document fits under [`MAX_WEB_SEARCH_PAYLOAD_BYTES`].
fn web_search_payload(results: &[WebSearchResultItem], scrub: impl Fn(&str) -> String) -> String {
    let mut kept: Vec<serde_json::Value> = Vec::new();
    for item in results {
        if kept.len() == MAX_WEB_SEARCH_RESULTS {
            break;
        }
        let url = scrub(&item.url);
        if url.len() > MAX_WEB_SEARCH_URL_BYTES
            || neha_loop::tools::validate_web_fetch_url(&url).is_err()
        {
            continue;
        }
        let source = WebSource::new(scrub(&item.title), url, item.snippet.as_deref().map(&scrub));
        let summary = item
            .summary
            .as_deref()
            .map(|summary| clip_bytes(&scrub(summary), MAX_WEB_SEARCH_SUMMARY_BYTES));
        kept.push(json!({
            "title": source.title,
            "url": source.url,
            "snippet": source.snippet,
            "summary": summary,
        }));
    }
    loop {
        let payload = json!({"results": kept, "note": WEB_SEARCH_NOTE}).to_string();
        if payload.len() <= MAX_WEB_SEARCH_PAYLOAD_BYTES || kept.is_empty() {
            return payload;
        }
        kept.pop();
    }
}

/// Keeps at most `max_bytes` leading UTF-8 bytes along a character boundary.
fn clip_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Decodes `%XX` escapes without interpreting `+`, so an encoded secret is
/// matched in its plain spelling too.
fn percent_decode(value: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_options_carry_the_taint_gate_without_refusing_the_first_host() {
        // A tainted Run reading a host its approval allowed: the loop's gate
        // already decided the call, so the runtime hands the gate to the
        // fetcher instead of refusing the initial URL itself.
        let ungrounded =
            web_fetch_options(Some(10), Some(100), std::collections::HashSet::new(), true);
        assert!(ungrounded.external_taint);
        assert!(ungrounded.grounded_hosts.is_empty());
        assert_eq!(ungrounded.offset, 10);
        assert_eq!(ungrounded.max_chars, 100);

        let grounded = std::collections::HashSet::from(["grounded.example".to_owned()]);
        let options = web_fetch_options(None, None, grounded, true);
        assert!(options.external_taint);
        assert_eq!(options.grounded_hosts, ["grounded.example"]);
        assert_eq!(options.offset, 0);
        assert_eq!(options.max_chars, 0);

        let clean = web_fetch_options(None, None, std::collections::HashSet::new(), false);
        assert!(!clean.external_taint);
        assert!(clean.grounded_hosts.is_empty());
    }

    fn item(
        title: &str,
        url: &str,
        snippet: Option<&str>,
        summary: Option<&str>,
    ) -> WebSearchResultItem {
        WebSearchResultItem {
            title: title.to_owned(),
            url: url.to_owned(),
            snippet: snippet.map(str::to_owned),
            summary: summary.map(str::to_owned),
        }
    }

    #[test]
    fn web_search_payload_keeps_only_bounded_structured_results() {
        let title = "t".repeat(300);
        let snippet = "s".repeat(400);
        let summary = "要".repeat(900);
        let overlong = format!(
            "https://long.example/{}",
            "a".repeat(MAX_WEB_SEARCH_URL_BYTES)
        );
        let mut results = vec![
            item(
                &title,
                "https://first.example/a",
                Some(&snippet),
                Some(&summary),
            ),
            item("scheme", "ftp://files.example/a", None, None),
            item("credentials", "https://user@secret.example/a", None, None),
            item("overlong", &overlong, None, None),
        ];
        for index in 1..12 {
            results.push(item(
                &format!("Result {index}"),
                &format!("https://result-{index}.example/page"),
                Some("snippet"),
                Some("summary"),
            ));
        }

        let text = web_search_payload(&results, str::to_owned);

        assert!(
            text.len() <= MAX_WEB_SEARCH_PAYLOAD_BYTES,
            "{} bytes would be truncated",
            text.len()
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&text).expect("one whole JSON document");
        let kept = parsed["results"].as_array().expect("a results array");
        assert_eq!(kept.len(), MAX_WEB_SEARCH_RESULTS);
        assert_eq!(kept[0]["url"], "https://first.example/a");
        assert_eq!(
            kept[0]["title"].as_str().unwrap().len(),
            neha::model::MAX_WEB_SOURCE_TITLE_BYTES
        );
        assert_eq!(
            kept[0]["snippet"].as_str().unwrap().len(),
            neha::model::MAX_WEB_SOURCE_SNIPPET_BYTES
        );
        assert_eq!(
            kept[0]["summary"].as_str().unwrap().len(),
            MAX_WEB_SEARCH_SUMMARY_BYTES
        );
        assert_eq!(parsed["note"], WEB_SEARCH_NOTE);
        assert!(
            kept.iter().all(|result| {
                let url = result["url"].as_str().expect("a URL");
                url == "https://first.example/a" || url.starts_with("https://result-")
            }),
            "the ftp, credential, and overlong URLs are skipped: {kept:?}"
        );
    }

    #[test]
    fn web_search_payload_drops_trailing_results_until_the_document_fits() {
        // Control characters expand sixfold in JSON, so ten maximally long
        // results exceed the head-and-tail truncation limit. The payload keeps
        // the longest prefix that still serializes whole; a truncated document
        // would parse as nothing and drop every host.
        let results: Vec<WebSearchResultItem> = (0..10)
            .map(|index| {
                let prefix = format!("https://r{index}.example/");
                let url = format!(
                    "{prefix}{}",
                    "a".repeat(MAX_WEB_SEARCH_URL_BYTES - prefix.len())
                );
                item(
                    &"\u{1}".repeat(200),
                    &url,
                    Some(&"\u{2}".repeat(300)),
                    Some(&"\u{3}".repeat(600)),
                )
            })
            .collect();

        let text = web_search_payload(&results, str::to_owned);

        assert!(text.len() <= MAX_WEB_SEARCH_PAYLOAD_BYTES);
        let parsed: serde_json::Value =
            serde_json::from_str(&text).expect("one whole JSON document");
        let kept = parsed["results"].as_array().expect("a results array");
        assert!(!kept.is_empty(), "some results still fit");
        assert!(
            kept.len() < MAX_WEB_SEARCH_RESULTS,
            "the hostile payload is larger than the bound: {kept:?}"
        );
        for (index, result) in kept.iter().enumerate() {
            assert_eq!(result["url"], results[index].url, "results stay a prefix");
        }
    }
}
