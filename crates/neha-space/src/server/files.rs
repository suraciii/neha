//! File, Run image, Bot file and message, and Page content HTTP endpoints.

use std::path::Path;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Path as PathParams, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE,
    ETAG, IF_NONE_MATCH, RANGE,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use neha::error::ErrorCode;
use neha::id::Id;
use neha::record::{Author, TaskState};
use neha::seq::Seq;
use neha_computer::{
    PreviewError, convert_document_preview, document_preview_available, document_preview_etag,
};
use serde::Deserialize;
use serde_json::Value;

use crate::commands::{self, hot_is_newer};
use neha_blob::blobs::{BlobStream, Blobs};
use neha_record::state::{BotToken, RunView, StateAccess};
use neha_record_sql::store::read::{HistoryWindowRequest, ThreadActivityRequest};

use super::{ApiError, Authed, SpaceServer, bearer};

#[cfg(any(test, feature = "test-support"))]
mod image_read_pause {
    use neha::id::Id;

    static PAUSES: neha_record::pause::PauseMap<(Id, Id)> = neha_record::pause::PauseMap::new();

    pub(super) fn pause(run: Id, action: Id) -> neha_record::pause::PauseGuard<(Id, Id)> {
        PAUSES.arm((run, action))
    }

    pub(super) async fn reached(run: Id, action: Id) {
        PAUSES.hit(&(run, action)).await;
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn pause_action_image_after_snapshot_for_test(
    run: Id,
    action: Id,
) -> neha_record::pause::PauseGuard<(Id, Id)> {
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
    thumb: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct PreviewQuery {
    meta: Option<String>,
}

/// Turns one request body into the byte stream a File upload consumes.
fn upload_stream(
    body: Body,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send {
    body.into_data_stream()
        .map(|chunk| chunk.map_err(std::io::Error::other))
}

/// The media types a browser may render inline from a File download.
///
/// HTML and SVG are intentionally absent: both can carry active content that
/// would share the Space's origin. Every other type stays an attachment.
const INLINE_MEDIA_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/webp",
    "image/gif",
    "audio/mpeg",
    "audio/mp3",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "audio/wav",
    "audio/ogg",
    "audio/webm",
    "audio/aac",
    "application/pdf",
];

/// Stores the request body as a File of a Conversation the account can read.
pub(super) async fn file_upload(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(chat): PathParams<String>,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Body,
) -> Result<Response, ApiError> {
    let chat = chat
        .parse()
        .map_err(|_| ApiError::not_found("no such Conversation"))?;
    // An upload writes a File, so a Member who left refuses it before its
    // bytes are prepared for the record.
    let context = server.command_context();
    commands::admit_write_gate(&context, account.id, true).await?;
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let prepared = commands::prepare_file_stream(
        &context.chats_env(),
        account.id,
        chat,
        query.name,
        query.media_type,
        upload_stream(body),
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
            server.store.as_ref(),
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
        .as_deref()
        .is_some_and(|value| matches!(value, "1" | "true"));
    let thumb = match query.0.thumb.as_deref() {
        None => None,
        Some(value) => {
            if !inline {
                return Err(ApiError::invalid_argument("thumbnails require inline=1"));
            }
            let tier = super::thumbnails::ThumbTier::parse(value)
                .ok_or_else(|| ApiError::invalid_argument("thumb must be one of: sm, md"))?;
            Some(tier)
        }
    };
    let inline_media_type = if inline {
        Some(
            canonical_inline_media_type(&file.media_type).ok_or_else(|| {
                ApiError::invalid_argument(
                    "only safe images, audio, and PDF documents can be shown inline",
                )
            })?,
        )
    } else {
        None
    };
    if let Some(tier) = thumb {
        let media_type = inline_media_type
            .filter(|media_type| super::thumbnails::is_raster_inline_media_type(media_type))
            .ok_or_else(|| {
                ApiError::invalid_argument("thumbnails are only available for raster images")
            })?;
        return super::thumbnails::serve_thumbnail(
            &server,
            &headers,
            &file.sha256,
            &file.name,
            file.size,
            media_type,
            tier,
        )
        .await;
    }
    let disposition = if inline { "inline" } else { "attachment" };
    let disposition = file_disposition(&file.name, disposition);
    blob_response(
        &server.blobs,
        &headers,
        &file.sha256,
        &file.media_type,
        Some(&disposition),
        inline_media_type,
    )
    .await
}

/// Serves one Office File as a PDF for the browser's isolated reader.
///
/// The File read authorization is exactly [`file_download`]'s. `?meta=1`
/// answers the substituted font list as JSON after the same conversion; the
/// ordinary response is the converted PDF. The conversion is the bounded
/// document engine, so a Space without a managed engine or `soffice` answers
/// unavailable and the reader keeps its download fallback.
pub(super) async fn file_preview(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    headers: HeaderMap,
    PathParams(id): PathParams<String>,
    query: Query<PreviewQuery>,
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
    let preview_name = office_preview_name(&file.name, &file.media_type).ok_or_else(|| {
        ApiError::invalid_argument("only Word, PowerPoint, and Excel documents can be previewed")
    })?;
    if file.size > MAX_PREVIEW_BYTES {
        return Err(ApiError::invalid_argument(
            "this document is too large to preview; download it instead",
        ));
    }
    // A Hosted Space without an engine must fail before the blob read: reading
    // up to 32 MiB, validating a ZIP, and hashing it just to answer 503 wastes
    // I/O and CPU for every reader.
    if !document_preview_available() {
        return Err(ApiError::unavailable(
            "document preview is unavailable on this Space; download the file instead",
        ));
    }
    let meta = query
        .0
        .meta
        .as_deref()
        .is_some_and(|value| matches!(value, "1" | "true"));
    let mut expected_etag: Option<HeaderValue> = None;
    if !meta
        && let Some(etag) = document_preview_etag(&preview_name, &file.sha256)
        && let Ok(value) = HeaderValue::from_str(&format!("\"{etag}\""))
    {
        if if_none_match(&headers, &value) {
            return Ok(not_modified_preview(value));
        }
        expected_etag = Some(value);
    }
    let blobs = Arc::clone(&server.blobs);
    let sha256 = file.sha256.clone();
    let preview = convert_document_preview(&preview_name, &file.sha256, move || {
        let blobs = Arc::clone(&blobs);
        let sha256 = sha256.clone();
        async move { blobs.get(&sha256).await.map_err(|_| PreviewError::Failed) }
    })
    .await
    .map_err(preview_api_error)?;
    if meta {
        return Ok(Json(serde_json::json!({
            "missingFonts": preview.missing_fonts,
        }))
        .into_response());
    }
    let etag = match expected_etag {
        Some(value) => value,
        None => HeaderValue::from_str(&format!("\"{}\"", preview.etag))
            .map_err(|_| ApiError::internal("the preview validator could not be encoded"))?,
    };
    if if_none_match(&headers, &etag) {
        return Ok(not_modified_preview(etag));
    }
    let fonts = missing_fonts_header(&preview.missing_fonts);
    let stem = Path::new(&file.name)
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("document");
    let disposition = file_disposition(&format!("{stem}.pdf"), "inline");
    let length = preview.bytes.len();
    // Share the cached PDF buffer with the response body instead of cloning up
    // to 100 MiB per request. `Bytes::from_owner` keeps the Arc alive and hands
    // its slice to hyper without another allocation.
    let bytes = Bytes::from_owner(SharedPdf(Arc::clone(&preview.bytes)));
    let mut response = Response::new(Body::from(bytes));
    let response_headers = response.headers_mut();
    response_headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&disposition)
            .map_err(|_| ApiError::internal("the preview name could not be encoded"))?,
    );
    response_headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    response_headers.insert(ETAG, etag);
    response_headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
    if let Some(fonts) = fonts {
        response_headers.insert(HeaderName::from_static("x-neha-missing-fonts"), fonts);
    }
    add_inline_headers(response_headers, "application/pdf");
    Ok(response)
}

/// A cache-held PDF buffer as a `Bytes` owner, so an HTTP response can share
/// the Arc without copying it.
struct SharedPdf(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedPdf {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

fn not_modified_preview(etag: HeaderValue) -> Response {
    let mut response = StatusCode::NOT_MODIFIED.into_response();
    let headers = response.headers_mut();
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
    response
}

fn missing_fonts_header(fonts: &[String]) -> Option<HeaderValue> {
    if fonts.is_empty() {
        return None;
    }
    let json = serde_json::to_string(fonts).ok()?;
    let mut encoded = String::with_capacity(json.len() + 8);
    for byte in json.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    HeaderValue::from_str(&encoded).ok()
}

/// The largest File the preview endpoint reads before conversion.
const MAX_PREVIEW_BYTES: u64 = 50 * 1024 * 1024;

/// Returns the name the engine should see, adding a known extension only when
/// the File itself has none and its media type names an Office format.
fn office_preview_name(name: &str, media_type: &str) -> Option<String> {
    let extension = Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    if let Some(extension) = extension
        && matches!(
            extension.as_str(),
            "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx"
        )
    {
        return Some(name.to_owned());
    }
    let from_media = match normalized_media_type(media_type).as_str() {
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        _ => return None,
    };
    let stem = Path::new(name)
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("document");
    Some(format!("{stem}.{from_media}"))
}

fn preview_api_error(error: PreviewError) -> ApiError {
    match error {
        PreviewError::Invalid(_) => ApiError::invalid_argument(
            "this document cannot be previewed; download the file instead",
        ),
        PreviewError::OutputTooLarge => ApiError::invalid_argument(
            "this document is too large to preview; download the file instead",
        ),
        PreviewError::Busy
        | PreviewError::Timeout
        | PreviewError::Unavailable
        | PreviewError::Failed => ApiError::unavailable(
            "document preview is unavailable on this Space; download the file instead",
        ),
    }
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
    blob_response(&server.blobs, &headers, &digest, "image/jpeg", None, None).await
}

fn picture_for_action(run: &RunView, action: Id) -> Option<String> {
    run.actions
        .iter()
        .find(|view| view.id == action)
        .and_then(|view| view.image.clone())
}

/// Serves one process-local application window picture.
///
/// Unlike a recorded action image this route has no Blob digest, ETag, Range,
/// or 304 representation. The opaque preview id is readable only by the User
/// the Run acts for, and a terminal Run additionally follows its Conversation's
/// current container access.
pub(super) async fn run_window_preview(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams((run, preview)): PathParams<(String, String)>,
) -> Result<Response, ApiError> {
    let run = run
        .parse()
        .map_err(|_| ApiError::not_found("no such picture"))?;
    let preview = preview
        .parse()
        .map_err(|_| ApiError::not_found("no such picture"))?;
    let selected = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.runs.get(&run).cloned()
    };
    let selected = match selected {
        Some(selected) => selected,
        None => server
            .store
            .reader()
            .run_snapshot(run)
            .await
            .map_err(|_| ApiError::internal("the run could not be read"))?
            .map(|snapshot| snapshot.run)
            .filter(|run| run.status.is_terminal())
            .ok_or_else(|| ApiError::not_found("no such picture"))?,
    };
    if selected.acting != account.id {
        return Err(ApiError::not_found("no such picture"));
    }
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(selected.chat, account.id) {
            return Err(ApiError::not_found("no such picture"));
        }
    }
    let now = neha::time::Timestamp::now();
    let lifetime = if selected.status.is_active() {
        crate::state::window_preview::PreviewRunLifetime::Active
    } else {
        crate::state::window_preview::PreviewRunLifetime::Finished(
            selected.finished_at.unwrap_or(now),
        )
    };
    // Clone the Arc while holding the cache lock, then release it before Hyper
    // writes the body. A concurrent eviction cannot invalidate this response.
    let picture = server
        .plane
        .runtime
        .lock()
        .map_err(|_| ApiError::not_found("no such picture"))?
        .window_previews
        .picture_if_fresh(run, preview, now, lifetime)
        .ok_or_else(|| ApiError::not_found("no such picture"))?;
    let length = picture.len();
    let bytes = Bytes::from_owner(SharedWindowJpeg(picture));
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    Ok(response)
}

/// A cache-held JPEG buffer as a `Bytes` owner, avoiding a picture copy.
struct SharedWindowJpeg(Arc<[u8]>);

impl AsRef<[u8]> for SharedWindowJpeg {
    fn as_ref(&self) -> &[u8] {
        self.0.as_ref()
    }
}

/// Returns the binding of the request's Bot run token along with the raw
/// bearer token string so write endpoints can scrub it from recorded content.
pub(super) async fn bot_bearer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<(neha_record::state::BotToken, String), ApiError> {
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
            .bot_runtime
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
    if token.space_id != server.space_id {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "the Bot run token is not valid",
        ));
    }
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
    token: &neha_record::state::BotToken,
    raw_token: &str,
) -> Result<crate::vault::SecretSet, ApiError> {
    let mut builder = crate::vault::SecretSet::builder();
    builder.add_secret(raw_token);

    let bot_computer = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.bots.get(&token.bot).map(|bot| bot.computer)
    };
    let delivered_ids: std::collections::HashSet<Id> = match bot_computer {
        Some(computer) => server
            .store
            .reader()
            .vault_uses_on_computer(computer)
            .await
            .map_err(|_| ApiError::internal("the Vault uses could not be read"))?
            .into_iter()
            .collect(),
        None => std::collections::HashSet::new(),
    };
    let vault_refs: Vec<VaultScrubRef> = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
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
            let opened: Result<crate::vault::SecretString, crate::vault::VaultOpenError> =
                crate::vault::open_stored_vault_value(
                    server.secrets.as_ref(),
                    entry,
                    owner,
                    sealed,
                    &rows,
                );
            match opened {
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
fn refuse_subagent_write(token: &neha_record::state::BotToken) -> Result<(), ApiError> {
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
                store: server.store.as_ref(),
                state: &server.state,
                runtime: &server.bot_runtime,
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
            server.automation.limits.max_thread_handoffs,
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
            server.store.as_ref(),
            &server.state,
            &server.bot_runtime,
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
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    refuse_subagent_write(&token)?;
    let context = server.command_context();
    let Query(query) = query
        .map_err(|_| ApiError::invalid_argument("the upload needs a name and a media_type"))?;
    let prepared = commands::prepare_file_stream(
        &context.chats_env(),
        token.acting,
        token.chat,
        query.name,
        query.media_type,
        upload_stream(body),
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
        commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
        commands::record_prepared_file(
            server.store.as_ref(),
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
pub(super) fn bot_reads_conversation(
    state: &neha_record::state::State,
    token: &neha_record::state::BotToken,
) -> bool {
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
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let library = bot_library_items(&server, &token).await?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    Ok(Json(serde_json::to_value(library).map_err(|_| {
        ApiError::internal("the Library could not be serialized")
    })?))
}

/// Reads the Pages and Files one Bot's run token sees in its Conversation.
///
/// The per-item rules are the same ones `/api/bot/library` enforces: a Page
/// belongs to the token's Conversation and stays readable by the acting User,
/// and a File belongs to the Conversation's scope. The caller decides which
/// live membership gate makes the Conversation readable at all.
async fn bot_library_items(
    server: &SpaceServer,
    token: &BotToken,
) -> Result<neha_space_api::responses::BoardLibraryResult, ApiError> {
    let reader = server.store.reader();
    let raw_pages =
        crate::commands::read_library_pages(&reader, &server.state, token.chat, token.acting)
            .await
            .map_err(|_| ApiError::internal("the Page could not be read"))?;
    let files = reader
        .files_page(token.chat, None, neha::surface::MAX_LIBRARY_ITEMS)
        .await
        .map_err(|_| ApiError::internal("the Files could not be read"))?;
    let pages = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        raw_pages
            .into_iter()
            .filter(|page| state.can_read_page(&page.access, page.owner, page.chat, token.acting))
            .take(neha::surface::MAX_LIBRARY_ITEMS)
            .map(|page| neha_record_sql::store::read::page_summary(page, token.acting))
            .collect::<Vec<_>>()
    };
    // Pins are a User's own marks, kept per Library scope; a Bot's run token
    // carries none of them.
    Ok(neha_space_api::responses::BoardLibraryResult {
        pages,
        files,
        pins: Vec::new(),
        next_pages_cursor: None,
        next_files_cursor: None,
    })
}

/// The most Tasks one Bot pull lists, matching the management Board read.
const BOT_TASK_LIMIT: usize = 50;
/// How many Thread Messages a Bot pull returns when `tail` is absent.
const BOT_THREAD_TAIL_DEFAULT: usize = 20;
/// The most Thread Messages one Bot pull returns.
const BOT_THREAD_TAIL_MAX: usize = 100;
/// The most Threads one Bot pull lists.
const BOT_THREAD_LIST_MAX: usize = 100;
/// The Threads one Bot pull lists when `limit` is absent.
const BOT_THREAD_LIST_DEFAULT: usize = 20;
/// The longest Thread preview one Bot pull carries, in UTF-8 bytes.
const BOT_THREAD_PREVIEW_BYTES: usize = 200;

/// The live Container a Bot's run token may pull from.
///
/// A one-to-one Chat is refused here, so every pull endpoint answers the same
/// `not_found` for a Chat as for a Container that does not exist.
enum BotContainer {
    Board(neha_record::state::BoardView),
    Group(neha_record::state::GroupView),
}

impl BotContainer {
    /// The Container's identifier.
    fn id(&self) -> Id {
        match self {
            Self::Board(board) => board.board,
            Self::Group(group) => group.id,
        }
    }

    /// Its name.
    fn name(&self) -> &str {
        match self {
            Self::Board(board) => &board.name,
            Self::Group(group) => &group.name,
        }
    }

    /// Its discovery description.
    fn description(&self) -> Option<&str> {
        match self {
            Self::Board(board) => board.description.as_deref(),
            Self::Group(group) => group.description.as_deref(),
        }
    }

    /// The User who owns it.
    fn owner(&self) -> Id {
        match self {
            Self::Board(board) => board.owner,
            Self::Group(group) => group.owner,
        }
    }

    /// Whether it is archived.
    fn archived(&self) -> bool {
        match self {
            Self::Board(board) => board.archived,
            Self::Group(group) => group.archived,
        }
    }

    /// Its Canvas, when it has one.
    fn canvas(&self) -> Option<&neha_record::state::CanvasView> {
        match self {
            Self::Board(board) => board.canvas.as_ref(),
            Self::Group(group) => group.canvas.as_ref(),
        }
    }

    /// Whether it is a Group.
    fn is_group(&self) -> bool {
        matches!(self, Self::Group(_))
    }
}

/// Returns the Container a Bot's run token may still read, or `None`.
///
/// The acting User must still hold a read role on the Container and the Bot
/// must still be a member. A Board is read through its own Grant; a Group
/// through the Group's. Neither needs the write role, because a pull only
/// reads.
fn bot_container(state: &neha_record::state::State, token: &BotToken) -> Option<BotContainer> {
    if let Some(board) = state.reads_board(token.chat, token.acting) {
        return state
            .bot_container_role(token.chat, token.bot)
            .map(|_| BotContainer::Board(board.clone()));
    }
    if state.is_threaded_container(token.chat)
        && state.reads_container(token.chat, token.acting)
        && state.bot_container_role(token.chat, token.bot).is_some()
    {
        return state
            .groups
            .get(&token.chat)
            .cloned()
            .map(BotContainer::Group);
    }
    None
}

/// Returns the Container a pull still reads, refusing a vanished or revoked one.
fn live_bot_container(
    server: &SpaceServer,
    token: &BotToken,
    expected: Id,
) -> Result<BotContainer, ApiError> {
    let state = server
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    bot_container(&state, token)
        .filter(|container| container.id() == expected)
        .ok_or_else(|| ApiError::not_found("no such Conversation"))
}

/// The query a Bot's Board read names.
#[derive(Deserialize)]
pub(super) struct BotBoardQuery {
    /// Whether the answer carries the Canvas body; absent includes it.
    #[serde(default = "bot_include_canvas_default")]
    include_canvas: bool,
}

fn bot_include_canvas_default() -> bool {
    true
}

/// Reads the Board or Group a Bot's run token is bound to.
pub(super) async fn bot_board_read(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<BotBoardQuery>,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let container = live_bot_container(&server, &token, token.chat)?;
    let library = bot_library_items(&server, &token).await?;
    let container = live_bot_container(&server, &token, container.id())?;
    commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;

    let canvas = container
        .canvas()
        .filter(|_| query.include_canvas)
        .map(|canvas| neha_space_api::responses::BotCanvas {
            revision: canvas.revision,
            content: canvas.content.clone(),
            updated_at: canvas.updated_at,
        });
    let result = neha_space_api::responses::BotBoardReadResult {
        container: if container.is_group() {
            neha_space_api::responses::BotContainerKind::Group
        } else {
            neha_space_api::responses::BotContainerKind::Board
        },
        id: container.id(),
        name: container.name().to_owned(),
        description: container.description().map(str::to_owned),
        owner: container.owner(),
        archived: container.archived(),
        canvas,
        library,
    };
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::internal("the Board could not be serialized")
    })?))
}

/// Reads the Tasks in the Container a Bot's run token is bound to.
pub(super) async fn bot_task_list(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let container = live_bot_container(&server, &token, token.chat)?;
    let (tasks, total) = bot_tasks(&server, &token, container.id()).await?;
    live_bot_container(&server, &token, container.id())?;
    commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
    let result = neha_space_api::responses::BotTaskListResult { tasks, total };
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::internal("the Tasks could not be serialized")
    })?))
}

/// Reads one Task and the tail of its Thread.
pub(super) async fn bot_task_get(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(task): PathParams<String>,
    Query(query): Query<BotTaskQuery>,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let task = task
        .parse()
        .map_err(|_| ApiError::not_found("no such Task"))?;
    let container = live_bot_container(&server, &token, token.chat)?;
    let view = server
        .store
        .reader()
        .task_by_id(task)
        .await
        .map_err(|_| ApiError::internal("the Task could not be read"))?
        .filter(|view| view.group == container.id())
        .ok_or_else(|| ApiError::not_found("no such Task"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(view.group, token.acting) {
            return Err(ApiError::not_found("no such Task"));
        }
    }
    let tail = bot_tail(query.tail);
    let (messages, truncated) = bot_thread_tail(&server, &token, view.thread, tail, None).await?;
    live_bot_container(&server, &token, view.group)?;
    commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
    let result = neha_space_api::responses::BotTaskReadResult {
        task: bot_task_view(view),
        messages,
        truncated,
    };
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::internal("the Task could not be serialized")
    })?))
}

/// Reads the tail of one Thread in the Container a Bot's run token is bound to.
pub(super) async fn bot_thread_read(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(thread): PathParams<String>,
    Query(query): Query<BotThreadQuery>,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let thread = thread
        .parse()
        .map_err(|_| ApiError::not_found("no such Thread"))?;
    let container = live_bot_container(&server, &token, token.chat)?;
    let exists = server
        .store
        .reader()
        .thread(Some(container.id()), thread)
        .await
        .map_err(|_| ApiError::internal("the Thread could not be read"))?
        .is_some();
    if !exists {
        return Err(ApiError::not_found("no such Thread"));
    }
    let tail = bot_tail(query.tail);
    let (messages, truncated) =
        bot_thread_tail(&server, &token, thread, tail, query.before_seq).await?;
    live_bot_container(&server, &token, container.id())?;
    commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
    let result = neha_space_api::responses::BotThreadReadResult {
        thread,
        messages,
        truncated,
    };
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::internal("the Thread could not be serialized")
    })?))
}

/// Lists the Threads of the Container a Bot's run token is bound to.
pub(super) async fn bot_thread_list(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    Query(query): Query<BotThreadListQuery>,
) -> Result<Json<Value>, ApiError> {
    let (token, _) = bot_bearer(&server, &headers).await?;
    let container = live_bot_container(&server, &token, token.chat)?;
    let limit = query
        .limit
        .unwrap_or(BOT_THREAD_LIST_DEFAULT)
        .clamp(1, BOT_THREAD_LIST_MAX);
    let live = server
        .store
        .last_seq()
        .await
        .map_err(|_| ApiError::internal("the history cursor could not be read"))?;
    let reader = server.store.reader();
    let activity = reader
        .group_thread_activity(ThreadActivityRequest {
            group: container.id(),
            max_seq: live,
        })
        .await
        .map_err(|_| ApiError::internal("the Threads could not be read"))?;
    let threads = reader
        .threads_for_group(container.id())
        .await
        .map_err(|_| ApiError::internal("the Threads could not be read"))?;
    let tasks = reader
        .tasks_page(&[container.id()], None, None)
        .await
        .map_err(|_| ApiError::internal("the Tasks could not be read"))?;
    let views: std::collections::HashMap<Id, &neha_record::store::read::ThreadSnapshot> = threads
        .iter()
        .map(|thread| (thread.thread.id, thread))
        .collect();
    let task_views: std::collections::HashMap<Id, (Id, TaskState, Option<String>)> = tasks
        .into_iter()
        .map(|task| {
            let title = task
                .title
                .as_deref()
                .map(|title| {
                    neha::entity_ref::sanitize_display_text(
                        title,
                        neha::entity_ref::MAX_ENTITY_TITLE_CHARS,
                    )
                })
                .filter(|title| !title.is_empty());
            (task.thread, (task.task, task.state, title))
        })
        .collect();
    let mut entries: Vec<neha_space_api::responses::BotThreadSummary> = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        activity
            .into_iter()
            .filter(|thread| {
                query
                    .before_seq
                    .is_none_or(|before| thread.last_seq < before)
            })
            .filter_map(|thread| {
                let view = views.get(&thread.thread)?;
                let (author_kind, author_name) = match view.thread.author {
                    Author::User(user) => (
                        "user",
                        state
                            .users
                            .get(&user)
                            .map_or_else(|| user.to_string(), |view| view.display_name.clone()),
                    ),
                    Author::Bot(bot) => (
                        "bot",
                        state
                            .bots
                            .get(&bot)
                            .map_or_else(|| bot.to_string(), |view| view.name.clone()),
                    ),
                };
                let (task, task_state, task_title) = task_views
                    .get(&thread.thread)
                    .cloned()
                    .map_or((None, None, None), |(task, state, title)| {
                        (Some(task), Some(state), title)
                    });
                Some(neha_space_api::responses::BotThreadSummary {
                    thread: thread.thread,
                    preview: bot_thread_preview(&view.thread.preview),
                    reply_count: thread.reply_count,
                    last_activity: thread.last_at,
                    last_activity_seq: thread.last_seq.as_i64(),
                    author_kind: Some(author_kind.to_owned()),
                    author_name: Some(author_name),
                    created: Some(view.thread.created),
                    task,
                    task_state,
                    task_title,
                })
            })
            .collect()
    };
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_activity_seq));
    let has_more = entries.len() > limit;
    entries.truncate(limit);
    let next_before_seq = if has_more {
        entries.last().map(|entry| entry.last_activity_seq)
    } else {
        None
    };
    let mut result = neha_space_api::responses::BotThreadListResult {
        threads: entries,
        has_more,
        next_before_seq,
    };
    loop {
        let size = serde_json::to_vec(&result).map_or(usize::MAX, |bytes| bytes.len());
        if size <= neha_bot::run::MAX_ANSWER_BYTES || result.threads.is_empty() {
            break;
        }
        result.threads.pop();
        result.has_more = true;
        result.next_before_seq = result.threads.last().map(|entry| entry.last_activity_seq);
    }
    live_bot_container(&server, &token, container.id())?;
    commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
    Ok(Json(serde_json::to_value(result).map_err(|_| {
        ApiError::internal("the Threads could not be serialized")
    })?))
}

/// The query a Bot's Thread list names.
#[derive(Deserialize)]
pub(super) struct BotThreadListQuery {
    /// How many Threads to return; defaults to the pull default.
    #[serde(default)]
    limit: Option<usize>,
    /// Return Threads older than this cursor.
    #[serde(default)]
    before_seq: Option<Seq>,
}

/// Cuts one Thread preview to the pull bound on a character boundary.
fn bot_thread_preview(text: &str) -> String {
    if text.len() <= BOT_THREAD_PREVIEW_BYTES {
        return text.to_owned();
    }
    let mut end = BOT_THREAD_PREVIEW_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The query a Bot's Task read names.
#[derive(Deserialize)]
pub(super) struct BotTaskQuery {
    /// How many Thread Messages to return; defaults to the pull default.
    #[serde(default)]
    tail: Option<usize>,
}

/// The query a Bot's Thread read names.
#[derive(Deserialize)]
pub(super) struct BotThreadQuery {
    /// How many Messages to return; defaults to the pull default.
    #[serde(default)]
    tail: Option<usize>,
    /// Return Messages before this cursor instead of the newest ones.
    #[serde(default)]
    before_seq: Option<Seq>,
}

/// Bounds one requested Thread tail.
fn bot_tail(tail: Option<usize>) -> usize {
    tail.unwrap_or(BOT_THREAD_TAIL_DEFAULT)
        .clamp(1, BOT_THREAD_TAIL_MAX)
}

/// Reads the newest Messages of one Thread, oldest first.
///
/// The reader asks for one Message more than `tail`: a full extra row proves
/// the Thread held older Messages even when every Message is short enough to
/// fit the byte bound. `tail` is already bounded by [`bot_tail`], so the extra
/// row stays bounded too. The newest `tail` are kept before [`cap_bot_messages`]
/// applies the byte bound, and `truncated` reports either loss.
async fn bot_thread_tail(
    server: &SpaceServer,
    token: &BotToken,
    thread: Id,
    tail: usize,
    before_seq: Option<Seq>,
) -> Result<(Vec<neha_record::state::MessageView>, bool), ApiError> {
    let live = server
        .store
        .last_seq()
        .await
        .map_err(|_| ApiError::internal("the history cursor could not be read"))?;
    let mut messages = server
        .store
        .reader()
        .read_conversation_window(HistoryWindowRequest {
            chat: token.chat,
            thread: Some(thread),
            around_seq: None,
            after_seq: None,
            before_seq,
            max_seq: live,
            limit: tail.saturating_add(1),
        })
        .await
        .map_err(|_| ApiError::internal("the Thread could not be read"))?;
    for message in &mut messages {
        message.compacted = None;
        message.compacted_summary = None;
    }
    let more_by_count = messages.len() > tail;
    if more_by_count {
        messages.drain(..messages.len() - tail);
    }
    let (messages, byte_truncated) = cap_bot_messages(messages);
    Ok((messages, more_by_count || byte_truncated))
}

/// Keeps the newest Messages that fit the history answer bound.
///
/// The bound is the same [`neha_bot::run::MAX_ANSWER_BYTES`] a `group_read`
/// answer uses, so a Bot shell never pulls a larger window than the Model tool
/// would. A single newest Message larger than the whole bound keeps its
/// opening instead of returning nothing.
fn cap_bot_messages(
    mut messages: Vec<neha_record::state::MessageView>,
) -> (Vec<neha_record::state::MessageView>, bool) {
    let budget = neha_bot::run::MAX_ANSWER_BYTES.saturating_sub(1024);
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    let mut truncated = false;
    let mut oversized = None;
    for message in messages.drain(..).rev() {
        let size = serde_json::to_vec(&message).map_or(usize::MAX, |message| message.len());
        if bytes + size > budget {
            truncated = true;
            if kept.is_empty() {
                oversized = Some(message);
            }
            break;
        }
        bytes += size;
        kept.push(message);
    }
    kept.reverse();
    if kept.is_empty()
        && let Some(mut newest) = oversized
    {
        // One oversized Card, app state, or summary would defeat the bound on
        // its own; the newest Message's text still says what happened.
        newest.card = None;
        newest.app_context.clear();
        // JSON escaping can expand a text many times (a NUL costs six bytes),
        // so keep cutting until the serialized Message itself fits.
        let original = newest.text.clone();
        let mut end = original.len().min(budget / 2);
        loop {
            while end > 0 && !original.is_char_boundary(end) {
                end -= 1;
            }
            newest.text = original[..end].to_owned();
            let size = serde_json::to_vec(&newest).map_or(usize::MAX, |value| value.len());
            if size <= budget || end == 0 {
                break;
            }
            end = end.saturating_mul(3) / 4;
        }
        kept.push(newest);
    }
    (kept, truncated)
}

/// Reads the Tasks one Container holds, open work first.
async fn bot_tasks(
    server: &SpaceServer,
    token: &BotToken,
    container: Id,
) -> Result<(Vec<neha_space_api::responses::BotTaskView>, u64), ApiError> {
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(container, token.acting)
            || state.bot_container_role(container, token.bot).is_none()
        {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let mut tasks = server
        .store
        .reader()
        .tasks_for_groups(&[container], false)
        .await
        .map_err(|_| ApiError::internal("the Tasks could not be read"))?;
    tasks.retain(|task| task.group == container);
    tasks.sort_by_key(|task| (task.created, task.task));
    let total = tasks.len() as u64;
    let selected = select_bot_tasks(tasks);
    Ok((selected.into_iter().map(bot_task_view).collect(), total))
}

/// Returns the Tasks one pull shows: open work first, then the latest results.
fn select_bot_tasks(tasks: Vec<neha_record::state::TaskView>) -> Vec<neha_record::state::TaskView> {
    let (mut selected, mut closed): (Vec<_>, Vec<_>) = tasks
        .into_iter()
        .partition(|task| !is_terminal_task(task.state));
    closed.sort_by_key(|task| std::cmp::Reverse((task.changed_seq, task.task)));
    for task in closed {
        if selected.len() >= BOT_TASK_LIMIT {
            break;
        }
        selected.push(task);
    }
    selected.truncate(BOT_TASK_LIMIT);
    selected
}

fn is_terminal_task(state: neha::record::TaskState) -> bool {
    use neha::record::TaskState;
    matches!(
        state,
        TaskState::Completed | TaskState::Failed | TaskState::Canceled
    )
}

/// Narrows one projected Task to the fields a Bot pull carries.
fn bot_task_view(task: neha_record::state::TaskView) -> neha_space_api::responses::BotTaskView {
    neha_space_api::responses::BotTaskView {
        task: task.task,
        group: task.group,
        thread: task.thread,
        title: task.title,
        owner: task.owner,
        state: task.state,
        assignee: task.assignee,
        claimed_by: task.claimed_by,
        tags: task.tags,
        needs: task.needs,
        created: task.created,
        state_reason: task.state_reason,
    }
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
        None,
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
        if page.chat != token.chat
            || !bot_reads_conversation(&state, &token)
            || !state.can_read_page(&page.access, page.owner, page.chat, token.acting)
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
        None,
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
        server.store.as_ref(),
        &server.state,
        &server.bot_runtime,
        &server.blobs,
        &server.file_quota,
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
        server.store.as_ref(),
        &server.state,
        &server.bot_runtime,
        &server.blobs,
        &server.file_quota,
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
        if !state.can_read_page(&page.access, page.owner, page.chat, account.id) {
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

/// Serves one readable Page in a print-ready, top-level frame document.
///
/// The controlled print trigger lives in the served document (the content
/// route's own sandbox has no `allow-modals`), so the browser prints the full
/// Page document rather than clipping a nested frame.
pub(super) async fn page_print(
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
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.can_read_page(&page.access, page.owner, page.chat, account.id) {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    let bytes = server.blobs.get(&page.sha256).await?;
    let bytes = page_print_html(&bytes);
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(
            "default-src 'none'; sandbox allow-scripts allow-modals; script-src 'unsafe-inline'; \
             style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; \
             object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
        ),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// Downloads one readable Page's current HTML as an attachment for offline use.
pub(super) async fn page_download(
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
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.can_read_page(&page.access, page.owner, page.chat, account.id) {
            return Err(ApiError::not_found("no such Page"));
        }
    }
    let bytes = server.blobs.get(&page.sha256).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&file_disposition(
            &format!("{}.html", page.title),
            "attachment",
        ))
        .map_err(|_| ApiError::internal("the Page download could not be encoded"))?,
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

const FILE_CACHE_CONTROL: &str = "private, no-cache, no-transform";
pub(super) const NON_PDF_INLINE_CSP: &str = "default-src 'none'; sandbox";
const PDF_INLINE_CSP: &str =
    "default-src 'none'; object-src 'self'; frame-ancestors 'self'; script-src 'none'";

/// Returns the canonical inline constant matching one recorded media type.
///
/// Matching ignores case and parameters, but the response always names the
/// exact allowlist constant. The recorded value never becomes an inline header.
fn canonical_inline_media_type(media_type: &str) -> Option<&'static str> {
    let normalized = normalized_media_type(media_type);
    INLINE_MEDIA_TYPES
        .iter()
        .copied()
        .find(|candidate| *candidate == normalized)
}

/// Applies the headers an inline response needs on every status, including a
/// `304` revalidation: a cached PDF must keep its framing and no-script policy
/// instead of falling back to the Space-wide document policy.
pub(super) fn add_inline_headers(headers: &mut HeaderMap, media_type: &'static str) {
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(media_type));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    if media_type == "application/pdf" {
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static(PDF_INLINE_CSP),
        );
        headers.insert("x-frame-options", HeaderValue::from_static("SAMEORIGIN"));
    } else {
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static(NON_PDF_INLINE_CSP),
        );
    }
}

/// Returns the media type without parameters, trimmed and lowercased.
fn normalized_media_type(media_type: &str) -> String {
    neha::file::normalized_media_type(media_type)
}

/// A single byte range the server can answer for one representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ResolvedRange {
    /// Serve the whole representation with `200 OK`.
    Full,
    /// Serve one inclusive byte span with `206 Partial Content`.
    Partial {
        /// The first byte offset.
        start: u64,
        /// The last byte offset, inclusive.
        end: u64,
    },
    /// The request named bytes outside the representation: answer `416`.
    Unsatisfiable,
}

/// Parses one byte position of a `Range` header, accepting only ASCII digits.
fn byte_position(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    text.parse().ok()
}

/// Resolves the request's `Range` header against one representation length.
///
/// Only a single `bytes` range is supported. A multi-range request, another
/// unit, or malformed syntax is ignored as RFC 9110 permits, so the caller
/// serves the whole representation with `200 OK`. A well-formed range with no
/// overlap is [`ResolvedRange::Unsatisfiable`], which the caller answers with
/// `416 Range Not Satisfiable` and `Content-Range: bytes */total`.
fn resolve_range(headers: &HeaderMap, total: u64) -> ResolvedRange {
    let Some(value) = headers.get(RANGE).and_then(|value| value.to_str().ok()) else {
        return ResolvedRange::Full;
    };
    let Some((unit, spec)) = value.trim().split_once('=') else {
        return ResolvedRange::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return ResolvedRange::Full;
    }
    let spec = spec.trim();
    if spec.is_empty() || spec.contains(',') {
        return ResolvedRange::Full;
    }
    let Some((first, last)) = spec.split_once('-') else {
        return ResolvedRange::Full;
    };
    let first = first.trim();
    let last = last.trim();
    if first.is_empty() {
        // A suffix range asks for the last N bytes.
        let Some(suffix) = byte_position(last) else {
            return ResolvedRange::Full;
        };
        if suffix == 0 || total == 0 {
            return ResolvedRange::Unsatisfiable;
        }
        return ResolvedRange::Partial {
            start: total.saturating_sub(suffix),
            end: total - 1,
        };
    }
    let Some(start) = byte_position(first) else {
        return ResolvedRange::Full;
    };
    let end = if last.is_empty() {
        None
    } else {
        let Some(end) = byte_position(last) else {
            return ResolvedRange::Full;
        };
        if end < start {
            return ResolvedRange::Full;
        }
        Some(end)
    };
    // Parse the complete range before checking its bounds: `bytes=10-x` is
    // malformed, not an unsatisfiable request for byte 10.
    if start >= total {
        return ResolvedRange::Unsatisfiable;
    }
    let end = end.map_or(total - 1, |end| end.min(total - 1));

    ResolvedRange::Partial { start, end }
}

/// Adds the controlled print trigger before the document's closing tag.
fn page_print_html(html: &[u8]) -> Vec<u8> {
    const SCRIPT: &[u8] = br#"
<script>
(function () {
  var ready = function () {
    parent.postMessage({ type: "neha.page-print.ready" }, "*");
  };
  window.addEventListener("load", function () {
    ready();
    window.print();
  });
  window.addEventListener("afterprint", function () {
    parent.postMessage({ type: "neha.page-print.done" }, "*");
  });
})();
</script>
"#;
    let closing = find_ascii_case_insensitive(html, b"</body>")
        .or_else(|| find_ascii_case_insensitive(html, b"</html>"));
    let mut bytes = Vec::with_capacity(html.len() + SCRIPT.len());
    if let Some(position) = closing {
        bytes.extend_from_slice(&html[..position]);
        bytes.extend_from_slice(SCRIPT);
        bytes.extend_from_slice(&html[position..]);
        return bytes;
    }
    bytes.extend_from_slice(html);
    bytes.extend_from_slice(SCRIPT);
    bytes
}

fn find_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window.eq_ignore_ascii_case(needle))
}

/// Applies one cache rule to every immutable File body.
///
/// A single satisfiable `Range` answers `206 Partial Content` with the exact
/// byte span; an unsatisfiable range answers `416` with the representation
/// length. `If-None-Match` is checked first so a cached validator still wins
/// over a range. Inline responses carry their canonical allowlisted media type,
/// `X-Content-Type-Options: nosniff`, and a strict no-script
/// Content-Security-Policy; attachments stay plain.
async fn blob_response(
    blobs: &Blobs,
    request_headers: &HeaderMap,
    sha256: &str,
    media_type: &str,
    disposition: Option<&str>,
    inline_media_type: Option<&'static str>,
) -> Result<Response, ApiError> {
    let etag = HeaderValue::from_str(&format!("\"{sha256}\""))
        .map_err(|_| ApiError::internal("the File has no usable digest"))?;
    if if_none_match(request_headers, &etag) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        let headers = response.headers_mut();
        headers.insert(ETAG, etag);
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
        headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if let Some(media_type) = inline_media_type {
            add_inline_headers(headers, media_type);
        }
        return Ok(response);
    }

    let media_type_header = HeaderValue::from_str(inline_media_type.unwrap_or(media_type))
        .map_err(|_| ApiError::internal("the File has no usable media type"))?;
    let disposition_header = disposition
        .map(|value| {
            HeaderValue::from_str(value)
                .map_err(|_| ApiError::internal("the File has no usable name"))
        })
        .transpose()?;
    let total = blobs.size(sha256).await?;
    let range = resolve_range(request_headers, total);
    if range == ResolvedRange::Unsatisfiable {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
        let headers = response.headers_mut();
        headers.insert(
            CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes */{total}"))
                .map_err(|_| ApiError::internal("the File range cannot be encoded"))?,
        );
        headers.insert(CONTENT_LENGTH, HeaderValue::from(0));
        headers.insert(ETAG, etag);
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
        headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if let Some(media_type) = inline_media_type {
            add_inline_headers(headers, media_type);
        }
        return Ok(response);
    }
    let (status, length, content_range, body) = match range {
        ResolvedRange::Full => {
            let (length, body) = match blobs.open_stream_with_size(sha256, total).await? {
                BlobStream::Empty => (0, Body::empty()),
                BlobStream::Read { length, stream } => (length, Body::from_stream(stream)),
            };
            (StatusCode::OK, length, None, body)
        }
        ResolvedRange::Partial { start, end } => {
            let length = end - start + 1;
            let opened = blobs
                .open_range_with_size(sha256, total, start..end + 1)
                .await?;
            (
                StatusCode::PARTIAL_CONTENT,
                length,
                Some(
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{total}"))
                        .map_err(|_| ApiError::internal("the File range cannot be encoded"))?,
                ),
                Body::from_stream(opened.stream),
            )
        }
        ResolvedRange::Unsatisfiable => unreachable!("handled above"),
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(CONTENT_TYPE, media_type_header);
    if let Some(disposition) = disposition_header {
        headers.insert(CONTENT_DISPOSITION, disposition);
    }
    if let Some(content_range) = content_range {
        headers.insert(CONTENT_RANGE, content_range);
    }
    headers.insert(ETAG, etag);
    headers.insert(CACHE_CONTROL, HeaderValue::from_static(FILE_CACHE_CONTROL));
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(media_type) = inline_media_type {
        add_inline_headers(headers, media_type);
    }

    Ok(response)
}

/// Matches If-None-Match with RFC 9110's weak comparison for GET.
pub fn if_none_match(headers: &HeaderMap, etag: &HeaderValue) -> bool {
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

pub(super) fn file_disposition(name: &str, disposition: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use neha::time::Timestamp;

    fn message(text: String) -> neha_record::state::MessageView {
        neha_record::state::MessageView {
            task_status: None,
            id: Id::new(),
            chat: Id::new(),
            author: Author::User(Id::new()),
            acting: None,
            text,
            file: None,
            files: Vec::new(),
            card: None,
            app_context: Vec::new(),
            at: Timestamp::UNIX_EPOCH,
            seq: Seq::ZERO,
            run: None,
            runs: Vec::new(),
            mentions: Vec::new(),
            all_bots: false,
            thread_id: None,
            reply_to: None,
            handoff: None,
            compacted: None,
            compacted_summary: None,
            run_summary: None,
            automation: None,
            source_channel: None,
        }
    }

    #[test]
    fn an_oversized_message_is_cut_to_the_answer_bound() {
        // NUL text expands sixfold in JSON, and a Card this large would defeat
        // any text-only cut.
        let mut newest = message("\0".repeat(20 * 1024));
        newest.card = Some(neha::record::CardData {
            kind: "app".to_owned(),
            file: Some(Id::new()),
            input: Some(serde_json::json!({"html": "x".repeat(64 * 1024)})),
            result: None,
            csp: None,
            server: None,
            permissions: None,
            question: None,
        });
        let (messages, truncated) = cap_bot_messages(vec![newest]);
        assert!(truncated, "the oversized Message is reported truncated");
        let size = serde_json::to_vec(&messages).unwrap().len();
        assert!(
            size <= neha_bot::run::MAX_ANSWER_BYTES,
            "the serialized answer fits: {size}"
        );
        assert!(
            messages[0].card.is_none(),
            "an oversized Card is dropped rather than sent raw"
        );
        assert!(
            messages[0].text.len() < 20 * 1024,
            "the escaped text is cut until it fits"
        );
    }

    #[test]
    fn bot_write_vault_fields_are_clearing_owners() {
        fn clearing<T: zeroize::Zeroize + zeroize::ZeroizeOnDrop>() {}
        clearing::<crate::vault::SecretString>();

        let fields: Vec<crate::vault::SecretString> =
            crate::vault::scrub_field_values(None, "write-secret-value")
                .expect("the legacy value decodes");
        let mut builder = crate::vault::SecretSet::builder();
        for value in fields {
            builder.add_secret(&value);
        }
        let scrubber = builder.build();
        assert_eq!(
            scrub_bot_write_text(&scrubber, "before write-secret-value after").unwrap(),
            "before [redacted] after"
        );
    }

    #[test]
    fn inline_media_types_resolve_to_canonical_constants() {
        assert_eq!(
            canonical_inline_media_type("Image/PNG; charset=binary"),
            Some("image/png")
        );
        assert_eq!(
            canonical_inline_media_type(" application/pdf ; version=1"),
            Some("application/pdf")
        );
        assert_eq!(canonical_inline_media_type("text/html"), None);
        assert_eq!(canonical_inline_media_type("image/png, text/html"), None);
    }

    #[test]
    fn a_range_is_fully_parsed_before_its_bounds_are_checked() {
        for range in ["bytes=10-x", "bytes=10-2-3", "bytes=10-2,3-4"] {
            let mut headers = HeaderMap::new();
            headers.insert(RANGE, HeaderValue::from_str(range).unwrap());
            assert_eq!(resolve_range(&headers, 10), ResolvedRange::Full, "{range}");
        }
        for range in ["bytes=10-", "bytes=10-20"] {
            let mut headers = HeaderMap::new();
            headers.insert(RANGE, HeaderValue::from_str(range).unwrap());
            assert_eq!(
                resolve_range(&headers, 10),
                ResolvedRange::Unsatisfiable,
                "{range}"
            );
        }
    }

    #[test]
    fn the_print_trigger_precedes_the_document_closing_tag() {
        for (html, closing) in [
            (
                b"<body><p>one</p></body></html>".as_slice(),
                "</body></html>",
            ),
            (
                b"<BODY><p>one</p></BODY></HTML>".as_slice(),
                "</BODY></HTML>",
            ),
            (
                b"<body><script>const closing = \"</body>\";</script></body></html>".as_slice(),
                "</body></html>",
            ),
            (b"<p>one</p></html>".as_slice(), "</html>"),
        ] {
            let printed = page_print_html(html);
            let text = std::str::from_utf8(&printed).unwrap();
            let trigger = text.find("window.print()").unwrap();
            let closing_position = text.rfind(closing).unwrap();
            assert!(trigger < closing_position, "{text}");
            assert!(text.contains("neha.page-print.ready"), "{text}");
            assert!(text.contains("neha.page-print.done"), "{text}");
            assert!(text.ends_with(closing));
        }
        let fragment = page_print_html(b"<p>fragment</p>");
        assert!(fragment.starts_with(b"<p>fragment</p>"));
        assert!(fragment.ends_with(b"</script>\n"));
    }

    #[test]
    fn office_preview_names_only_supported_documents() {
        assert_eq!(
            office_preview_name("report.docx", "application/octet-stream").as_deref(),
            Some("report.docx")
        );
        assert_eq!(
            office_preview_name("report", "application/msword").as_deref(),
            Some("report.doc")
        );
        assert_eq!(
            office_preview_name(
                "budget.bin",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            )
            .as_deref(),
            Some("budget.xlsx")
        );
        assert_eq!(office_preview_name("report.pdf", "application/pdf"), None);
        assert_eq!(
            office_preview_name("report.odt", "application/octet-stream"),
            None
        );
    }

    #[test]
    fn preview_errors_stay_calm_and_suggest_the_download_fallback() {
        assert!(
            preview_api_error(PreviewError::Invalid("bad".to_owned()))
                .message()
                .contains("download the file")
        );
        assert!(
            preview_api_error(PreviewError::Unavailable)
                .message()
                .contains("download the file")
        );
        assert!(
            preview_api_error(PreviewError::OutputTooLarge)
                .message()
                .contains("too large to preview")
        );
    }
    #[test]
    fn missing_fonts_header_is_percent_encoded_utf8_json() {
        let header = missing_fonts_header(&["Arial".to_owned(), "宋体".to_owned()]).unwrap();
        let decoded: Vec<String> =
            serde_json::from_str(&percent_decode(header.to_str().unwrap())).unwrap();
        assert_eq!(decoded, vec!["Arial".to_owned(), "宋体".to_owned()]);
        assert!(missing_fonts_header(&[]).is_none());
        assert!(header.to_str().unwrap().is_ascii());
    }

    #[test]
    fn a_preview_validator_answers_a_304_without_a_body() {
        let response = not_modified_preview(HeaderValue::from_static("\"preview\""));
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[ETAG], "\"preview\"");
        assert_eq!(response.headers()[CACHE_CONTROL], FILE_CACHE_CONTROL);
    }

    fn percent_decode(value: &str) -> String {
        let bytes = value.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 3 <= bytes.len() {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap();
                decoded.push(u8::from_str_radix(hex, 16).unwrap());
                index += 3;
            } else {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(decoded).unwrap()
    }
}
