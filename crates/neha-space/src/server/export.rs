//! The Space Owner or Admin's live export of this Space's portable archive.
//!
//! The archive is written to a unique file under this Space's own temporary
//! directory and streamed back afterwards, so a large Space is never held in
//! memory and a failed export leaves no partial file behind.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use bytes::Bytes;
use neha::id::Id;
use tokio::io::{AsyncReadExt as _, BufReader};

use crate::error::ApiError;
#[cfg(feature = "postgres")]
use crate::transfer::export_postgres_snapshot;
use crate::transfer::{SpaceExportMeta, export_sqlite_snapshot};

use super::{Authed, SPACE_EXPORT_HOST_SCHEMA_VERSION, SpaceServer};

/// Removes the temporary export file when the response body finishes or drops.
struct ExportFile {
    path: Option<PathBuf>,
}

impl ExportFile {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn remove_now(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for ExportFile {
    fn drop(&mut self) {
        self.remove_now();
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
        schema_version: crate::schema::SCHEMA_VERSION,
        host_schema_version: SPACE_EXPORT_HOST_SCHEMA_VERSION,
    };
    let tmp_dir = server.home.root().join("tmp");
    tokio::fs::create_dir_all(&tmp_dir)
        .await
        .map_err(|_| ApiError::internal("the Space export could not be started"))?;
    let target = tmp_dir.join(format!("export-{}.tar.gz", Id::new()));
    let mut cleanup = ExportFile::new(target.clone());

    let exported = {
        #[cfg(feature = "postgres")]
        {
            if let Some(pool) = server.pg_pool.as_ref() {
                export_postgres_snapshot(pool, space_id, &server.plane.blobs, &meta, &target).await
            } else {
                export_sqlite_snapshot(
                    &server.home.db_path(),
                    &server.home.blobs_dir(),
                    &meta,
                    &target,
                )
                .await
            }
        }
        #[cfg(not(feature = "postgres"))]
        {
            export_sqlite_snapshot(
                &server.home.db_path(),
                &server.home.blobs_dir(),
                &meta,
                &target,
            )
            .await
        }
    };
    if let Err(error) = exported {
        cleanup.remove_now();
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
    let file = tokio::fs::File::open(&target)
        .await
        .map_err(|_| ApiError::internal("the Space export could not be read"))?;
    let reader = BufReader::new(file);
    // The file stays alive with the stream state; dropping the body (finished
    // or cancelled) removes it.
    let stream = futures_util::stream::unfold(
        (reader, cleanup, false),
        |(mut reader, mut cleanup, done)| async move {
            if done {
                return None;
            }
            let mut buffer = vec![0_u8; 64 * 1024];
            match reader.read(&mut buffer).await {
                Ok(0) => {
                    cleanup.remove_now();
                    None
                }
                Ok(read) => {
                    buffer.truncate(read);
                    Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from(buffer)),
                        (reader, cleanup, false),
                    ))
                }
                Err(error) => {
                    cleanup.remove_now();
                    Some((Err(error), (reader, cleanup, true)))
                }
            }
        },
    );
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

fn export_error_kind(error: &crate::transfer::TransferError) -> &'static str {
    use crate::transfer::TransferError;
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
