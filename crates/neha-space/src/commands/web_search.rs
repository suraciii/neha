//! Web search configuration commands.
//!
//! A Space's and a User's search configuration is non-secret: it records the
//! mode and dedicated backend. The API key lives sealed in `space_secrets`
//! under a fixed slot name, and every view derives `has_api_key` from that
//! row's presence, so no export, copy, or event ever carries a stale flag.

use neha::record::{Author, EventDraft, EventKind};
use neha::surface::{
    StoredWebSearchConfig, VaultSecret, WebSearchConfigView, WebSearchProviderKind,
    WebSearchSettingsView,
};
use serde_json::json;

use crate::error::ApiError;
use crate::identity::Account;
use neha_record::state::StateCollections as _;
use neha_record_sql::store::SecretWrite;

use super::authority::require_still_administers;
use super::{
    CommandContext, Outcome, append_with_secrets, existing, existing_outcome, recorded_outcome,
    replay_owned,
};

/// Refuses a dedicated backend this build does not route to yet.
///
/// The configuration type already carries every backend name so a later
/// release does not change the wire enum; this release routes only the
/// automatic DeepSeek reuse and the DeepSeek standalone API.
fn ensure_provider_supported(config: &StoredWebSearchConfig) -> Result<(), ApiError> {
    match config.provider {
        WebSearchProviderKind::Auto | WebSearchProviderKind::DeepSeek => Ok(()),
        _ => Err(ApiError::invalid_argument(
            "this web search backend is not available yet",
        )),
    }
}

/// The view of one scope's configuration and key presence.
fn config_view(config: Option<&StoredWebSearchConfig>, has_api_key: bool) -> WebSearchConfigView {
    match config {
        Some(config) => WebSearchConfigView::from_stored(config, has_api_key),
        None => WebSearchConfigView {
            has_api_key,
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
    context: &CommandContext<'_>,
    account: &Account,
    space_override: Option<(&StoredWebSearchConfig, bool)>,
    personal_override: Option<(&StoredWebSearchConfig, bool)>,
) -> Result<WebSearchSettingsView, ApiError> {
    let (space_config, personal_config, allow_personal) = {
        let state = context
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
                .has_web_search_key(Some(account.id))
                .await
                .map_err(|_| ApiError::internal("cannot read the personal web search key"))?,
        ),
        None => (None, false),
    };
    let deployment = match context.delegated_models() {
        Some((space_id, models)) => models
            .catalog(space_id)
            .await
            .ok()
            .map(|catalog| catalog.web_search),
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
    context: &CommandContext<'_>,
    account: &Account,
) -> Result<Outcome, ApiError> {
    let view = settings_view(context, account, None, None).await?;
    Ok(Outcome {
        committed: None,
        result: serde_json::to_value(view)
            .map_err(|error| ApiError::internal(error.to_string()))?,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Builds the sealed key write a set command carries, if any.
///
/// - an explicit non-empty key replaces the stored one;
/// - an explicit empty key or `clear_api_key` removes it;
/// - absent both keeps the stored key;
/// - naming both a key and the clear flag is a contradictory request.
fn key_write(
    context: &CommandContext<'_>,
    user: Option<neha::id::Id>,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
    has_stored_key: bool,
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
                    .delete_web_search_key_write(user)
                    .map_err(|_| ApiError::internal("cannot remove the web search key"))?,
            ),
            false,
        )),
        None => Ok((None, has_stored_key)),
    }
}

/// Changes the Space's web search configuration. Only the Space Owner or an
/// Admin may.
#[allow(clippy::too_many_arguments)]
pub(super) async fn space_web_search_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: neha::id::Id,
    fingerprint: String,
    config: StoredWebSearchConfig,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    let _roles = context.locks.roles().await;
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    require_still_administers(
        context,
        account,
        "only the Space Owner or an Admin changes the Space's web search configuration",
    )?;
    config.validate(false).map_err(ApiError::invalid_argument)?;
    ensure_provider_supported(&config)?;
    let standing_work_paused = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.standing_work_paused
    };
    let has_stored_key = context
        .secrets
        .has_web_search_key(None)
        .await
        .map_err(|_| ApiError::internal("cannot read the web search key"))?;
    let (secret_write, has_key_after) =
        key_write(context, None, api_key, clear_api_key, has_stored_key)?;
    let view = settings_view(context, account, Some((&config, has_key_after)), None).await?;
    let result =
        serde_json::to_value(&view).map_err(|error| ApiError::internal(error.to_string()))?;
    let draft = EventDraft::new(
        EventKind::SpaceUpdated,
        Author::User(account.id),
        json!({
            "welcome_bot": true,
            "standing_work_paused": standing_work_paused,
            "web_search": config,
        }),
    );
    let appended = append_with_secrets(
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_write.into_iter().collect(),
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

/// Changes the caller's personal web search configuration.
#[allow(clippy::too_many_arguments)]
pub(super) async fn personal_web_search_set(
    context: &CommandContext<'_>,
    account: &Account,
    command_id: neha::id::Id,
    fingerprint: String,
    config: StoredWebSearchConfig,
    api_key: Option<VaultSecret>,
    clear_api_key: bool,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) = replay_owned(context.store, command_id, &fingerprint, account).await? {
        return Ok(outcome);
    }
    if let Some(record) = existing(context.store, command_id, &fingerprint).await? {
        return existing_outcome(context.store, command_id, record).await;
    }
    let allow_personal = {
        let state = context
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
    let has_stored_key = context
        .secrets
        .has_web_search_key(Some(account.id))
        .await
        .map_err(|_| ApiError::internal("cannot read the personal web search key"))?;
    config.validate(false).map_err(ApiError::invalid_argument)?;
    ensure_provider_supported(&config)?;
    let (secret_write, has_key_after) = key_write(
        context,
        Some(account.id),
        api_key,
        clear_api_key,
        has_stored_key,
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
        context.store,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        secret_write.into_iter().collect(),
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
