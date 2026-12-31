//! Web search configuration commands.
//!
//! A Space's and a User's search configuration is non-secret: it records the
//! mode and dedicated backend. The API key lives sealed in `space_secrets`
//! under a fixed slot name, and every view derives `has_api_key` from that
//! row's presence, so no export, copy, or event ever carries a stale flag.

use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    StoredWebSearchConfig, VaultSecret, WebSearchConfigView, WebSearchMode, WebSearchProviderKind,
    WebSearchSettingsView, WebSearchTestResult,
};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use crate::model::web_search::{
    ClientSearchPurpose, ClientSearchResolution, ClientSearchScope, WebSearchScope, provider_label,
    resolve_client_search, search_backend,
};
use neha_record::state::StateCollections as _;
use neha_record_sql::store::SecretWrite;

use super::authority::require_still_administers;
use super::{AccountsEnv, Outcome, append_with_secrets, recorded_outcome, replay_owned};

/// Confirms this build routes the dedicated backend a configuration names.
///
/// Every dedicated backend in the wire enum is routed: DeepSeek's standalone
/// API, Tavily, Brave Search, and a self-hosted SearXNG instance.
fn ensure_provider_supported(config: &StoredWebSearchConfig) -> Result<(), ApiError> {
    match config.provider {
        WebSearchProviderKind::Auto
        | WebSearchProviderKind::DeepSeek
        | WebSearchProviderKind::Tavily
        | WebSearchProviderKind::Brave
        | WebSearchProviderKind::Searxng => Ok(()),
    }
}

/// Refuses an API key for SearXNG, which is keyless.
fn reject_searxng_key(
    config: &StoredWebSearchConfig,
    api_key: Option<&VaultSecret>,
) -> Result<(), ApiError> {
    if config.provider == WebSearchProviderKind::Searxng
        && api_key.is_some_and(|secret| !secret.as_str().trim().is_empty())
    {
        return Err(ApiError::invalid_argument(
            "a SearXNG backend does not use an API key",
        ));
    }
    Ok(())
}

/// Whether a configuration write moved the scope's key slot to a different
/// backend or base URL.
///
/// A stored key is bound to the backend and base URL that were configured when
/// it was saved. Switching either without supplying a new key clears it in the
/// same event and secret write, so the old key is never sent to a new vendor.
/// A key with no stored configuration has no known binding and is cleared too.
fn search_slot_changed(
    previous: Option<&StoredWebSearchConfig>,
    next: &StoredWebSearchConfig,
) -> bool {
    previous.is_none_or(|previous| {
        key_slot(previous.provider) != key_slot(next.provider) || previous.base_url != next.base_url
    })
}

/// The key a provider family uses. Automatic and DeepSeek share the legacy
/// DeepSeek Search key slot, so toggling between them keeps a saved key.
fn key_slot(provider: WebSearchProviderKind) -> WebSearchProviderKind {
    match provider {
        WebSearchProviderKind::Auto | WebSearchProviderKind::DeepSeek => {
            WebSearchProviderKind::DeepSeek
        }
        other => other,
    }
}

/// The view of one scope's configuration and key presence.
fn config_view(config: Option<&StoredWebSearchConfig>, has_api_key: bool) -> WebSearchConfigView {
    match config {
        Some(config) => {
            WebSearchConfigView::from_stored(config, has_api_key).with_dedicated_key(has_api_key)
        }
        None => WebSearchConfigView {
            has_api_key,
            has_dedicated_key: has_api_key,
            ..WebSearchConfigView::automatic()
        },
    }
}

/// Builds the full settings view a client reads.
///
/// `space_override` and `personal_override` let a write report the view its
/// own event is about to produce before the event is committed, so the
/// recorded command result matches what a fresh read answers.
async fn settings_view(
    context: &AccountsEnv<'_>,
    account: &Account,
    space_override: Option<(&StoredWebSearchConfig, bool)>,
    personal_override: Option<(&StoredWebSearchConfig, bool)>,
) -> Result<WebSearchSettingsView, ApiError> {
    let (space_config, personal_config, allow_personal) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.space_web_search(),
            state.user_web_search(&account.id).cloned(),
            state.allow_personal_providers(),
        )
    };
    let (space_config, space_has_key) = match space_override {
        Some((config, has_key)) => (Some(config.clone()), has_key),
        None => (
            space_config,
            context
                .secrets
                .provider_keys
                .has_web_search_key(None)
                .await
                .map_err(|_| ApiError::internal("cannot read the web search key"))?,
        ),
    };
    let personal_visible = allow_personal;
    let (personal_config, personal_has_key) = match personal_override {
        Some((config, has_key)) => (Some(config.clone()), has_key),
        None if personal_visible => (
            personal_config,
            context
                .secrets
                .provider_keys
                .has_web_search_key(Some(account.id))
                .await
                .map_err(|_| ApiError::internal("cannot read the personal web search key"))?,
        ),
        None => (None, false),
    };
    let deployment = match context.billing.delegated_models(context.core.space_id) {
        Some((space_id, models)) => match context.core.identity.delegated_subject(account.id).await
        {
            Ok(subject) => models
                .catalog(space_id, subject)
                .await
                .ok()
                .map(|catalog| catalog.web_search),
            Err(error) => {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.subject_lookup_failed",
                    %space_id,
                    user_id = %account.id,
                    error = %error,
                    "cannot resolve delegated subject for web search settings view"
                );
                None
            }
        },
        None => None,
    };
    let space = config_view(space_config.as_ref(), space_has_key);
    let personal =
        personal_visible.then(|| config_view(personal_config.as_ref(), personal_has_key));
    let effective = if personal_visible && personal_config.is_some() {
        personal
            .clone()
            .unwrap_or_else(WebSearchConfigView::automatic)
    } else if space_config.is_some() {
        space.clone()
    } else if let Some(deployment) = &deployment {
        deployment.clone()
    } else {
        WebSearchConfigView::automatic()
    };
    let can_edit_space = account.role.administers();
    let can_edit_personal = allow_personal;
    Ok(WebSearchSettingsView {
        space,
        personal,
        deployment,
        effective,
        can_edit_space,
        can_edit_personal,
        can_configure: can_edit_space || can_edit_personal,
    })
}

/// Reads the web search settings the caller may read and edit.
pub(super) async fn web_search_get(
    context: &AccountsEnv<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let view = settings_view(context, account, None, None).await?;
    Outcome::read(view)
}

/// Builds the sealed key write a set command carries, if any.
///
/// - an explicit non-empty key replaces the stored one;
/// - an explicit empty key or `clear_api_key` removes it;
/// - absent both keeps the stored key;
/// - naming both a key and the clear flag is a contradictory request.
fn key_write(
    context: &AccountsEnv<'_>,
    user: Option<neha::id::Id>,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
    has_stored_key: bool,
    slot_changed: bool,
) -> Result<(Option<SecretWrite>, bool), ApiError> {
    if clear_api_key && api_key.is_some() {
        return Err(ApiError::invalid_argument(
            "choose either a new web search key or clearing it",
        ));
    }
    match api_key {
        Some(secret) => {
            let trimmed = secret.as_str().trim();
            if trimmed.is_empty() {
                Ok((
                    Some(
                        context
                            .secrets
                            .provider_keys
                            .delete_web_search_key_write(user)
                            .map_err(|_| ApiError::internal("cannot remove the web search key"))?,
                    ),
                    false,
                ))
            } else {
                Ok((
                    Some(
                        context
                            .secrets
                            .provider_keys
                            .seal_web_search_key_write(user, trimmed)
                            .map_err(|_| ApiError::internal("cannot seal the web search key"))?,
                    ),
                    true,
                ))
            }
        }
        None if clear_api_key => Ok((
            Some(
                context
                    .secrets
                    .provider_keys
                    .delete_web_search_key_write(user)
                    .map_err(|_| ApiError::internal("cannot remove the web search key"))?,
            ),
            false,
        )),
        None if slot_changed && has_stored_key => Ok((
            Some(
                context
                    .secrets
                    .provider_keys
                    .delete_web_search_key_write(user)
                    .map_err(|_| ApiError::internal("cannot remove the web search key"))?,
            ),
            false,
        )),
        None if slot_changed => Ok((None, false)),
        None => Ok((None, has_stored_key)),
    }
}

/// Changes the Space's web search configuration. Only the Space Owner or an
/// Admin may.
#[allow(clippy::too_many_arguments)]
pub(super) async fn space_web_search_set(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: neha::id::Id,
    fingerprint: String,
    config: StoredWebSearchConfig,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let _roles = context.core.locks.roles().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    require_still_administers(
        context.core.state,
        account,
        "only the Space Owner or an Admin changes the Space's web search configuration",
    )?;
    config.validate(false).map_err(ApiError::invalid_argument)?;
    ensure_provider_supported(&config)?;
    reject_searxng_key(&config, api_key.as_ref())?;
    let (automations_paused, previous) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (state.automations_paused, state.space_web_search())
    };
    let has_stored_key = context
        .secrets
        .provider_keys
        .has_web_search_key(None)
        .await
        .map_err(|_| ApiError::internal("cannot read the web search key"))?;
    let slot_changed = search_slot_changed(previous.as_ref(), &config);
    let (secret_write, has_key_after) = key_write(
        context,
        None,
        api_key,
        clear_api_key,
        has_stored_key,
        slot_changed,
    )?;
    let view = settings_view(context, account, Some((&config, has_key_after)), None).await?;
    let result =
        serde_json::to_value(&view).map_err(|error| ApiError::internal(error.to_string()))?;
    let draft = EventDraft::new(
        EventKind::SpaceUpdated,
        Author::User(account.id),
        json!({
            "welcome_bot": true,
            "automations_paused": automations_paused,
            "web_search": config,
        }),
    );
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_write.into_iter().collect(),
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

/// Changes the caller's personal web search configuration.
#[allow(clippy::too_many_arguments)]
pub(super) async fn personal_web_search_set(
    context: &AccountsEnv<'_>,
    account: &Account,
    command_id: neha::id::Id,
    fingerprint: String,
    config: StoredWebSearchConfig,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    let (allow_personal, previous) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.allow_personal_providers(),
            state.user_web_search(&account.id).cloned(),
        )
    };
    if !allow_personal {
        return Err(ApiError::invalid_argument(
            "Personal Providers are disabled in this Space",
        ));
    }
    let has_stored_key = context
        .secrets
        .provider_keys
        .has_web_search_key(Some(account.id))
        .await
        .map_err(|_| ApiError::internal("cannot read the personal web search key"))?;
    config.validate(false).map_err(ApiError::invalid_argument)?;
    ensure_provider_supported(&config)?;
    reject_searxng_key(&config, api_key.as_ref())?;
    let slot_changed = search_slot_changed(previous.as_ref(), &config);
    let (secret_write, has_key_after) = key_write(
        context,
        Some(account.id),
        api_key,
        clear_api_key,
        has_stored_key,
        slot_changed,
    )?;
    let view = settings_view(context, account, None, Some((&config, has_key_after))).await?;
    let result =
        serde_json::to_value(&view).map_err(|error| ApiError::internal(error.to_string()))?;
    let draft = EventDraft::new(
        EventKind::UserWebSearchSet,
        Author::User(account.id),
        json!({
            "user": account.id,
            "web_search": config,
        }),
    );
    let appended = append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_write.into_iter().collect(),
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

/// The query a diagnostic Test sends to the saved backend.
const WEB_SEARCH_TEST_QUERY: &str = "Neha web search connectivity test";

/// Tests one scope's saved web search configuration with one live search.
///
/// The test is diagnostic: it resolves the saved configuration and key for the
/// named scope, runs the search outside any state lock, and records no Usage
/// row and no Deployment debit. A provider in its cooldown window is still
/// attempted, because Test is the User's way to check recovery.
pub(super) async fn web_search_test(
    context: &AccountsEnv<'_>,
    account: &Account,
    personal: bool,
) -> Result<Outcome, ApiError> {
    if personal {
        let allow_personal = {
            let state = context
                .core
                .state
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            state.allow_personal_providers()
        };
        if !allow_personal {
            return Err(ApiError::invalid_argument(
                "Personal Providers are disabled in this Space",
            ));
        }
    } else {
        require_still_administers(
            context.core.state,
            account,
            "only the Space Owner or an Admin tests the Space's web search configuration",
        )?;
    }
    // Snapshot the saved configuration and the key slots' bindings, then drop
    // the state lock before any secret read or network call.
    let (config, effective_scope, search_scope) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let stored = if personal {
            state.user_web_search(&account.id).cloned()
        } else {
            state.space_web_search()
        };
        let effective_scope = if personal {
            WebSearchScope::Personal
        } else if stored.is_some() {
            WebSearchScope::Space
        } else {
            WebSearchScope::Default
        };
        let config = stored.unwrap_or_default();
        let search_scope = ClientSearchScope::for_effective(
            &state,
            account.id,
            personal,
            effective_scope,
            &config,
        );
        (config, effective_scope, search_scope)
    };
    let subject = if let Some((space_id, _)) =
        context.billing.delegated_models(context.core.space_id)
    {
        context.core.identity
            .delegated_subject(account.id)
            .await
            .map_err(|error| {
                tracing::warn!(
                    target: "neha::billing",
                    event = "billing.subject_lookup_failed",
                    %space_id,
                    user_id = %account.id,
                    error = %error,
                    "failing closed because delegated subject could not be resolved for web search test"
                );
                ApiError::unavailable(
                    "cannot verify Account identity for web search right now; try again",
                )
            })?
    } else {
        None
    };
    let resolved = resolve_client_search(
        context.billing.client,
        &search_scope,
        context.secrets.provider_keys,
        context.billing.delegated_models(context.core.space_id),
        subject.clone(),
        account.id,
        personal,
        effective_scope,
        &config,
        ClientSearchPurpose::Test,
    )
    .await
    .and_then(ClientSearchResolution::into_resolved);
    let Some(resolved) = resolved else {
        let deployment_unavailable =
            match context.billing.delegated_models(context.core.space_id) {
                Some((space_id, models)) => models
                    .catalog(space_id, subject)
                    .await
                    .ok()
                    .is_some_and(|catalog| {
                        let view = catalog.web_search;
                        view.mode != WebSearchMode::Auto
                            || view.provider != WebSearchProviderKind::Auto
                            || view.has_api_key
                    }),
                None => false,
            };
        return test_outcome(WebSearchTestResult {
            ok: false,
            provider: config.provider,
            provider_name: provider_label(config.provider).to_owned(),
            result_count: 0,
            error: Some(no_test_source_error(&config, deployment_unavailable)),
        });
    };
    let result = match neha_model_client::web::search(
        context.billing.client,
        search_backend(resolved.provider),
        &resolved.base_url,
        &resolved.api_key,
        WEB_SEARCH_TEST_QUERY,
    )
    .await
    {
        Ok(found) => WebSearchTestResult {
            ok: true,
            provider: resolved.provider,
            provider_name: resolved.provider_name,
            result_count: found.results.len(),
            error: None,
        },
        Err(error) => failed_test_result(
            resolved.provider,
            &resolved.provider_name,
            &error,
            &resolved.api_key,
        ),
    };
    test_outcome(result)
}

/// Wraps one diagnostic test result as a read-only command outcome.
fn test_outcome(result: WebSearchTestResult) -> Result<Outcome, ApiError> {
    Outcome::read(result)
}

/// Explains why a scope's saved configuration resolved no search source.
fn no_test_source_error(config: &StoredWebSearchConfig, deployment_unavailable: bool) -> String {
    let mut message = if config.names_provider() {
        let backend = provider_label(config.provider);
        match config.provider {
            WebSearchProviderKind::Searxng => {
                format!("the {backend} backend has no usable base URL")
            }
            _ => format!("the {backend} backend has no usable API key or DeepSeek Provider"),
        }
    } else {
        "no web search source is connected; save a Search API key or enable a DeepSeek Provider"
            .to_owned()
    };
    if deployment_unavailable && !config.names_provider() {
        message.push_str("; the Deployment's web search is unavailable for this Space");
    }
    message
}

/// Maps one failed test search to a safe result that never echoes the key.
fn failed_test_result(
    provider: WebSearchProviderKind,
    provider_name: &str,
    error: &neha_model_client::web::WebError,
    api_key: &str,
) -> WebSearchTestResult {
    let mut message = error.to_string();
    if !api_key.is_empty() {
        let secrets = neha::redact::SecretSet::single(api_key);
        message = secrets.scrub_text(&message);
        if secrets.contains_unredacted_in_text(&message) {
            message = "the web search request failed".to_owned();
        }
    }
    WebSearchTestResult {
        ok: false,
        provider,
        provider_name: provider_name.to_owned(),
        result_count: 0,
        error: Some(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_test_never_echoes_the_api_key() {
        let key = "sk-web-search-test-sentinel";
        let error = neha_model_client::web::WebError::Transport(format!(
            "the Provider rejected the key {key}"
        ));
        let result = failed_test_result(WebSearchProviderKind::Tavily, "Tavily", &error, key);
        assert!(!result.ok);
        assert_eq!(result.provider, WebSearchProviderKind::Tavily);
        assert_eq!(result.provider_name, "Tavily");
        assert_eq!(result.result_count, 0);
        let message = result.error.expect("a failure reason");
        assert!(!message.contains(key), "{message}");
        assert!(message.contains("failed") || message.contains("Provider"));
    }

    #[test]
    fn a_missing_source_explains_each_backend() {
        let config = |provider| StoredWebSearchConfig {
            provider,
            ..StoredWebSearchConfig::default()
        };
        assert!(
            no_test_source_error(&config(WebSearchProviderKind::Searxng), false)
                .contains("base URL")
        );
        assert!(
            no_test_source_error(&config(WebSearchProviderKind::Tavily), false).contains("API key")
        );
        assert!(
            no_test_source_error(&config(WebSearchProviderKind::Auto), false).contains("source")
        );
        let deployment = no_test_source_error(&config(WebSearchProviderKind::Auto), true);
        assert!(deployment.contains("Deployment"), "{deployment}");
        assert!(
            deployment.contains("unavailable for this Space"),
            "{deployment}"
        );
    }
}
