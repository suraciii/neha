//! PostgreSQL snapshot export for `neha-space-export/1`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use neha::id::Id;
use neha_blob::blobs::BlobsError;
use neha_record_sql::transfer::export::PostgresSnapshot;

use super::{
    BlobSource, EXPORT_TABLES, ExportGuard, ExportSink, ExportSummary, PreparedExport,
    RunNormalization, SCHEMA_VERSION, SpaceExportMeta, SpooledExport, TableSink, TransferError,
    owner_id_from_meta, prepare_destination, prepare_staging_dir, resolve_export_meta,
    snapshot_error, validate_spooled_caps, write_archive,
};

pub(super) fn map_blob_error(path: &str, error: BlobsError) -> TransferError {
    if error.is_missing() {
        TransferError::MissingBlob(path.to_owned())
    } else {
        TransferError::corrupt_blob(path, error.to_string())
    }
}

async fn spool_postgres(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    let mut snapshot = PostgresSnapshot::open(pool, space_id)
        .await
        .map_err(TransferError::from)?;
    let export_meta = resolve_export_meta(meta, snapshot.meta())?;
    let owner_id = owner_id_from_meta(snapshot.meta())?;
    let normalized_runs = RunNormalization {
        run_ids: snapshot.meta().active_run_ids.iter().cloned().collect(),
    };
    let mut tables = Vec::with_capacity(EXPORT_TABLES.len());
    let mut spool_paths = Vec::with_capacity(EXPORT_TABLES.len());
    let mut content_blobs = BTreeMap::new();
    let mut plugin_digests = BTreeSet::new();
    for table in EXPORT_TABLES {
        let spool_path = guard.spool_path(table);
        spool_paths.push(spool_path.clone());
        let mut sink = TableSink::open(&spool_path).await?;
        {
            let mut export_sink = ExportSink {
                sink: &mut sink,
                owner_id: &owner_id,
                normalized_runs: &normalized_runs,
                content_blobs: &mut content_blobs,
                plugin_digests: &mut plugin_digests,
            };
            snapshot
                .write_table(table, &mut export_sink)
                .await
                .map_err(snapshot_error)?;
        }
        let descriptor = sink.finish(table).await?;
        tables.push(descriptor);
    }
    snapshot.finish().await.map_err(TransferError::from)?;
    Ok(SpooledExport {
        export_meta,
        tables,
        spool_paths,
        content_blobs,
        plugin_digests,
        active_runs: normalized_runs.run_ids.len(),
    })
}

async fn prepare_postgres_export_in(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: ExportGuard,
) -> Result<PreparedExport, TransferError> {
    // Phase-1 failures must remove the staging directory before returning so
    // the caller never observes a half-written export beside its destination.
    match spool_postgres_export(pool, space_id, meta, &guard).await {
        Ok(spooled) => Ok(PreparedExport {
            meta: meta.clone(),
            spooled,
            guard,
        }),
        Err(error) => {
            guard.cleanup().await;
            Err(error)
        }
    }
}

async fn spool_postgres_export(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    guard: &ExportGuard,
) -> Result<SpooledExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let spooled = spool_postgres(pool, space_id, meta, guard).await?;
    validate_spooled_caps(&spooled)?;
    Ok(spooled)
}

/// Phase-1 PostgreSQL snapshot preparation: spools all 45 whitelisted tables
/// inside one repeatable-read read-only transaction and validates all export
/// caps before any HTTP response headers are committed.
pub(crate) async fn prepare_postgres_export(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
    meta: &SpaceExportMeta,
    staging_parent: &Path,
) -> Result<PreparedExport, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let guard = prepare_staging_dir(staging_parent)?;
    prepare_postgres_export_in(pool, space_id, meta, guard).await
}

/// Exports one PostgreSQL Space from a repeatable-read read-only snapshot.
///
/// The transaction sets `neha.space_id` session-locally and reads only
/// `pg_catalog` for source schema introspection. Blob bytes are read through
/// `blobs` (S3 or Fs), verified, and streamed into the archive.
///
/// Destination and cleanup semantics match [`super::export_sqlite_snapshot`].
pub async fn export_postgres_snapshot(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
    blobs: &neha_blob::blobs::Blobs,
    meta: &SpaceExportMeta,
    to: &Path,
) -> Result<ExportSummary, TransferError> {
    if meta.schema_version != SCHEMA_VERSION {
        return Err(TransferError::source(format!(
            "requested source schema_version {} is not this build's {SCHEMA_VERSION}",
            meta.schema_version
        )));
    }
    if meta.space_id != space_id {
        return Err(TransferError::source(format!(
            "requested space_id {} does not match source Space {space_id}",
            meta.space_id
        )));
    }
    let guard = prepare_destination(to)?;
    let prepared = prepare_postgres_export_in(pool, space_id, meta, guard).await?;
    let blobs = BlobSource::Store(blobs);
    write_archive(prepared, blobs, to).await
}
