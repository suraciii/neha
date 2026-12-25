//! The Space Owner or Admin's live export of this Space's portable archive.
//!
//! Phase 1 spools the consistent database snapshot tables into a private
//! staging directory and validates all export caps before sending HTTP
//! headers. Phase 2 streams the gzip tar archive directly into an in-memory
//! duplex pipe backed by the response body, bounded to one concurrent export
//! per Space (`429 Too Many Requests` when busy).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path as PathParams, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use neha::id::Id;
use neha::record::Author;
use neha::seq::Seq;
use neha_record::state::{FileView, MessageView, StateAccess as _};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::error::ApiError;
#[cfg(feature = "postgres")]
use crate::transfer::prepare_postgres_export;
use crate::transfer::{
    ExportGuard, OwnedBlobSource, SpaceExportMeta, TransferError, prepare_sqlite_export,
    write_archive_to_writer,
};

use super::{Authed, SPACE_EXPORT_HOST_SCHEMA_VERSION, SpaceServer};

const EXPORT_DUPLEX_BYTES: usize = 256 * 1024;
const EXPORT_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const CHAT_EXPORT_PAGE_SIZE: usize = 500;
const CHAT_EXPORT_MAX_MESSAGES: usize = 50_000;
const CHAT_EXPORT_MAX_BYTES: usize = 32 * 1024 * 1024;
const CHAT_EXPORT_BYTE_TRUNCATION_FOOTER: &str =
    "\n---\n\n> Export truncated at the 32 MiB size limit.\n";
const CHAT_EXPORT_MESSAGE_CAP_FOOTER: &str = "\n---\n\n> Export capped at 50000 messages.\n";

/// Holds the streaming export reader, background writer handle, staging
/// directory cleanup guard, and concurrency permit.
struct ExportStreamState {
    reader: tokio::io::DuplexStream,
    writer_task: Option<tokio::task::JoinHandle<Result<(), TransferError>>>,
    guard: Option<Arc<ExportGuard>>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    space_id: String,
    done: bool,
}

impl Drop for ExportStreamState {
    fn drop(&mut self) {
        if let Some(handle) = self.writer_task.take() {
            handle.abort();
        }
        self.guard.take();
        self.permit.take();
    }
}

/// Streams this Space's portable export archive to its Owner or Admin.
pub(super) async fn export_space(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
) -> Result<Response, ApiError> {
    if !account.administers() {
        return Err(ApiError::forbidden(
            "only the Space Owner or an Admin can export this Space",
        ));
    }
    let permit = Arc::clone(&server.export_gate)
        .try_acquire_owned()
        .map_err(|_| ApiError::quota("a Space export is already in progress"))?;
    let space_id: Id = server
        .space_id
        .parse()
        .map_err(|_| ApiError::internal("the Space identity is invalid"))?;
    let name = server
        .authority
        .space_name(&server.space_id)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let meta = SpaceExportMeta {
        space_id,
        name,
        address: String::new(),
        schema_version: neha_record_sql::schema::SCHEMA_VERSION,
        host_schema_version: SPACE_EXPORT_HOST_SCHEMA_VERSION,
    };
    let tmp_dir = server.home.root().join("tmp");
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(|_| ApiError::internal("the Space export could not be started"))?;

    let (prepared, blobs) = {
        #[cfg(feature = "postgres")]
        {
            if let Some(pool) = server.pg_pool.as_ref() {
                let prepared = prepare_postgres_export(pool, space_id, &meta, &tmp_dir).await;
                (
                    prepared,
                    OwnedBlobSource::Store(Arc::clone(&server.plane.blobs)),
                )
            } else {
                let prepared = prepare_sqlite_export(&server.home.db_path(), &meta, &tmp_dir).await;
                (
                    prepared,
                    OwnedBlobSource::Local {
                        root: server.home.blobs_dir(),
                    },
                )
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            let prepared = prepare_sqlite_export(&server.home.db_path(), &meta, &tmp_dir).await;
            (
                prepared,
                OwnedBlobSource::Local {
                    root: server.home.blobs_dir(),
                },
            )
        }
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            tracing::warn!(
                target: "neha::space",
                event = "space.export.failed",
                space = %server.space_id,
                error_kind = export_error_kind(&error),
                "a Space export failed before the response body started"
            );
            return Err(ApiError::internal(
                "the Space export could not be completed",
            ));
        }
    };

    let (streaming, guard) = prepared.into_streaming();
    let guard = Arc::new(guard);
    let (duplex_writer, duplex_reader) = tokio::io::duplex(EXPORT_DUPLEX_BYTES);
    let writer_guard = Arc::clone(&guard);
    let writer_task = tokio::spawn(async move {
        let _guard = writer_guard;
        let (mut writer, _summary) =
            write_archive_to_writer(streaming, blobs, duplex_writer).await?;
        writer.shutdown().await?;
        Ok(())
    });

    let state = ExportStreamState {
        reader: duplex_reader,
        writer_task: Some(writer_task),
        guard: Some(guard),
        permit: Some(permit),
        space_id: server.space_id.clone(),
        done: false,
    };
    let stream = futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        let mut buffer = vec![0_u8; EXPORT_STREAM_CHUNK_BYTES];
        match state.reader.read(&mut buffer).await {
            Ok(0) => {
                state.done = true;
                let writer_result = if let Some(handle) = state.writer_task.take() {
                    handle.await
                } else {
                    Ok(Ok(()))
                };
                // The writer task has already exited and dropped its guard
                // clone; remove the staging dir and release the permit now so
                // nothing is left behind before the HTTP response finishes.
                if let Some(guard) = state.guard.take() {
                    guard.cleanup().await;
                }
                state.permit.take();
                match writer_result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => {
                        tracing::warn!(
                            target: "neha::space",
                            event = "space.export.stream_failed",
                            space = %state.space_id,
                            error_kind = export_error_kind(&error),
                            "a Space export failed while streaming the response body"
                        );
                        Some((
                            Err(std::io::Error::other("the Space export stream failed")),
                            state,
                        ))
                    }
                    Err(_) => {
                        tracing::warn!(
                            target: "neha::space",
                            event = "space.export.stream_aborted",
                            space = %state.space_id,
                            "a Space export writer task terminated unexpectedly"
                        );
                        Some((
                            Err(std::io::Error::other("the Space export stream failed")),
                            state,
                        ))
                    }
                }
            }
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buffer)), state))
            }
            Err(error) => {
                state.done = true;
                if let Some(handle) = state.writer_task.take() {
                    handle.abort();
                    let _ = handle.await;
                }
                if let Some(guard) = state.guard.take() {
                    guard.cleanup().await;
                }
                state.permit.take();
                Some((Err(error), state))
            }
        }
    });
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/gzip"));
    headers.insert(
        CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"neha-space-export.tar.gz\""),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn export_error_kind(error: &TransferError) -> &'static str {
    match error {
        TransferError::Io(_) => "io",
        TransferError::InvalidArchive(_) => "invalid_archive",
        TransferError::InvalidSource(_) => "invalid_source",
        TransferError::MissingBlob(_) => "missing_blob",
        TransferError::CorruptBlob { .. } => "corrupt_blob",
        TransferError::Database(_) => "database",
        TransferError::InvalidDestination(_) => "invalid_destination",
    }
}

/// Exports one readable Chat, Group, or Board conversation as Markdown.
///
/// Reads directly from the Space Record in deterministic sequence order with
/// zero Model calls, bounded by [`CHAT_EXPORT_MAX_MESSAGES`] and
/// [`CHAT_EXPORT_MAX_BYTES`].
pub(super) async fn export_chat(
    State(server): State<Arc<SpaceServer>>,
    Authed { account, .. }: Authed,
    PathParams(chat): PathParams<String>,
) -> Result<Response, ApiError> {
    let chat: Id = chat
        .parse()
        .map_err(|_| ApiError::not_found("no such Conversation"))?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !state.reads_container(chat, account.id) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    render_chat_export_response(&server, chat).await
}

/// Exports the Conversation bound to a Bot's live run token as Markdown so the
/// Bot can archive, filter, summarize, or bundle the conversation without
/// spending Model context tokens paginating history.
pub(super) async fn bot_export_chat(
    State(server): State<Arc<SpaceServer>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (token, _) = super::files::bot_bearer(&server, &headers).await?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !super::files::bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    let response = render_chat_export_response(&server, token.chat).await?;
    // Re-check live token and Conversation access after async Store reads so
    // a revocation or run cancellation during export cannot release bytes.
    crate::commands::ensure_bot_token_live(&server.state, &server.bot_runtime, &token)?;
    {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        if !super::files::bot_reads_conversation(&state, &token) {
            return Err(ApiError::not_found("no such Conversation"));
        }
    }
    Ok(response)
}

async fn render_chat_export_response(
    server: &Arc<SpaceServer>,
    chat: Id,
) -> Result<Response, ApiError> {
    let (title, users, bots) = {
        let state = server
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let title = if let Some(chat_view) = state.chats.get(&chat) {
            state
                .bots
                .get(&chat_view.bot)
                .map(|bot| bot.name.clone())
                .unwrap_or_else(|| "Chat".to_owned())
        } else if let Some(group) = state.groups.get(&chat) {
            group.name.clone()
        } else if let Some(board) = state.boards.get(&chat) {
            board.name.clone()
        } else {
            "Conversation".to_owned()
        };
        let users: HashMap<Id, String> = state
            .users
            .values()
            .map(|user| (user.id, user.display_name.clone()))
            .collect();
        let bots: HashMap<Id, String> = state
            .bots
            .values()
            .map(|bot| (bot.id, bot.name.clone()))
            .collect();
        (title, users, bots)
    };

    let mut markdown = begin_chat_markdown(&title);
    let mut cursor = Seq::ZERO;
    let mut rendered_messages = 0usize;
    let mut hit_byte_cap = false;
    let mut hit_message_cap = false;
    let mut pages: HashMap<Id, String> = HashMap::new();

    while rendered_messages < CHAT_EXPORT_MAX_MESSAGES {
        let limit = (CHAT_EXPORT_MAX_MESSAGES - rendered_messages).min(CHAT_EXPORT_PAGE_SIZE);
        let mut page = server
            .store
            .reader()
            .messages_after(chat, None, cursor, Some(limit + 1))
            .await
            .map_err(|_| ApiError::internal("the conversation could not be read"))?;
        if page.is_empty() {
            break;
        }
        let has_more = page.len() > limit;
        if has_more {
            page.truncate(limit);
        }
        cursor = page.last().map_or(cursor, |message| message.seq);

        let mut file_ids = Vec::new();
        for message in &page {
            if message.files.is_empty() {
                if let Some(file_id) = message.file {
                    file_ids.push(file_id);
                }
            } else {
                file_ids.extend(message.files.iter().copied());
            }
            if let Some(card) = message.card.as_ref()
                && card.kind == neha::record::PAGE_CARD_KIND
                && let Some(input) = card.input.as_ref()
                && let Ok(reference) =
                    serde_json::from_value::<neha::record::PageCardReference>(input.clone())
                && !pages.contains_key(&reference.page)
                && let Ok(Some(view)) = server.store.reader().page_by_id(reference.page).await
                && view.chat == chat
            {
                pages.insert(reference.page, view.title);
            }
        }
        let files = if file_ids.is_empty() {
            HashMap::new()
        } else {
            server
                .store
                .reader()
                .files_in_scope(chat, file_ids)
                .await
                .map_err(|_| ApiError::internal("the conversation Files could not be read"))?
        };

        for message in &page {
            if !append_chat_message(
                &mut markdown,
                message,
                &users,
                &bots,
                &files,
                &pages,
                CHAT_EXPORT_MAX_BYTES,
            ) {
                hit_byte_cap = true;
                break;
            }
            rendered_messages += 1;
        }
        if hit_byte_cap {
            break;
        }
        if rendered_messages >= CHAT_EXPORT_MAX_MESSAGES && has_more {
            hit_message_cap = true;
            break;
        }
        if !has_more {
            break;
        }
    }
    finish_chat_markdown(&mut markdown, hit_byte_cap, hit_message_cap);

    let disposition = chat_export_disposition(&title);

    let mut response = Response::new(Body::from(markdown));
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/markdown; charset=utf-8"),
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(CONTENT_DISPOSITION, value);
    }
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

fn begin_chat_markdown(title: &str) -> String {
    let mut out = String::new();
    let heading = single_line(title);
    let _ = writeln!(
        out,
        "# {}\n",
        if heading.is_empty() {
            "Conversation"
        } else {
            &heading
        }
    );
    out
}

/// Appends one Message to the export buffer if it fits inside `max_bytes`
/// while leaving room for the truncation footer. Returns `false` when the
/// Message would push the response over the strict byte budget.
fn append_chat_message(
    out: &mut String,
    message: &MessageView,
    users: &HashMap<Id, String>,
    bots: &HashMap<Id, String>,
    files: &HashMap<Id, FileView>,
    pages: &HashMap<Id, String>,
    max_bytes: usize,
) -> bool {
    let footer_reserve = CHAT_EXPORT_BYTE_TRUNCATION_FOOTER
        .len()
        .max(CHAT_EXPORT_MESSAGE_CAP_FOOTER.len());
    let body_budget = max_bytes.saturating_sub(footer_reserve);

    let mut entry = String::new();
    let author = match message.author {
        Author::User(id) => users.get(&id).map(String::as_str).unwrap_or("User"),
        Author::Bot(id) => bots.get(&id).map(String::as_str).unwrap_or("Bot"),
    };
    let safe_author = single_line(author);
    let _ = writeln!(entry, "---\n\n### {safe_author} · {}\n", message.at);
    if !message.text.trim().is_empty() {
        entry.push_str(message.text.trim_end());
        entry.push_str("\n\n");
    }
    let ids: Vec<Id> = if message.files.is_empty() {
        message.file.into_iter().collect()
    } else {
        message.files.clone()
    };
    for file_id in ids {
        if let Some(file) = files.get(&file_id) {
            let name = markdown_inline_code(&file.name);
            let _ = writeln!(entry, "- File: {name} ({} bytes)", file.size);
        } else {
            let _ = writeln!(entry, "- File: `{file_id}`");
        }
    }
    if let Some(card) = message.card.as_ref()
        && card.kind == neha::record::PAGE_CARD_KIND
        && let Some(input) = card.input.as_ref()
        && let Ok(reference) =
            serde_json::from_value::<neha::record::PageCardReference>(input.clone())
    {
        let page_title = single_line(
            pages
                .get(&reference.page)
                .map(String::as_str)
                .unwrap_or("Page"),
        );
        let _ = writeln!(entry, "- Page: {page_title}");
    }
    if !entry.ends_with("\n\n") {
        entry.push('\n');
    }

    if out.len().saturating_add(entry.len()) > body_budget {
        return false;
    }
    out.push_str(&entry);
    true
}

fn finish_chat_markdown(out: &mut String, hit_byte_cap: bool, hit_message_cap: bool) {
    if hit_byte_cap {
        out.push_str(CHAT_EXPORT_BYTE_TRUNCATION_FOOTER);
    } else if hit_message_cap {
        out.push_str(CHAT_EXPORT_MESSAGE_CAP_FOOTER);
    }
}

/// Collapses CR/LF control breaks so untrusted titles or display names stay on
/// a single Markdown heading or list line.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Formats a filename as a valid CommonMark inline code span even when the
/// name itself contains backticks or newlines.
fn markdown_inline_code(text: &str) -> String {
    let cleaned = single_line(text);
    let mut longest_run = 0usize;
    let mut current_run = 0usize;
    for ch in cleaned.chars() {
        if ch == '`' {
            current_run += 1;
            longest_run = longest_run.max(current_run);
        } else {
            current_run = 0;
        }
    }
    let fence = "`".repeat(longest_run + 1);
    let needs_pad = cleaned.starts_with('`')
        || cleaned.ends_with('`')
        || (cleaned.starts_with(' ') && cleaned.ends_with(' ') && !cleaned.trim().is_empty());
    if needs_pad {
        format!("{fence} {cleaned} {fence}")
    } else {
        format!("{fence}{cleaned}{fence}")
    }
}

/// Builds a `Content-Disposition` header with both an ASCII `filename` fallback
/// and an RFC 8187 UTF-8 `filename*` so non-ASCII Bot or Group names download
/// cleanly in modern browsers.
fn chat_export_disposition(title: &str) -> String {
    let safe_stem = safe_export_stem(title);
    let utf8_stem = utf8_export_stem(title);
    format!(
        "attachment; filename=\"{safe_stem}.md\"; filename*=UTF-8''{}.md",
        percent_encode_rfc8187(&utf8_stem)
    )
}

/// Produces an ASCII-safe filename stem for a `Content-Disposition` header.
fn safe_export_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "neha-chat-export".to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}

/// Produces a path-safe UTF-8 filename stem for RFC 8187 `filename*`.
fn utf8_export_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '-'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches(['-', '.']);
    if trimmed.is_empty() {
        "neha-chat-export".to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn percent_encode_rfc8187(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::time::Timestamp;

    #[test]
    fn safe_export_stem_sanitizes_headers_and_falls_back_on_non_ascii() {
        assert_eq!(safe_export_stem("Neha Bot"), "Neha-Bot");
        assert_eq!(safe_export_stem("../bad\"name\r\n"), "bad-name");
        assert_eq!(safe_export_stem("高三英语助手"), "neha-chat-export");
        assert!(chat_export_disposition("高三英语助手").starts_with(
            "attachment; filename=\"neha-chat-export.md\"; filename*=UTF-8''%E9%AB%98"
        ));
    }

    #[test]
    fn markdown_inline_code_handles_backticks_and_newlines() {
        assert_eq!(markdown_inline_code("exam.docx"), "`exam.docx`");
        assert_eq!(markdown_inline_code("a`b.md"), "``a`b.md``");
        assert_eq!(
            markdown_inline_code("`quoted`\nline"),
            "`` `quoted` line ``"
        );
    }

    #[test]
    fn append_chat_message_enforces_strict_byte_budget_including_footer() {
        let mut out = begin_chat_markdown("Big\nChat");
        assert_eq!(out, "# Big Chat\n\n");
        let users = HashMap::new();
        let bots = HashMap::new();
        let files = HashMap::new();
        let pages = HashMap::new();
        let budget = 256;
        let msg = MessageView {
            seq: Seq::from_i64(1).unwrap(),
            id: Id::new(),
            chat: Id::new(),
            author: Author::User(Id::new()),
            acting: None,
            text: "x".repeat(80),
            file: None,
            files: Vec::new(),
            card: None,
            app_context: Vec::new(),
            at: Timestamp::UNIX_EPOCH,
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
        };
        assert!(append_chat_message(
            &mut out, &msg, &users, &bots, &files, &pages, budget
        ));
        assert!(!append_chat_message(
            &mut out, &msg, &users, &bots, &files, &pages, budget
        ));
        finish_chat_markdown(&mut out, true, false);
        assert!(
            out.len() <= budget,
            "export exceeded budget: {} > {budget}",
            out.len()
        );
        assert!(out.ends_with(CHAT_EXPORT_BYTE_TRUNCATION_FOOTER));
    }
}
