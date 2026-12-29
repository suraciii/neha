//! Space owns multipart lifecycle and signing. A transfer Job can only PUT
//! the parts it was given; it cannot complete an object or release a PVC.

use neha::blob::{ARCHIVE_PART_SIZE, ArchivePart, ArchiveParts, MAX_ARCHIVE_PARTS};
use neha::cluster::transfer::MAX_ARCHIVE_MANIFEST_BYTES;
use neha_blob::blobs::{Blobs, WORKSPACE_ARCHIVE_PRESIGN_TTL};
use neha_record_sql::store::archive::WorkspaceArchiveRow;

use crate::server::SpaceServer;

/// Allocate only on the active -> archiving transition. Repairing a lost
/// POST re-signs the persisted upload, never allocates a second one. `false`
/// means the caller lost the row and must not roll back the winning attempt.
pub(super) async fn begin(
    server: &SpaceServer,
    row: &mut WorkspaceArchiveRow,
    key: &str,
) -> Result<bool, String> {
    if !server.blobs.supports_multipart()
        || !server
            .store
            .workspace_archive_multipart_writable()
            .await
            .map_err(|e| e.to_string())?
    {
        return Ok(true);
    }
    let upload = server
        .blobs
        .create_multipart_upload(key)
        .await
        .map_err(|e| e.to_string())?;
    let recorded = server
        .store
        .archives()
        .set_workspace_archive_upload(row.computer_id, row.archive_generation, key, &upload)
        .await;
    if matches!(recorded, Ok(true)) {
        row.multipart_upload_id = Some(upload);
    } else {
        // No Job has received these URLs, even if the database reply was lost.
        let _ = server.blobs.abort_multipart_upload(key, &upload).await;
    }
    recorded.map_err(|e| e.to_string())
}

/// Always supply the ordinary PUT for a previous-generation Supervisor or
/// Worker. A long-lived upload ID stays in the ledger; signatures do not.
pub(super) async fn sign(
    blobs: &Blobs,
    row: &WorkspaceArchiveRow,
) -> Result<(ArchivePart, Option<ArchiveParts>), String> {
    let key = row
        .object_key
        .as_deref()
        .ok_or("the archiving row lost its persisted object key")?;
    let ttl = WORKSPACE_ARCHIVE_PRESIGN_TTL;
    let single = blobs
        .presign_workspace_archive_write(key, ttl)
        .await
        .map_err(|e| e.to_string())?;
    let single = ArchivePart {
        uri: single.uri,
        headers: single.headers,
    };
    let Some(upload) = &row.multipart_upload_id else {
        return Ok((single, None));
    };
    let mut manifest = ArchiveParts {
        part_size_bytes: ARCHIVE_PART_SIZE,
        multipart_parts: Vec::with_capacity(MAX_ARCHIVE_PARTS),
    };
    // Session tokens, custom endpoints and prefixes can make signatures much
    // longer than usual. Fit the actual serialized bytes, not a URL estimate.
    let mut remaining = MAX_ARCHIVE_MANIFEST_BYTES
        - serde_json::to_vec(&manifest)
            .map_err(|e| e.to_string())?
            .len();
    for number in 1..=MAX_ARCHIVE_PARTS as u32 {
        let signed = blobs
            .presign_upload_part(key, upload, number, ttl)
            .await
            .map_err(|e| e.to_string())?;
        let part = ArchivePart {
            uri: signed.uri,
            headers: signed.headers,
        };
        let size = serde_json::to_vec(&part).map_err(|e| e.to_string())?.len() + 1;
        if size > remaining {
            break;
        }
        remaining -= size;
        manifest.multipart_parts.push(part);
    }
    Ok((single, Some(manifest)))
}

/// Verify the actual uploaded prefix, not the (usually longer) list of
/// authorized URLs. The caller still does an independent HEAD before commit.
pub(super) async fn finish(
    blobs: &Blobs,
    key: &str,
    upload: Option<&str>,
    count: Option<u32>,
    bytes: u64,
) -> Result<(), String> {
    let Some(count) = count else {
        // An older Worker used the single PUT. Discard the unused upload.
        if let Some(upload) = upload {
            blobs
                .abort_multipart_upload(key, upload)
                .await
                .map_err(|e| e.to_string())?;
        }
        return Ok(());
    };
    let upload = upload.ok_or("the Worker reported parts for an unknown multipart upload")?;
    if count == 0
        || count as usize > MAX_ARCHIVE_PARTS
        || u64::from(count) != bytes.div_ceil(ARCHIVE_PART_SIZE)
    {
        return Err("the archive part count does not match the reported length".into());
    }
    let parts = match blobs.list_parts(key, upload).await {
        Ok(parts) => parts,
        // Completion consumes the ID. After a crash between completion and
        // the ledger CAS, only HEAD of this exact nonce key can prove success.
        Err(error) if error.is_missing() => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    if parts.len() != count as usize
        || parts.iter().enumerate().any(|(index, part)| {
            let expected = (bytes - index as u64 * ARCHIVE_PART_SIZE).min(ARCHIVE_PART_SIZE);
            part.part_number != index as u32 + 1 || part.size != expected || part.etag.is_empty()
        })
    {
        return Err("the uploaded archive parts do not match the Worker report".into());
    }
    blobs
        .complete_multipart_upload(key, upload, &parts)
        .await
        .map_err(|e| e.to_string())
}
