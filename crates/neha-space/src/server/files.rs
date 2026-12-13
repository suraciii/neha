//! File, Run image, Bot file and message, and Page content HTTP endpoints.

use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Path as PathParams, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::Author;
use serde::Deserialize;
use serde_json::Value;

use crate::blobs::{BlobStream, Blobs};
use crate::commands::{self, hot_is_newer};
use crate::state::{RunView, StateAccess};

use super::{ApiError, Authed, SpaceServer, bearer};

#[cfg(any(test, feature = "test-support"))]
mod image_read_pause {
    use std::collections::HashMap;
    use std::sync::{Arc, LazyLock, Mutex};

    use neha::id::Id;
    use tokio::sync::Notify;

    type Pause = (Arc<Notify>, Arc<Notify>);

    static PAUSES: LazyLock<Mutex<HashMap<(Id, Id), Pause>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    pub(super) fn pause(run: Id, action: Id) -> Pause {
        let pause = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        PAUSES
            .lock()
            .expect("action image pause lock")
            .insert((run, action), pause.clone());
        pause
    }

    pub(super) async fn reached(run: Id, action: Id) {
        let pause = PAUSES
            .lock()
            .ok()
            .and_then(|mut pauses| pauses.remove(&(run, action)));
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn pause_action_image_after_snapshot_for_test(
    run: Id,
    action: Id,
) -> (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    image_read_pause::pause(run, action)
}

#[derive(Deserialize)]
pub(super) struct UploadQuery {
    name: String,
    media_type: String,
}

#[derive(Deserialize)]
pub(super) struct DownloadQuery {
    inline: Option<String>,
}

/// Stores the request body as a File of a Conversation the account can read.
pub(super) async fn file_upload(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(chat): PathParams<String>,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, ApiError> {
    let chat = chat
        .parse()
        .map_err(|_| ApiError::not_found("no such Conversation"))?;
    // An upload writes a File, so a frozen Space or a Member who left refuses
    // it before its bytes are prepared for the record.
    let context = server.command_context();
    commands::admit_write_gate(&context, account.id, true, true).await?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a File must be at most 32 MiB",
            ));
        }
        Err(_) => {
            return Err(ApiError::invalid_argument(
                "the request body could not be read",
            ));
        }
    };
    let prepared = commands::prepare_file(
        &server.state,
        &server.blobs,
        account.id,
        chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes,
        },
    )
    .await?;
    let (is_group, bot) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.is_threaded_container(chat),
            state.chats.get(&chat).map(|chat| chat.bot),
        )
    };
    let outcome = {
        let _group = if is_group {
            Some(server.locks.groups().lock_many(&[chat]).await)
        } else {
            None
        };
        let _admit = if let Some(bot) = bot {
            Some(server.runs.admit(bot).await)
        } else {
            None
        };
        let upload_lock = server.upload_lock(chat);
        let _upload = upload_lock.lock().await;
        commands::record_prepared_file(
            &server.store,
            &server.state,
            account.id,
            Author::User(account.id),
            chat,
            prepared,
        )
        .await?
    };

    Ok(Json(outcome.result).into_response())
}

/// Sends the bytes of a File in a Chat the account owns.
pub(super) async fn file_download(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    headers: HeaderMap,
    PathParams(id): PathParams<String>,
    query: Query<DownloadQuery>,
) -> Result<Response, ApiError> {
    let id = id
        .parse()
        .map_err(|_| ApiError::not_found("no such File"))?;
    let file = server
        .store
        .reader()
        .file_by_id(id)
        .await
        .map_err(|_| ApiError::internal("the File could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such File"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(file.chat, account.id) {
            return Err(ApiError::not_found("no such File"));
        }
    };
    let inline = query
        .0
        .inline
        .is_some_and(|value| matches!(value.as_str(), "1" | "true"));
    let disposition = if inline {
        let media_type = file
            .media_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !matches!(
            media_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) {
            return Err(ApiError::invalid_argument(
                "only safe raster images can be shown inline",
            ));
        }
        "inline"
    } else {
        "attachment"
    };
    let disposition = file_disposition(&file.name, disposition);
    blob_response(
        &server.blobs,
        &headers,
        &file.sha256,
        &file.media_type,
        Some(&disposition),
    )
    .await
}

/// Serves the picture one recorded action made.
///
/// A picture is not a File: it has no name, Chat, or Message. The record names
/// it by its Blob digest under one action, and this route serves that digest
/// only to the User the run acts for. A generic Blob route would expose a
/// skill's script bytes too, so the record decides what a caller may read.
pub(super) async fn run_action_image(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    headers: HeaderMap,
    PathParams((run, action)): PathParams<(String, String)>,
) -> Result<Response, ApiError> {
    let run = run
        .parse()
        .map_err(|_| ApiError::not_found("no such picture"))?;
    let action = action
        .parse()
        .map_err(|_| ApiError::not_found("no such picture"))?;
    let mut projected = server
        .store
        .reader()
        .action_image(run, action)
        .await
        .map_err(|_| ApiError::internal("the picture could not be read"))?;
    #[cfg(any(test, feature = "test-support"))]
    image_read_pause::reached(run, action).await;
    let reread = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        !state.runs.contains_key(&run)
            && projected
                .as_ref()
                .is_some_and(|snapshot| snapshot.status.is_active())
    };
    if reread {
        projected = server
            .store
            .reader()
            .action_image(run, action)
            .await
            .map_err(|_| ApiError::internal("the picture could not be read"))?;
    }
    let (digest, terminal_chat) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let hot = state.runs.get(&run);
        let use_hot = hot.is_some_and(|hot| {
            projected
                .as_ref()
                .is_none_or(|projected| hot_is_newer(projected.seq, projected.status, hot))
        });
        if use_hot {
            let hot = hot.expect("the Hot branch carries a Run");
            if hot.acting != account.id {
                return Err(ApiError::not_found("no such picture"));
            }
            let digest = picture_for_action(hot, action)
                .ok_or_else(|| ApiError::not_found("no such picture"))?;
            (digest, (!hot.status.is_active()).then_some(hot.chat))
        } else {
            let projected = projected
                .as_ref()
                .ok_or_else(|| ApiError::not_found("no such picture"))?;
            if projected.run != run
                || projected.acting != account.id
                || !projected.status.is_terminal()
            {
                return Err(ApiError::not_found("no such picture"));
            }
            let digest = projected
                .digest
                .clone()
                .ok_or_else(|| ApiError::not_found("no such picture"))?;
            (digest, Some(projected.chat))
        }
    };
    if let Some(chat) = terminal_chat {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // The retained image follows the source container's current access.
        if !state.reads_container(chat, account.id) {
            return Err(ApiError::not_found("no such picture"));
        }
    }
    blob_response(&server.blobs, &headers, &digest, "image/jpeg", None).await
}

fn picture_for_action(run: &RunView, action: Id) -> Option<String> {
    run.actions
        .iter()
        .find(|view| view.id == action)
        .and_then(|view| view.image.clone())
}

/// Returns the binding of the request's Bot run token along with the raw
/// bearer token string so write endpoints can scrub it from recorded content.
async fn bot_bearer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<(crate::state::BotToken, String), ApiError> {
    let raw = bearer(headers).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "a Bot run token is required",
        )
    })?;
    let raw_owned = raw.to_owned();
    let token = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runtime = server
            .runtime
            .lock()
            .map_err(|_| ApiError::internal("runtime state lock"))?;
        runtime.bot_token(&state, raw).ok_or_else(|| {
            ApiError::new(
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthorized,
                "the Bot run token is not valid",
            )
        })?
    };
    if !server.delegated_member_active(token.acting).await? {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the Bot run token is not valid",
        ));
    }
    Ok((token, raw_owned))
}

/// One Vault entry whose sealed payload a Bot write must be scrubbed of.
type VaultScrubRef = (Id, Id, Option<Id>, bool, Option<neha::vault::VaultSchema>);

/// Builds a [`crate::vault::SecretSet`] covering the Bot's `NEHA_BOT_TOKEN`
/// and every accessible or Computer-delivered Vault `secret` value.
///
/// Fails closed if state cannot be locked, Vault values cannot be loaded, or
/// a Vault entry already delivered to this Bot's Computer cannot be opened.
async fn bot_write_scrubber(
    server: &SpaceServer,
    token: &crate::state::BotToken,
    raw_token: &str,
) -> Result<crate::vault::SecretSet, ApiError> {
    let mut builder = crate::vault::SecretSet::builder();
    builder.add_secret(raw_token);

    let vault_refs: Vec<VaultScrubRef> = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let delivered_ids: std::collections::HashSet<Id> = state
            .bots
            .get(&token.bot)
            .map(|bot| state.vault_uses_on(bot.computer).into_iter().collect())
            .unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        let mut refs = Vec::new();
        for entry in state.usable_vault_entries(token.acting, token.bot, Some(token.run)) {
            if entry.kind == neha::vault::VaultKind::Secret && seen.insert(entry.entry) {
                let delivered = delivered_ids.contains(&entry.entry);
                refs.push((
                    entry.entry,
                    entry.owner,
                    entry.sealed,
                    delivered,
                    entry.entry_schema(),
                ));
            }
        }
        for entry_id in delivered_ids {
            if let Some(entry) = state.vault_entry(entry_id)
                && entry.owner == token.acting
                && entry.kind == neha::vault::VaultKind::Secret
                && seen.insert(entry.entry)
            {
                refs.push((
                    entry.entry,
                    entry.owner,
                    entry.sealed,
                    true,
                    entry.entry_schema(),
                ));
            }
        }
        refs
    };

    if !vault_refs.is_empty() {
        let ids: Vec<Id> = vault_refs.iter().map(|(id, ..)| *id).collect();
        let rows = server
            .store
            .record()
            .vault_values_for(&ids)
            .await
            .map_err(|_| ApiError::unavailable("cannot read Vault values for redaction"))?;
        for (entry, owner, sealed, delivered, schema) in vault_refs {
            match crate::vault::open_stored_vault_value(
                &server.secrets,
                entry,
                owner,
                sealed,
                &rows,
            ) {
                Ok(plaintext) => {
                    // Each secret field is scrubbed on its own; the JSON
                    // envelope that carries them is not a secret.
                    let Some(fields) =
                        crate::vault::scrub_field_values(schema.as_ref(), &plaintext)
                    else {
                        if delivered {
                            return Err(ApiError::unavailable("cannot verify Vault redaction"));
                        }
                        continue;
                    };
                    // Short values are still secrets: the set registers every
                    // plain spelling and only gates the encoded forms.
                    for value in fields {
                        builder.add_secret(&value);
                    }
                }
                Err(_) if delivered => {
                    return Err(ApiError::unavailable("cannot verify Vault redaction"));
                }
                Err(_) => {}
            }
        }
    }

    Ok(builder.build())
}

/// Scrubs text submitted over a `NEHA_BOT_TOKEN`-authenticated write endpoint,
/// refusing content that still hides an unredactable secret.
fn scrub_bot_write_text(
    scrubber: &crate::vault::SecretSet,
    text: &str,
) -> Result<String, ApiError> {
    let scrubbed = scrubber.scrub_text(text);
    if scrubber.contains_unredacted_in_text(&scrubbed) {
        return Err(ApiError::invalid_argument(
            "the content carried a secret that cannot be recorded",
        ));
    }
    Ok(scrubbed)
}

/// Refuses a write a Subagent's token must never make.
///
/// A Subagent answers its parent, not the User. Its token therefore reads the
/// Conversation's Files and does nothing else: no Message, File upload, or
/// Page can reach the Chat behind the parent's back.
fn refuse_subagent_write(token: &crate::state::BotToken) -> Result<(), ApiError> {
    if token.subagent.is_some() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            ErrorCode::Forbidden,
            "a Subagent cannot post a Message, upload a File, or save a Page; return the result to the parent Bot",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct BotMessageRequest {
    chat: Option<Id>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    file: Option<Id>,
    #[serde(default)]
    to: Option<Id>,
    #[serde(default)]
    command: Option<Id>,
}

/// Posts a Message as the Bot whose run token authorized the request.
pub(super) async fn bot_message(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Json(request): Json<BotMessageRequest>,
) -> Result<Json<Value>, ApiError> {
    let (token, raw_token) = bot_bearer(&server, &headers).await?;
    refuse_subagent_write(&token)?;
    // A Message is a write; the bearer already checked the acting Member.
    let context = server.command_context();
    commands::admit_write_gate(&context, token.acting, true, false).await?;
    let scrubber = bot_write_scrubber(&server, &token, &raw_token).await?;
    let text = scrub_bot_write_text(&scrubber, &request.text)?;
    let chat = request.chat.unwrap_or(token.chat);
    let outcome = if let Some(to) = request.to {
        let file = request.file.map(|file| file.to_string());
        let command = request.command.unwrap_or_else(|| {
            Id::from_deterministic(
                token.run.timestamp_ms(),
                &[
                    token.run.as_uuid().as_bytes(),
                    chat.as_uuid().as_bytes(),
                    to.as_uuid().as_bytes(),
                    text.as_bytes(),
                    file.as_deref().unwrap_or("").as_bytes(),
                ],
            )
        });
        commands::bot_handoff_message(
            commands::HandoffDeps {
                store: &server.store,
                state: &server.state,
                runtime: &server.runtime,
                groups: server.locks.groups(),
                runs: &server.runs,
            },
            commands::HandoffRequest {
                token: &token,
                chat,
                to,
                text,
                file: request.file,
            },
            command,
            server.standing.limits.max_thread_handoffs,
        )
        .await?
    } else {
        // Bot Messages serialize with Board grants as well as Group membership.
        let is_group = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .is_threaded_container(chat);
        let _group = if is_group {
            Some(server.locks.groups().lock_many(&[chat]).await)
        } else {
            None
        };
        let _admit = server.runs.admit(token.bot).await;
        commands::bot_message(
            &server.store,
            &server.state,
            &server.runtime,
            &token,
            chat,
            text,
            request.file,
        )
        .await?
    };
    for bot in outcome.queued {
        server.runs.enqueue_deps(&server.run_deps(), bot);
    }

    Ok(Json(outcome.result))
}

/// Stores the request body as a File of the Chat a Bot's run token names.
pub(super) async fn bot_file_upload(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    refuse_subagent_write(&token)?;
    // An upload is a write; the bearer already checked the acting Member.
    let context = server.command_context();
    commands::admit_write_gate(&context, token.acting, true, false).await?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a File must be at most 32 MiB",
            ));
        }
        Err(_) => {
            return Err(ApiError::invalid_argument(
                "the request body could not be read",
            ));
        }
    };
    let prepared = commands::prepare_file(
        &server.state,
        &server.blobs,
        token.acting,
        token.chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes,
        },
    )
    .await?;
    // A Board upload takes the container lock before the target Bot's admit.
    let is_group = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .is_threaded_container(token.chat);
    let outcome = {
        let _group = if is_group {
            Some(server.locks.groups().lock_many(&[token.chat]).await)
        } else {
            None
        };
        let _admit = server.runs.admit(token.bot).await;
        let upload_lock = server.upload_lock(token.chat);
        let _upload = upload_lock.lock().await;
        commands::ensure_bot_token_live(&server.state, &server.runtime, &token)?;
        commands::record_prepared_file(
            &server.store,
            &server.state,
            token.acting,
            Author::Bot(token.bot),
            token.chat,
            prepared,
        )
        .await?
    };

    Ok(Json(outcome.result))
}

/// Whether a Bot run token may read Files and Pages in its own Conversation.
///
/// Group and Board items follow the container's live Grants, not global Bot
/// Access, so an OwnerOnly Bot on a shared container can serve a non-owner
/// acting User while revoking the User's Grant refuses access.
fn bot_reads_conversation(state: &crate::state::State, token: &crate::state::BotToken) -> bool {
    if state.is_threaded_container(token.chat) {
        state.reads_container(token.chat, token.acting)
            && state
                .bot_container_role(token.chat, token.bot)
                .is_some_and(|role| role.includes(neha::record::GroupRole::Post))
    } else {
        state
            .reads_chat(token.chat, token.acting)
            .is_some_and(|chat| chat.bot == token.bot)
    }
}

/// Lists the readable Pages and Files in the Conversation a Bot's run token names.
pub(super) async fn bot_library(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let page_ids = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        state
            .page_acls
            .iter()
            .filter_map(|(id, acl)| {
                (acl.source_chat == token.chat && state.page_readable(*id, token.acting))
                    .then_some(*id)
            })
            .collect::<Vec<_>>()
    };
    let reader = server.store.reader();
    let mut pages = Vec::new();
    for id in page_ids {
        if let Some(page) = reader
            .page_by_id(id)
            .await
            .map_err(|_| ApiError::internal("the Page could not be read"))?
        {
            pages.push(crate::store::read::page_summary(page, token.acting));
        }
    }
    pages.sort_by_key(|page| std::cmp::Reverse((page.updated, page.id)));
    let files = reader
        .files_after(token.chat, neha::seq::Seq::ZERO)
        .await
        .map_err(|_| ApiError::internal("the Files could not be read"))?;
    let result = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
        pages.retain(|page| state.page_readable(page.id, token.acting));
        serde_json::to_value(commands::responses::BoardLibraryResult { pages, files })
            .map_err(|_| ApiError::internal("the Library could not be serialized"))?
    };
    Ok(Json(result))
}

/// Sends the bytes of a File in the Chat a Bot's run token names.
pub(super) async fn bot_file_download(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(id): PathParams<String>,
) -> Result<Response, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let id = id
        .parse()
        .map_err(|_| ApiError::not_found("no such File"))?;
    let file = server
        .store
        .reader()
        .files_in_scope(token.chat, vec![id])
        .await
        .map_err(|_| ApiError::internal("the File could not be read"))?
        .remove(&id)
        .ok_or_else(|| ApiError::not_found("no such File"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if file.chat != token.chat || !bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such File"));
        }
    };
    let disposition = file_disposition(&file.name, "attachment");
    blob_response(
        &server.blobs,
        &headers,
        &file.sha256,
        &file.media_type,
        Some(&disposition),
    )
    .await
}

/// Sends the current HTML content of one Page in the Conversation a Bot's run token names.
pub(super) async fn bot_page_download(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(page): PathParams<String>,
) -> Result<Response, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let id = page
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let page = server
        .store
        .reader()
        .page_by_id(id)
        .await
        .map_err(|_| ApiError::internal("the Page could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let in_scope = state
            .page_acls
            .get(&page.id)
            .is_some_and(|acl| acl.source_chat == token.chat);
        if !in_scope
            || !bot_reads_conversation(&state, &token)
            || !state.page_readable(page.id, token.acting)
        {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    let filename = format!("{}.html", page.id);
    let disposition = file_disposition(&filename, "attachment");
    blob_response(
        &server.blobs,
        &headers,
        &page.sha256,
        &page.media_type,
        Some(&disposition),
    )
    .await
}

/// The query a Bot's Page save names.
#[derive(Deserialize)]
pub(super) struct PageSaveQuery {
    /// The caller's command identifier, so a retry changes nothing new.
    command: Id,
    /// The title a create uses. An update keeps the Page's current title.
    #[serde(default)]
    title: Option<String>,
}

/// Reads a Page save's body, refusing the sizes the route does not accept.
fn page_body(body: Result<Bytes, BytesRejection>) -> Result<Vec<u8>, ApiError> {
    match body {
        Ok(bytes) => Ok(bytes.to_vec()),
        Err(BytesRejection::FailedToBufferBody(FailedToBufferBody::LengthLimitError(_))) => {
            Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::InvalidArgument,
                "a Page must be at most 2 MiB",
            ))
        }
        Err(_) => Err(ApiError::invalid_argument(
            "the request body could not be read",
        )),
    }
}

/// Creates a Page as the Bot whose run token authorized the request.
pub(super) async fn bot_page_create(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    query: Result<Query<PageSaveQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let (token, raw_token) = bot_bearer(&server, &headers).await?;
    refuse_subagent_write(&token)?;
    // Creating a Page is a write; the bearer already checked the acting Member.
    let context = server.command_context();
    commands::admit_write_gate(&context, token.acting, true, false).await?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page needs a command and a title"))?;
    let bytes = page_body(body)?;
    let scrubber = bot_write_scrubber(&server, &token, &raw_token).await?;
    let title = query
        .title
        .map(|title| scrub_bot_write_text(&scrubber, &title))
        .transpose()?;
    let bytes = match std::str::from_utf8(&bytes) {
        Ok(html) => scrub_bot_write_text(&scrubber, html)?.into_bytes(),
        Err(_) => bytes,
    };
    let _library = server.locks.library().await;
    let _admit = server.runs.admit(token.bot).await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.runtime,
        &server.blobs,
        &token,
        commands::PageSave {
            page: None,
            title,
            bytes,
            command: query.command,
        },
    )
    .await?;

    Ok(Json(outcome.result))
}

/// Saves the next version of a Page as the Bot whose run token authorized it.
pub(super) async fn bot_page_save(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(page): PathParams<String>,
    query: Result<Query<PageSaveQuery>, QueryRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, ApiError> {
    let (token, raw_token) = bot_bearer(&server, &headers).await?;
    refuse_subagent_write(&token)?;
    // Saving a Page is a write; the bearer already checked the acting Member.
    let context = server.command_context();
    commands::admit_write_gate(&context, token.acting, true, false).await?;
    let page = page
        .parse()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page save needs a command"))?;
    let bytes = page_body(body)?;
    let scrubber = bot_write_scrubber(&server, &token, &raw_token).await?;
    let title = query
        .title
        .map(|title| scrub_bot_write_text(&scrubber, &title))
        .transpose()?;
    let bytes = match std::str::from_utf8(&bytes) {
        Ok(html) => scrub_bot_write_text(&scrubber, html)?.into_bytes(),
        Err(_) => bytes,
    };
    let _library = server.locks.library().await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.runtime,
        &server.blobs,
        &token,
        commands::PageSave {
            page: Some(page),
            title,
            bytes,
            command: query.command,
        },
    )
    .await?;

    Ok(Json(outcome.result))
}

/// Serves the current HTML of a Page the account may read.
///
/// The document is sandboxed by the client and carries its own strict policy:
/// no network, no host resources, no frames, no forms, and no navigation. The
/// route is authorized on every request, so revoking access takes effect for
/// a frame that is already open when it reloads.
pub(super) async fn page_content(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(page): PathParams<String>,
) -> Result<Response, ApiError> {
    let page = page
        .parse::<Id>()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let page = server
        .store
        .reader()
        .page_by_id(page)
        .await
        .map_err(|_| ApiError::internal("the Page could not be read"))?
        .ok_or_else(|| ApiError::not_found("no such Page"))?;
    let current = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.page_readable(page.id, account.id) {
            return Err(ApiError::not_found("no such Page"));
        }
        (page.sha256, page.media_type)
    };
    let bytes = server.blobs.get(&current.0).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    let media_type = format!("{}; charset=utf-8", current.1);
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&media_type)
            .map_err(|_| ApiError::internal("the Page has no usable media type"))?,
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; sandbox allow-scripts; script-src 'unsafe-inline'; \
             style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; \
             object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
        ),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok(response)
}

const FILE_CACHE_CONTROL: &str = "private, no-cache, no-transform";

/// Applies one cache rule to every immutable File body.
async fn blob_response(
    blobs: &Blobs,
    request_headers: &HeaderMap,
    sha256: &str,
    media_type: &str,
    disposition: Option<&str>,
) -> Result<Response, ApiError> {
    let etag = HeaderValue::from_str(&format!("\"{sha256}\""))
        .map_err(|_| ApiError::internal("the File has no usable digest"))?;
    if if_none_match(request_headers, &etag) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        let headers = response.headers_mut();
        headers.insert(ETAG, etag);
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
        return Ok(response);
    }

    let media_type = HeaderValue::from_str(media_type)
        .map_err(|_| ApiError::internal("the File has no usable media type"))?;
    let disposition = disposition
        .map(|value| {
            HeaderValue::from_str(value)
                .map_err(|_| ApiError::internal("the File has no usable name"))
        })
        .transpose()?;
    let (length, body) = match blobs.get_stream(sha256).await? {
        BlobStream::Empty => (0, Body::empty()),
        BlobStream::Read { length, stream } => (length, Body::from_stream(stream)),
    };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(CONTENT_TYPE, media_type);
    if let Some(disposition) = disposition {
        headers.insert(CONTENT_DISPOSITION, disposition);
    }
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));

    Ok(response)
}

/// Matches If-None-Match with RFC 9110's weak comparison for GET.
fn if_none_match(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let Ok(expected) = etag.to_str() else {
        return false;
    };
    headers.get_all(IF_NONE_MATCH).iter().any(|value| {
        let Ok(value) = value.to_str() else {
            return false;
        };
        let mut remaining = value.trim();
        while !remaining.is_empty() {
            let mut quoted = false;
            let split = remaining
                .char_indices()
                .find_map(|(index, character)| {
                    if character == '"' {
                        quoted = !quoted;
                    }
                    (character == ',' && !quoted).then_some(index)
                })
                .unwrap_or(remaining.len());
            let candidate = remaining[..split].trim();
            if candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == expected {
                return true;
            }
            remaining = if split < remaining.len() {
                remaining[split + 1..].trim()
            } else {
                ""
            };
        }
        false
    })
}

fn file_disposition(name: &str, disposition: &str) -> String {
    format!("{disposition}; filename*=UTF-8''{}", percent_encode(name))
}

/// Returns the value of an RFC 8187 `filename*`: every byte that is not an
/// `attr-char` as the uppercase hex of its UTF-8.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }

    encoded
}
