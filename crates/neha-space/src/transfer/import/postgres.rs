//! PostgreSQL archive import and Space cleanup for `neha-space-export/1`.

use neha::id::Id;
use neha_record_sql::transfer::import::{ImportBackend, PostgresImportLease};
use tokio::io::AsyncRead;

use crate::transfer::format::ArchiveReader;

use super::{
    BlobWriter, FinalizedImport, ImportSummary, TransferError, consume_archive, database_error,
    finalize_parsed, validate_owner_inputs,
};

pub(super) async fn postgres_put_content_blob<R: AsyncRead + Unpin>(
    blobs: &neha_blob::blobs::Blobs,
    reader: &mut ArchiveReader<R>,
    relative: &str,
    max_bytes: u64,
) -> Result<(String, u64), TransferError> {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(4);
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let pump = async move {
        let mut chunk = [0_u8; 64 * 1024];
        let outcome = loop {
            match reader.read_chunk(&mut chunk).await {
                Ok(0) => break Ok(()),
                Ok(read) => {
                    let piece = bytes::Bytes::copy_from_slice(&chunk[..read]);
                    if tx.send(Ok(piece)).await.is_err() {
                        break Ok(());
                    }
                }
                Err(error) => {
                    let _ = tx
                        .send(Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "archive entry read failed",
                        )))
                        .await;
                    break Err(error);
                }
            }
        };
        // The content stream ends when the sender closes, not when the pump
        // future is dropped by `join!`: close it explicitly so `put_stream`
        // can finish while this task still polls the join.
        drop(tx);
        outcome
    };
    let put = blobs.put_stream(stream, max_bytes);
    let (pumped, stored) = tokio::join!(pump, put);
    match (pumped, stored) {
        (Err(error), _) => Err(error),
        (Ok(()), Ok(stored)) => Ok((stored.sha256, stored.size)),
        (Ok(()), Err(error)) => Err(database_error(format!(
            "blob store failed for {relative}: {error}"
        ))),
    }
}

/// Imports one archive into a new PostgreSQL Space.
///
/// Refuses a `new_space_id` that already has any persisted row before writing
/// or cleaning up anything. Business rows are written in short batched
/// Space-scoped transactions with `set_config('neha.space_id', new_space_id,
/// true)` (Row Level Security enforced) while a temporary `space_leases`
/// sentinel prevents concurrent Space open; zero database connection is held
/// while uploading blobs, and finalized identity/record markers commit in one
/// short final transaction before the sentinel row is removed. On any failure
/// the sentinel heartbeat is stopped and [`cleanup_postgres_space_rows`]
/// removes all committed rows before returning the error. Blobs already
/// uploaded to `blobs` are left for the deployment to purge from the new
/// Space's blob prefix.
pub async fn import_postgres_archive(
    pool: &neha_record_sql::db::PgPool,
    blobs: &neha_blob::blobs::Blobs,
    archive: impl AsyncRead + Unpin,
    new_space_id: Id,
    owner_subject: &str,
    owner_display_name: &str,
) -> Result<ImportSummary, TransferError> {
    validate_owner_inputs(owner_subject, owner_display_name)?;
    if neha_record_sql::transfer::import::postgres_space_has_rows(pool, new_space_id)
        .await
        .map_err(TransferError::from)?
    {
        return Err(TransferError::InvalidDestination(
            "the target Space identifier already has persisted rows".to_owned(),
        ));
    }
    let schemas = ImportBackend::postgres_target_schemas(pool)
        .await
        .map_err(TransferError::from)?;
    let mut lease = Some(
        PostgresImportLease::acquire(pool, new_space_id)
            .await
            .map_err(TransferError::from)?,
    );
    let new_computer_id = Id::new();
    let outcome = async {
        let parsed = {
            let mut backend = ImportBackend::postgres_batched(pool, new_space_id);
            let blob_writer = BlobWriter::Postgres { blobs };
            consume_archive(
                &mut backend,
                &blob_writer,
                &schemas,
                archive,
                new_space_id,
                new_computer_id,
            )
            .await?
        };
        let mut backend = ImportBackend::postgres_finalize(pool, new_space_id)
            .await
            .map_err(TransferError::from)?;
        let finalized = finalize_parsed(
            &mut backend,
            &schemas,
            parsed,
            new_space_id,
            new_computer_id,
            owner_subject,
            owner_display_name,
        )
        .await?;
        backend
            .write_next_wakeup(finalized.last_seq)
            .await
            .map_err(TransferError::from)?;
        backend
            .verify_record(finalized.last_seq)
            .await
            .map_err(TransferError::from)?;
        backend.commit().await.map_err(TransferError::from)?;
        if let Some(lease) = lease.take() {
            lease.release().await.map_err(TransferError::from)?;
        }
        Ok::<FinalizedImport, TransferError>(finalized)
    }
    .await;
    let finalized = match outcome {
        Ok(finalized) => finalized,
        Err(error) => {
            if let Some(mut lease) = lease.take() {
                lease.stop().await;
            }
            let _ =
                neha_record_sql::transfer::import::cleanup_postgres_space_rows(pool, new_space_id)
                    .await;
            return Err(error);
        }
    };
    Ok(ImportSummary {
        tables: finalized.tables,
        rows: finalized.rows,
        blobs: finalized.blobs,
        owner_account_id: finalized.owner_account_id,
        source_space_id: finalized.source_space_id,
    })
}

/// Removes every Space-scoped row for one PostgreSQL Space across all
/// [`neha_record_sql::postgres::SPACE_TABLES`].
///
/// Idempotent: deleting an absent Space removes nothing and succeeds. When
/// `events` holds rows for `space_id`, marks `space_leases.draining = true`
/// and invokes `neha_purge_space_events($1::uuid)` so cleanup succeeds under
/// the least-privilege `neha_runtime` role before removing every remaining
/// Space table and finally `space_leases`. Tables without a `space_id` column
/// (the shared schema catalog) are never touched.
pub async fn cleanup_postgres_space_rows(
    pool: &neha_record_sql::db::PgPool,
    space_id: Id,
) -> Result<(), TransferError> {
    neha_record_sql::transfer::import::cleanup_postgres_space_rows(pool, space_id)
        .await
        .map_err(TransferError::from)
}
