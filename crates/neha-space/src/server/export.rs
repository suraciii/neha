//! The Space Owner or Admin's live export of this Space's portable archive.
//!
//! Phase 1 spools the consistent database snapshot tables into a private
//! staging directory and validates all export caps before sending HTTP
//! headers. Phase 2 streams the gzip tar archive directly into an in-memory
//! duplex pipe backed by the response body, bounded to one concurrent export
//! per Space (`429 Too Many Requests` when busy).

use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use neha::id::Id;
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
