//! The public Bot template link commands: publishing, reading, and revoking
//! one owner's static template snapshot.
//!
//! A published snapshot is served on the dedicated public origin without a
//! session. Only the Bot's owner may publish, read, or revoke the link; the
//! raw bearer token is sealed as an auxiliary secret and never reaches the
//! record, a log line, or a command result. Publishing again keeps an active
//! link's URL and replaces its snapshot in place; revoking leaves a tombstone
//! so a client can keep showing that the link was revoked.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::record::{
    Author, BotTemplateLinkPublished, BotTemplateLinkRevoked, EventDraft, EventKind,
};
use neha::surface::{BotTemplatePublish, BotTemplateRevoke, BotTemplateStatus};
use neha_record::store::read::BotTemplateLinkRow;
use neha_record_sql::store::SecretWrite;
use rand::Rng as _;

use crate::error::ApiError;
use crate::identity::Account;
use neha_space_api::responses::{
    BotTemplatePublishResult, BotTemplateRevokeResult, BotTemplateStatusResult,
};

use super::bot_template::{read_template_file, refuse_hard_blocks};
use super::{
    BotsEnv, Outcome, append, append_with_secrets, json_error, recorded_outcome, replay_owned,
    store_error,
};

/// The auxiliary-secret name that seals one Bot template link's token.
const TEMPLATE_LINK_SECRET_PREFIX: &str = "bot-template-public-link:";

fn template_link_secret_name(bot: Id) -> String {
    format!("{TEMPLATE_LINK_SECRET_PREFIX}{bot}")
}

/// The refusal when this deployment cannot serve public template links.
fn links_disabled() -> ApiError {
    ApiError::invalid_argument("public Bot template links are not enabled for this Space")
}

/// Whether this Space can generate and serve a public template link now.
fn links_available(context: &BotsEnv<'_>) -> bool {
    context
        .core
        .config
        .public_pages_enabled(context.core.deployment)
        && context.core.config.public_pages.origin.is_some()
}

/// Checks that `account` owns `bot`.
fn check_owned_bot(context: &BotsEnv<'_>, account: &Account, bot: Id) -> Result<(), ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    if state.owned_bot(bot, account.id).is_none() {
        return Err(ApiError::not_found("no such Bot"));
    }
    Ok(())
}

/// Checks that `account` owns `bot` and that it is not the owner's Primary
/// Bot, which never shares itself as a template.
fn check_owned_shareable_bot(
    context: &BotsEnv<'_>,
    account: &Account,
    bot: Id,
) -> Result<(), ApiError> {
    let state = context
        .core
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let Some(view) = state.owned_bot(bot, account.id) else {
        return Err(ApiError::not_found("no such Bot"));
    };
    if state.primary_bot(view.owner) == Some(bot) || state.manages_space(bot, account.id) {
        return Err(ApiError::forbidden(
            "the Primary Bot cannot be shared as a template",
        ));
    }
    Ok(())
}

/// Reads and validates the sealed token behind an active link.
///
/// The token must decode to 32 bytes whose SHA-256 is the row's stored hash;
/// a missing, corrupt, or mismatched secret fails closed instead of silently
/// rotating the public URL.
async fn active_link_token(
    context: &BotsEnv<'_>,
    bot: Id,
    token_hash: &str,
) -> Result<String, ApiError> {
    let token = context
        .secrets
        .provider_keys
        .get_named_secret(&template_link_secret_name(bot))
        .await
        .map_err(|_| ApiError::internal("the Bot template link could not be read"))?
        .ok_or_else(|| ApiError::internal("the Bot template link could not be read"))?;
    let raw = URL_SAFE_NO_PAD
        .decode(token.as_bytes())
        .map_err(|_| ApiError::internal("the Bot template link could not be read"))?;
    if raw.len() != 32 || super::public_links::public_link_token_hash(&raw) != token_hash {
        return Err(ApiError::internal(
            "the Bot template link could not be read",
        ));
    }
    Ok(token)
}

/// Whether a projected link row is active (published and not revoked).
fn link_is_active(link: &BotTemplateLinkRow) -> bool {
    link.token_hash.is_some() && link.revoked_at.is_none()
}

/// Strips the internal `user` replay marker a receipt recorded before schema
/// 78 carried, so a replay answers with the declared result shape alone.
///
/// The receipt's `actor_id` authorizes the replay now; no new result carries
/// the marker, so this only touches historical rows.
fn public_outcome(mut outcome: Outcome) -> Outcome {
    if let Some(object) = outcome.result.as_object_mut() {
        object.remove("user");
    }
    outcome
}

/// Restores the snapshot a failed publish replaced, or removes a new one.
async fn restore_snapshot(context: &BotsEnv<'_>, token_hash: &str, previous: Option<&[u8]>) {
    match previous {
        Some(bytes) => {
            let _ = context
                .files
                .blobs
                .put_public_template(token_hash, bytes)
                .await;
        }
        None => {
            let _ = context.files.blobs.delete_public_template(token_hash).await;
        }
    }
}

/// Publishes or updates one owned Bot's public read-only template link.
///
/// The first publish mints a 32-byte token, seals it as an auxiliary secret,
/// and stores the canonical template snapshot under the token's digest. A
/// later publish on the active link keeps the sealed token and URL and
/// replaces the snapshot in place. The event carries only the token digest;
/// the raw token is read back only by the owner's `bot_template_status`.
pub(super) async fn bot_template_publish(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotTemplatePublish,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(public_outcome(outcome));
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(public_outcome(outcome));
    }
    check_owned_shareable_bot(context, account, arguments.bot)?;
    if !links_available(context) {
        return Err(links_disabled());
    }
    let (template, _stored) = read_template_file(context, &arguments.file).await?;
    let _scan = refuse_hard_blocks(&template)?;
    let canonical = template.to_canonical_bytes().map_err(|error| {
        ApiError::invalid_argument(format!("the template is not valid: {error}"))
    })?;
    if neha::blob::digest(&canonical) != arguments.file {
        return Err(ApiError::internal(
            "the stored template bytes are not in canonical form",
        ));
    }
    let secret_name = template_link_secret_name(arguments.bot);
    let existing = context
        .core
        .store
        .reader()
        .bot_template_link(arguments.bot)
        .await
        .map_err(store_error)?;
    let active = existing.as_ref().is_some_and(link_is_active);
    let (token_hash, secret_writes, previous_snapshot) = if active {
        let row = existing.as_ref().expect("an active link has a row");
        let row_hash = row
            .token_hash
            .as_deref()
            .ok_or_else(|| ApiError::internal("the Bot template link could not be read"))?;
        let token = active_link_token(context, arguments.bot, row_hash).await?;
        if context
            .core
            .config
            .public_template_link(context.core.deployment, context.core.space_id, &token)
            .is_none()
        {
            return Err(ApiError::internal(
                "the Bot template link could not be read",
            ));
        }
        let previous = context.files.blobs.get_public_template(row_hash).await?;
        (row_hash.to_owned(), Vec::new(), Some(previous))
    } else {
        let mut raw = [0_u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let token_hash = super::public_links::public_link_token_hash(&raw);
        let token = URL_SAFE_NO_PAD.encode(raw);
        let ciphertext = context
            .secrets
            .provider_keys
            .seal_named_secret(&secret_name, token.as_bytes())
            .map_err(|_| ApiError::internal("the Bot template link could not be stored"))?;
        (
            token_hash,
            vec![SecretWrite::Upsert {
                name: secret_name.clone(),
                ciphertext,
            }],
            None,
        )
    };
    let result = BotTemplatePublishResult { bot: arguments.bot };
    let public_result = serde_json::to_value(&result).map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::BotTemplateLinkPublished,
        Author::User(account.id),
        serde_json::to_value(BotTemplateLinkPublished {
            bot: arguments.bot,
            token_hash: token_hash.clone(),
        })
        .map_err(json_error)?,
    );
    context
        .files
        .blobs
        .put_public_template(&token_hash, &canonical)
        .await?;
    let lookup_fingerprint = fingerprint.clone();
    let appended = match append_with_secrets(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(public_result.clone()),
        secret_writes,
    )
    .await
    {
        Ok(appended) => appended,
        Err(error) => {
            // An append can report an error after its transaction committed.
            // Restore the previous snapshot (or remove a fresh candidate) and
            // clear a candidate secret only when this call did not record the
            // link; an unknown commit keeps them so the public link matches
            // the event that did commit.
            let committed_or_unknown = match context.core.store.command(command_id).await {
                Ok(None) => false,
                Ok(Some(record)) => record.fingerprint == lookup_fingerprint,
                Err(_) => true,
            };
            if !committed_or_unknown {
                let previous = previous_snapshot
                    .as_ref()
                    .and_then(|bytes| bytes.as_deref());
                restore_snapshot(context, &token_hash, previous).await;
                if !active {
                    let _ = context
                        .secrets
                        .provider_keys
                        .delete_named_secret(&secret_name)
                        .await;
                }
            }
            return Err(error);
        }
    };
    if appended.existing {
        // A fresh token lost to an already recorded duplicate. An active
        // link's token is shared, and both calls wrote the same canonical
        // bytes, so its snapshot stays.
        if !active {
            let _ = context
                .files
                .blobs
                .delete_public_template(&token_hash)
                .await;
        }
        return Ok(public_outcome(
            recorded_outcome(context.core.store, command_id).await?,
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public_result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Returns one Bot's public template link state to its owner.
///
/// The URL is computed from the sealed token only when this deployment can
/// serve public template links; a disabled deployment reports no URL without
/// failing the read. The snapshot digest is read from the stored bytes, so a
/// missing snapshot reports `None`.
pub(super) async fn bot_template_status(
    context: &BotsEnv<'_>,
    account: &Account,
    _command_id: Id,
    _fingerprint: String,
    arguments: BotTemplateStatus,
) -> Result<Outcome, ApiError> {
    let bot = arguments.bot;
    check_owned_bot(context, account, bot)?;
    let Some(link) = context
        .core
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .map_err(store_error)?
    else {
        return status_outcome(BotTemplateStatusResult {
            bot,
            url: None,
            published_at: None,
            updated_at: None,
            revoked_at: None,
            snapshot: None,
        });
    };
    let (url, snapshot) = if link_is_active(&link) {
        let token_hash = link
            .token_hash
            .as_deref()
            .expect("an active link has a token hash");
        let token = active_link_token(context, bot, token_hash).await?;
        let url = context.core.config.public_template_link(
            context.core.deployment,
            context.core.space_id,
            &token,
        );
        let snapshot = context
            .files
            .blobs
            .get_public_template(token_hash)
            .await?
            .map(|bytes| neha::blob::digest(&bytes));
        (url, snapshot)
    } else {
        (None, None)
    };
    status_outcome(BotTemplateStatusResult {
        bot,
        url,
        published_at: Some(link.published_at),
        updated_at: Some(link.updated_at),
        revoked_at: link.revoked_at,
        snapshot,
    })
}

/// Wraps one read-only status answer as an outcome with no event.
fn status_outcome(result: BotTemplateStatusResult) -> Result<Outcome, ApiError> {
    Outcome::read(result)
}

/// Revokes one owned Bot's public template link, closing its snapshot first.
///
/// The snapshot is deleted before the sealed token and the tombstone event so
/// a failure or retry never serves a revoked link. Every step is idempotent:
/// a missing snapshot or token does not stop a retry, and an already revoked
/// link answers `revoked: false` without appending another event.
pub(super) async fn bot_template_revoke(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    arguments: BotTemplateRevoke,
) -> Result<Outcome, ApiError> {
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(public_outcome(outcome));
    }
    let _library = context.core.locks.library().await;
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(public_outcome(outcome));
    }
    let bot = arguments.bot;
    check_owned_bot(context, account, bot)?;
    let secret_name = template_link_secret_name(bot);
    let existing = context
        .core
        .store
        .reader()
        .bot_template_link(bot)
        .await
        .map_err(store_error)?;
    let Some(link) = existing else {
        return record_revoke_unchanged(context, account, command_id, fingerprint, bot).await;
    };
    if !link_is_active(&link) {
        // A tombstone means the snapshot and sealed token were already removed
        // before its revoke event committed. Clear any leftover secret
        // idempotently and answer without a new event.
        if let Some(token_hash) = link.token_hash.as_deref() {
            context
                .files
                .blobs
                .delete_public_template(token_hash)
                .await?;
        }
        context
            .secrets
            .provider_keys
            .delete_named_secret(&secret_name)
            .await
            .map_err(|_| ApiError::internal("the Bot template link could not be revoked"))?;
        return record_revoke_unchanged(context, account, command_id, fingerprint, bot).await;
    }
    let token_hash = link
        .token_hash
        .as_deref()
        .expect("an active link has a token hash");
    // Close the public snapshot first, then remove the sealed token; both
    // calls are idempotent so a retry after a partial failure can finish.
    context
        .files
        .blobs
        .delete_public_template(token_hash)
        .await?;
    context
        .secrets
        .provider_keys
        .delete_named_secret(&secret_name)
        .await
        .map_err(|_| ApiError::internal("the Bot template link could not be revoked"))?;
    let result = BotTemplateRevokeResult { bot, revoked: true };
    let public_result = serde_json::to_value(&result).map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::BotTemplateLinkRevoked,
        Author::User(account.id),
        serde_json::to_value(BotTemplateLinkRevoked { bot }).map_err(json_error)?,
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(public_result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return Ok(public_outcome(
            recorded_outcome(context.core.store, command_id).await?,
        ));
    }
    Ok(Outcome {
        committed: appended.events.last().map(|event| event.seq),
        result: public_result,
        queued: Vec::new(),
        events: appended.events,
    })
}

/// Records an idempotent revoke that changed no link state.
async fn record_revoke_unchanged(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
) -> Result<Outcome, ApiError> {
    let result = BotTemplateRevokeResult {
        bot,
        revoked: false,
    };
    let public_result = serde_json::to_value(&result).map_err(json_error)?;
    context
        .core
        .store
        .record_command_result(command_id, fingerprint, account.id, public_result.clone())
        .await
        .map_err(store_error)?;
    Ok(Outcome {
        committed: None,
        result: public_result,
        queued: Vec::new(),
        events: Vec::new(),
    })
}

/// Removes one deleted Bot's public snapshot and sealed token.
///
/// Called before the deletion event commits, so the public link stops serving
/// first and a retried deletion can finish removing anything already gone.
pub(super) async fn delete_template_link_assets(
    context: &BotsEnv<'_>,
    bot: Id,
    link: &BotTemplateLinkRow,
) -> Result<(), ApiError> {
    if let Some(token_hash) = link.token_hash.as_deref() {
        context
            .files
            .blobs
            .delete_public_template(token_hash)
            .await?;
    }
    context
        .secrets
        .provider_keys
        .delete_named_secret(&template_link_secret_name(bot))
        .await
        .map_err(|_| ApiError::internal("the Bot template link could not be removed"))?;
    Ok(())
}
