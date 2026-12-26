//! Local filesystem atomic-write, scratch-file cleanup, and bounded read rules.

use std::path::{Path, PathBuf};

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use neha::id::Id;
use opendal::Operator;
use opendal::services::Fs;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use super::keys::{hex_digest, key};
use super::{BlobsError, StoredBlob};

/// Opens the local directory that holds the bytes.
pub(super) fn local_operator(root: &Path) -> Result<Operator, BlobsError> {
    Operator::new(Fs::default().root(&root.to_string_lossy())).map_err(BlobsError::Open)
}

/// One local scratch file removed synchronously if its write is cancelled.
struct LocalTempFile {
    path: PathBuf,
    armed: bool,
}

impl LocalTempFile {
    /// Creates the scratch file synchronously before arming cleanup. A
    /// cancelled write can then never lose a race with an asynchronous
    /// create: the file this guard removes is already the only one at `path`,
    /// and every later open truncates that existing file instead of creating.
    fn create(path: PathBuf) -> Result<Self, std::io::Error> {
        std::fs::File::create(&path)?;
        Ok(Self { path, armed: true })
    }

    async fn cleanup(&mut self) {
        match tokio::fs::remove_file(&self.path).await {
            Ok(()) => self.armed = false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.armed = false,
            Err(_) => {}
        }
    }
}

impl Drop for LocalTempFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Writes the bytes beside their place, then publishes them under the digest.
///
/// A hard link is the publish step: it fails when the object already exists,
/// so a concurrent writer can never replace complete bytes. The scratch file
/// is this write's own, so it is removed whatever happens.
pub(super) async fn local_put(
    root: &Path,
    scratch: &Path,
    key: &str,
    bytes: &[u8],
) -> Result<(), BlobsError> {
    tokio::fs::create_dir_all(scratch).await?;
    let mut temp = LocalTempFile::create(scratch.join(Id::new().to_string()))?;
    let written = write_complete(&temp.path, bytes).await;
    let published = match written {
        Ok(()) => publish(&temp.path, &root.join(key)).await,
        Err(error) => Err(error),
    };
    temp.cleanup().await;

    published
}

/// Streams bytes into one scratch file, then publishes it under its digest.
///
/// The digest is computed while the chunks arrive, so the content is known as
/// soon as the stream ends and no bytes are held in memory beyond one chunk.
pub(super) async fn local_put_stream<S>(
    root: &Path,
    scratch: &Path,
    stream: S,
    max_bytes: u64,
) -> Result<StoredBlob, BlobsError>
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
{
    tokio::fs::create_dir_all(scratch).await?;
    let mut temp = LocalTempFile::create(scratch.join(Id::new().to_string()))?;
    let written = write_stream(&temp.path, stream, max_bytes).await;
    let stored = match written {
        Ok(stored) => {
            let key = key(&stored.sha256)?;
            publish(&temp.path, &root.join(key)).await.map(|()| stored)
        }
        Err(error) => Err(error),
    };
    temp.cleanup().await;

    stored
}

/// Writes the bytes beside their place, then renames them over the target.
///
/// Unlike [`publish`], a rename replaces an existing object in one step, so a
/// reader sees either the old or the new bytes and never a partial write. The
/// scratch file is named after `label` and is this write's own, so it is
/// removed whatever happens.
pub(super) async fn local_replace(
    root: &Path,
    scratch: &Path,
    label: &str,
    key: &str,
    bytes: &[u8],
) -> Result<(), BlobsError> {
    tokio::fs::create_dir_all(scratch).await?;
    let mut temp = LocalTempFile::create(scratch.join(format!("{label}-{}", Id::new())))?;
    let stored = match write_complete(&temp.path, bytes).await {
        Ok(()) => {
            let target = root.join(key);
            let prepared = match target.parent() {
                Some(parent) => tokio::fs::create_dir_all(parent).await,
                None => Ok(()),
            };
            match prepared {
                Ok(()) => tokio::fs::rename(&temp.path, &target)
                    .await
                    .map_err(BlobsError::from),
                Err(error) => Err(error.into()),
            }
        }
        Err(error) => Err(error),
    };
    temp.cleanup().await;

    stored
}

/// Reads one local file without buffering past `limit` bytes.
pub(super) async fn read_local_bounded(
    path: &Path,
    limit: u64,
    too_large: fn() -> BlobsError,
) -> Result<Vec<u8>, BlobsError> {
    let mut file = tokio::fs::File::open(path).await?;
    let metadata = file.metadata().await?;
    if metadata.len() > limit {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    (&mut file)
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }

    Ok(bytes)
}

/// Writes one incoming stream to a scratch file and hashes it as it arrives.
async fn write_stream<S>(path: &Path, stream: S, max_bytes: u64) -> Result<StoredBlob, BlobsError>
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
{
    let std_file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    let mut file = tokio::fs::File::from_std(std_file);
    let mut hasher = Sha256::new();
    let mut total = 0_u64;
    let mut stream = std::pin::pin!(stream);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(BlobsError::Upload)?;
        let next = total.saturating_add(chunk.len() as u64);
        if next > max_bytes {
            return Err(BlobsError::FileTooLarge);
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        total = next;
    }
    file.sync_all().await?;
    let sha256 = hex_digest(hasher.finalize());

    Ok(StoredBlob {
        sha256,
        size: total,
    })
}

/// Writes all bytes of one blob and waits until they are on the device.
async fn write_complete(path: &Path, bytes: &[u8]) -> Result<(), BlobsError> {
    let std_file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    let mut file = tokio::fs::File::from_std(std_file);
    file.write_all(bytes).await?;
    file.sync_all().await?;

    Ok(())
}

/// Publishes a complete scratch file under its final name.
async fn publish(temp: &Path, target: &Path) -> Result<(), BlobsError> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    match tokio::fs::hard_link(temp, target).await {
        Ok(()) => Ok(()),
        // The object is already published, and content addressing makes it
        // the same bytes by definition.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}
