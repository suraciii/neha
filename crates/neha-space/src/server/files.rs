//! File, Run image, Bot file and message, and Page content HTTP endpoints.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, FailedToBufferBody, QueryRejection};
use axum::extract::{Path as PathParams, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::error::ErrorCode;
use neha::id::Id;
use serde::Deserialize;
use serde_json::Value;

use crate::commands;

use super::{ApiError, Authed, SpaceServer, bearer, broadcast};

#[derive(Deserialize)]
pub(super) struct UploadQuery {
    name: String,
    media_type: String,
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
    let (is_group, bot) = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            state.groups.contains_key(&chat),
            state.chats.get(&chat).map(|chat| chat.bot),
        )
    };
    let _group = if is_group {
        Some(server.groups.lock_many(&[chat]).await)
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
    let outcome = commands::file_upload(
        &server.store,
        &server.state,
        &server.blobs,
        &account,
        chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes: bytes.to_vec(),
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result).into_response())
}

/// Sends the bytes of a File in a Chat the account owns.
pub(super) async fn file_download(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(id): PathParams<String>,
) -> Result<Response, ApiError> {
    let file = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        id.parse()
            .ok()
            .and_then(|id| state.owned_file(id, account.id).cloned())
    }
    .ok_or_else(|| ApiError::not_found("no such File"))?;
    let bytes = server.blobs.get(&file.sha256).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&file.media_type)
            .map_err(|_| ApiError::internal("the File has no usable media type"))?,
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            percent_encode(&file.name)
        ))
        .map_err(|_| ApiError::internal("the File has no usable name"))?,
    );

    Ok(response)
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
    PathParams((run, action)): PathParams<(String, String)>,
) -> Result<Response, ApiError> {
    let digest = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        run.parse()
            .ok()
            .and_then(|run| state.runs.get(&run))
            .filter(|run| run.acting == account.id)
            .and_then(|run| {
                let action = action.parse::<Id>().ok()?;
                run.actions
                    .iter()
                    .find(|view| view.id == action)?
                    .image
                    .clone()
            })
    }
    .ok_or_else(|| ApiError::not_found("no such picture"))?;
    // A picture is a JPEG: one encoder makes every picture the loop reads.
    let bytes = server.blobs.get(&digest).await?;
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));

    Ok(response)
}

/// Returns the binding of the request's Bot run token.
async fn bot_bearer(
    server: &Arc<SpaceServer>,
    headers: &HeaderMap,
) -> Result<crate::state::BotToken, ApiError> {
    let token = bearer(headers).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "a Bot run token is required",
        )
    })?;
    let token = {
        let mut state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state.bot_token(token).ok_or_else(|| {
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
    Ok(token)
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
    let token = bot_bearer(&server, &headers).await?;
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
                    request.text.as_bytes(),
                    file.as_deref().unwrap_or("").as_bytes(),
                ],
            )
        });
        commands::bot_handoff_message(
            commands::HandoffDeps {
                store: &server.store,
                state: &server.state,
                groups: &server.groups,
                runs: &server.runs,
            },
            commands::HandoffRequest {
                token: &token,
                chat,
                to,
                text: request.text,
                file: request.file,
            },
            command,
            server.standing.limits.max_thread_handoffs,
        )
        .await?
    } else {
        let is_group = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?
            .groups
            .contains_key(&chat);
        let _group = if is_group {
            Some(server.groups.lock_many(&[chat]).await)
        } else {
            None
        };
        let _admit = server.runs.admit(token.bot).await;
        commands::bot_message(
            &server.store,
            &server.state,
            &token,
            chat,
            request.text,
            request.file,
        )
        .await?
    };
    broadcast(&server, &outcome.events);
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
    let token = bot_bearer(&server, &headers).await?;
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
    let is_group = server
        .state
        .lock()
        .map_err(|_| ApiError::internal("state lock"))?
        .groups
        .contains_key(&token.chat);
    let _group = if is_group {
        Some(server.groups.lock_many(&[token.chat]).await)
    } else {
        None
    };
    let _admit = server.runs.admit(token.bot).await;
    let upload_lock = server.upload_lock(token.chat);
    let _upload = upload_lock.lock().await;
    let outcome = commands::bot_file_upload(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        token.chat,
        commands::FileUpload {
            name: query.name,
            media_type: query.media_type,
            bytes: bytes.to_vec(),
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

    Ok(Json(outcome.result))
}

/// Sends the bytes of a File in the Chat a Bot's run token names.
pub(super) async fn bot_file_download(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
    PathParams(id): PathParams<String>,
) -> Result<Response, ApiError> {
    let token = bot_bearer(&server, &headers).await?;
    let file = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        id.parse()
            .ok()
            .and_then(|id| state.file_of(token.chat, id).cloned())
    }
    .ok_or_else(|| ApiError::not_found("no such File"))?;
    let bytes = server.blobs.get(&file.sha256).await?;
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&file.media_type)
            .map_err(|_| ApiError::internal("the File has no usable media type"))?,
    );
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename*=UTF-8''{}",
            percent_encode(&file.name)
        ))
        .map_err(|_| ApiError::internal("the File has no usable name"))?,
    );

    Ok(response)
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
    let token = bot_bearer(&server, &headers).await?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page needs a command and a title"))?;
    let bytes = page_body(body)?;
    let _library = server.library.lock().await;
    let _admit = server.runs.admit(token.bot).await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        commands::PageSave {
            page: None,
            title: query.title,
            bytes,
            command: query.command,
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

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
    let token = bot_bearer(&server, &headers).await?;
    let page = page
        .parse()
        .map_err(|_| ApiError::not_found("no such Page"))?;
    let Query(query) =
        query.map_err(|_| ApiError::invalid_argument("a Page save needs a command"))?;
    let bytes = page_body(body)?;
    let _library = server.library.lock().await;
    let outcome = commands::bot_page_save(
        &server.store,
        &server.state,
        &server.blobs,
        &token,
        commands::PageSave {
            page: Some(page),
            title: query.title,
            bytes,
            command: query.command,
        },
    )
    .await?;
    broadcast(&server, &outcome.events);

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
    let current = {
        let state = server
            .state
            .lock()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .reads_page(page, account.id)
            .map(|view| (view.sha256.clone(), view.media_type.clone()))
            .ok_or_else(|| ApiError::not_found("no such Page"))?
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
