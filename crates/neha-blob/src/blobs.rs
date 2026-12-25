//! The bytes of Files and installed Plugin archives.
//!
//! A File's bytes live under their SHA-256, so the same bytes are stored once
//! however many Files carry them. The record names a File by that digest.
//!
//! The bytes live where the Space's configuration points: a local blob
//! directory the caller names, or a prefix of an S3-compatible bucket. Both
//! backends write the same way: an object appears under `<prefix>/<first two
//! hex digits>/<digest>` only once it is complete, and a write never replaces
//! an object that exists.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use neha::blob::digest;
use neha::config::{S3Storage, Storage};
use neha::file::is_sha256;
use neha::id::Id;
use opendal::layers::{SimulateLayer, TimeoutLayer};
use opendal::services::{Fs, S3};
use opendal::{ErrorKind, FuturesBytesStream, HttpTransporter, Operator, Writer};
use opendal_http_transport_reqwest::ReqwestTransport;
use sha2::{Digest as _, Sha256};
use thiserror::Error;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

/// The most compressed bytes one installed Plugin archive may contain.
///
/// A valid Package carries at most 4 MiB of files. This larger bound covers
/// tar and gzip overhead while keeping a corrupt object from exhausting memory.
#[doc(hidden)]
pub const MAX_PLUGIN_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

/// The most bytes one public Page snapshot may hold.
///
/// A snapshot is the HTML of one Page; 2 MiB leaves room for inline styles
/// and images while keeping the public prefix from becoming a store of
/// arbitrary uploads.
pub const MAX_PUBLIC_PAGE_BYTES: usize = 2 * 1024 * 1024;

/// How long one Workspace archive presigned request stays valid.
///
/// The Supervisor's transfer Job may run up to 30 minutes, and the Worker
/// compresses and hashes the whole Workspace before it PUTs anything, so a
/// 15-minute URL would expire mid-transfer for large or cold Workspaces. The
/// request signs one object for 45 minutes: the 30-minute Job deadline plus
/// 15 minutes of scheduling, Pass 1, and upload margin. This is an explicit
/// deviation from the architecture plan's 15 minutes; the credential remains
/// single-object, single-method, and short-lived. The restore download uses
/// the same TTL for the same reason while the waiting budget stays five
/// minutes.
pub const WORKSPACE_ARCHIVE_PRESIGN_TTL: Duration = Duration::from_secs(45 * 60);

/// The largest piece one S3 write sends before its own I/O deadline resets.
///
/// A 32–64 MiB object uploaded as one request would share the 30s I/O timeout
/// across the whole body; sending 8 MiB parts keeps each part's deadline
/// independent, matching the object store's multipart minimum of 5 MiB.
const S3_WRITE_CHUNK: usize = 8 * 1024 * 1024;

/// How long a best-effort `AbortMultipartUpload` may take after a failed or
/// superseded write before returning the original write outcome.
const S3_ABORT_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest name one derived object may use under its kind's prefix.
const MAX_DERIVED_NAME_BYTES: usize = 128;

/// The prefix every public Page snapshot lives under.
const PUBLIC_PAGES_PREFIX: &str = "public-pages/";

/// The most bytes one public Bot template snapshot may hold.
///
/// A snapshot is one canonical `.neha-bot` document; 2 MiB matches the Bot
/// template and public Page bounds and keeps the public prefix from becoming
/// a store of arbitrary uploads.
pub const MAX_PUBLIC_TEMPLATE_BYTES: usize = 2 * 1024 * 1024;

/// The prefix every published Bot template snapshot lives under.
pub const PUBLIC_TEMPLATES_PREFIX: &str = "public-templates/";

/// The most bytes one Bot template file may hold.
///
/// A template is one UTF-8 JSON snapshot of a Bot; 2 MiB matches the public
/// Page snapshot bound and keeps the prefix from becoming a store of arbitrary
/// uploads.
pub const MAX_BOT_TEMPLATE_BYTES: usize = 2 * 1024 * 1024;

/// The prefix every Bot template file lives under.
pub const BOT_TEMPLATES_PREFIX: &str = "bot-templates/";

/// How long opening a new S3 connection may take before failing as unavailable.
///
/// The per-operation timeout layer bounds the transfer itself; this bounds
/// connection setup so a black-holed endpoint fails promptly instead of waiting
/// for the platform TCP timeout.
const S3_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A single-object presigned request: the URL and the signed headers the
/// transfer Job must replay. `Debug` is deliberately omitted so a presigned
/// URL or signed header can never be logged by accident.
#[derive(Clone, Eq, PartialEq)]
pub struct PresignedTransfer {
    /// The complete presigned URL.
    pub uri: String,
    /// The signed headers, as `(name, value)` pairs.
    pub headers: BTreeMap<String, String>,
}

impl From<opendal::raw::PresignedRequest> for PresignedTransfer {
    fn from(signed: opendal::raw::PresignedRequest) -> Self {
        let headers = signed
            .header()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect();
        Self {
            uri: signed.uri().to_string(),
            headers,
        }
    }
}

/// Returns the last 12 hex characters of one UUID v7 Id's random suffix.
///
/// The first 48 bits of a UUID v7 are a millisecond timestamp, so taking the
/// prefix can repeat across resets in the same millisecond or after a clock
/// step. The trailing bits are random (and monotonic in Uuid v7's random
/// tail), so the nonce is taken from the suffix.
#[doc(hidden)]
pub fn archive_nonce_from_id(id: &Id) -> String {
    let hex: String = id
        .to_string()
        .chars()
        .filter(|ch| ch.is_ascii_hexdigit())
        .collect();
    let start = hex.len().saturating_sub(12);
    hex[start..].to_ascii_lowercase()
}

/// Returns one fresh incarnation nonce for a new Workspace archive object.
///
/// A reset or restore clears the ledger generation, so a reused
/// `gen-<generation>` key would let a delayed orphan delete hit a newer
/// archive. The nonce is 12 lowercase hex characters from a fresh random Id's
/// random suffix.
#[cfg_attr(test, allow(dead_code))]
pub fn new_workspace_archive_nonce() -> String {
    archive_nonce_from_id(&Id::new())
}

/// Returns the object key of one Workspace archive under the Space's store
/// root, relative to the Space's S3 prefix.
///
/// The key is `workspaces/<computer-id>/gen-<generation>-<nonce>.tar.gz`; the
/// nonce comes from [`new_workspace_archive_nonce`] and is persisted in the
/// ledger when the archive starts, so a crash keeps using the same key and a
/// delayed orphan delete can never match a later archive generation.
pub fn workspace_archive_key(computer: Id, generation: u64, nonce: &str) -> String {
    format!("workspaces/{computer}/gen-{generation}-{nonce}.tar.gz")
}

/// Parses one canonical Workspace archive key and returns its generation.
///
/// Only `workspaces/<uuid>/gen-<decimal>-<8..16 hex nonce>.tar.gz` is an
/// archive object; legacy nonce-less keys and any other path under the prefix
/// are foreign and never swept.
pub fn worker_archive_key_generation(key: &str) -> Option<u64> {
    let rest = key.strip_prefix("workspaces/")?;
    let (computer, file) = rest.split_once('/')?;
    computer.parse::<Id>().ok()?;
    let tail = file.strip_prefix("gen-")?.strip_suffix(".tar.gz")?;
    let (generation, nonce) = tail.split_once('-')?;
    if generation.is_empty()
        || !generation.bytes().all(|byte| byte.is_ascii_digit())
        || generation.starts_with('0') && generation.len() > 1
        || !(8..=16).contains(&nonce.len())
        || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    generation.parse::<u64>().ok()
}

/// One canonical Workspace archive object listed from the store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListedArchiveObject {
    /// Canonical archive object key relative to the Space's store root.
    pub key: String,
    /// Store-reported last-modified time in Unix microseconds, if present.
    pub last_modified_micros: Option<i64>,
}

#[cfg(feature = "test-support")]
type PutPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

/// A Space's File bytes and installed Plugin archives.
pub struct Blobs {
    operator: Operator,
    backend: Backend,
    #[cfg(feature = "test-support")]
    put_pause: std::sync::Mutex<Option<PutPause>>,
}

/// Where the bytes live.
enum Backend {
    /// A local blob directory, published onto with hard links.
    Local {
        /// The directory that holds the objects.
        root: PathBuf,
        /// The directory that holds writes still in progress.
        scratch: PathBuf,
    },
    /// An S3-compatible service.
    Remote,
}

/// Owns one remote staging writer until its object has been cleaned up.
///
/// Cancelling the upload future drops this guard synchronously. The guard then
/// moves the writer into a bounded background task so Hyper can finish dropping
/// the request while the multipart upload is aborted and the staging object is
/// deleted. Normal outcomes await the same cleanup and disarm the guard.
struct RemoteWriteGuard {
    writer: Option<Writer>,
    operator: Operator,
    // A staged object is deleted when its write is abandoned. A conditional
    // write straight to a content key only aborts its incomplete upload:
    // deleting that key could remove the object another writer committed.
    delete_key: Option<String>,
    armed: bool,
}

impl RemoteWriteGuard {
    fn new(writer: Writer, operator: Operator, key: String) -> Self {
        Self {
            writer: Some(writer),
            operator,
            delete_key: Some(key),
            armed: true,
        }
    }

    fn abort_only(writer: Writer, operator: Operator) -> Self {
        Self {
            writer: Some(writer),
            operator,
            delete_key: None,
            armed: true,
        }
    }

    fn writer(&mut self) -> &mut Writer {
        self.writer
            .as_mut()
            .expect("the remote writer is still owned")
    }

    async fn cleanup(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(writer) = self.writer.as_mut() {
            let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, writer.abort()).await;
        }
        if let Some(key) = &self.delete_key {
            let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, self.operator.delete(key)).await;
        }
        self.writer = None;
        self.armed = false;
    }

    fn disarm(&mut self) {
        self.writer = None;
        self.armed = false;
    }
}

impl Drop for RemoteWriteGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(mut writer) = self.writer.take() else {
            return;
        };
        let operator = self.operator.clone();
        let delete_key = self.delete_key.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, writer.abort()).await;
            if let Some(key) = delete_key {
                let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, operator.delete(&key)).await;
            }
        });
    }
}

impl Blobs {
    /// Opens the store the configuration names.
    ///
    /// A local store keeps its objects under `blobs_dir`; callers pass the
    /// Space's blob root (`Home::blobs_dir`). An S3 store ignores the directory.
    pub fn open(blobs_dir: &Path, storage: &Storage) -> Result<Self, BlobsError> {
        match storage {
            Storage::Local => {
                let root = blobs_dir.to_path_buf();
                let scratch = root.join("tmp");
                // A scratch file belongs to a write that never finished: a
                // complete blob is published before the record names it.
                let _ = std::fs::remove_dir_all(&scratch);
                let operator = local_operator(&root)?;
                Ok(Self {
                    operator,
                    backend: Backend::Local { root, scratch },
                    #[cfg(feature = "test-support")]
                    put_pause: std::sync::Mutex::new(None),
                })
            }
            Storage::S3(storage) => Ok(Self {
                operator: s3_operator(storage)?,
                backend: Backend::Remote,
                #[cfg(feature = "test-support")]
                put_pause: std::sync::Mutex::new(None),
            }),
        }
    }

    /// Checks once that the configured store can be used.
    ///
    /// A local directory is prepared by the Space itself, so only an
    /// S3-compatible store is reached. Listing one object proves that the
    /// credentials and the bucket work; an empty prefix still answers.
    pub async fn check(&self) -> Result<(), BlobsError> {
        if matches!(self.backend, Backend::Local { .. }) {
            return Ok(());
        }

        check_operator(&self.operator).await
    }

    /// Checks a deployment store before any Space home exists.
    pub async fn check_storage(storage: &Storage) -> Result<(), BlobsError> {
        match storage {
            Storage::Local => Ok(()),
            Storage::S3(storage) => check_operator(&s3_operator(storage)?).await,
        }
    }

    /// Opens the store with credentials of its own, for tests that must not
    /// depend on the process environment.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn open_with_credentials(
        storage: &S3Storage,
        access_key: &str,
        secret_key: &str,
    ) -> Result<Self, BlobsError> {
        install_http_transport();
        let builder = s3_builder(storage)
            .access_key_id(access_key)
            .secret_access_key(secret_key);
        let operator = Operator::new(builder).map_err(BlobsError::Open)?;
        let operator = with_s3_transport(operator);

        Ok(Self {
            operator,
            backend: Backend::Remote,
            #[cfg(feature = "test-support")]
            put_pause: std::sync::Mutex::new(None),
        })
    }

    /// Opens the store with the config file and the EC2 metadata disabled, for
    /// the test of a store the Space cannot sign for. It does not promise that
    /// every credential source of the default chain is empty.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn open_without_credentials(storage: &S3Storage) -> Result<Self, BlobsError> {
        install_http_transport();
        let builder = s3_builder(storage)
            .disable_config_load()
            .disable_ec2_metadata();
        let operator = Operator::new(builder).map_err(BlobsError::Open)?;
        let operator = with_s3_transport(operator);

        Ok(Self {
            operator,
            backend: Backend::Remote,
            #[cfg(feature = "test-support")]
            put_pause: std::sync::Mutex::new(None),
        })
    }

    /// Stores the bytes and returns their lowercase hex SHA-256.
    ///
    /// Bytes that are already stored are not written again: neither backend
    /// replaces an object, and content addressing makes the existing object
    /// the same bytes by definition.
    pub async fn put(&self, bytes: Bytes) -> Result<String, BlobsError> {
        let sha256 = digest(&bytes);
        let key = key(&sha256)?;
        #[cfg(feature = "test-support")]
        self.pause_for_test().await;
        match &self.backend {
            Backend::Local { root, scratch } => local_put(root, scratch, &key, &bytes).await?,
            Backend::Remote => {
                let written = self.write_remote(&key, bytes).await;
                match written {
                    Ok(_) => {}
                    // Another writer stored these bytes first; nothing to do.
                    Err(error) if error.kind() == ErrorKind::ConditionNotMatch => {}
                    Err(error) => return Err(BlobsError::Backend(error)),
                }
            }
        }

        Ok(sha256)
    }

    /// Writes one remote object under its content key without replacing it.
    ///
    /// The operator's writer buffers into [`S3_WRITE_CHUNK`] pieces, so a large
    /// object uploads as multipart parts and each part has its own I/O deadline
    /// instead of one deadline covering the whole body. A small object still
    /// completes as one conditional `PutObject`.
    async fn write_remote(&self, key: &str, bytes: Bytes) -> Result<(), opendal::Error> {
        let writer = self
            .operator
            .writer_with(key)
            .if_not_exists(true)
            .chunk(S3_WRITE_CHUNK)
            .await?;
        let mut writer = RemoteWriteGuard::abort_only(writer, self.operator.clone());
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + S3_WRITE_CHUNK).min(bytes.len());
            if let Err(error) = writer
                .writer()
                .write(opendal::Buffer::from(bytes.slice(offset..end)))
                .await
            {
                writer.cleanup().await;
                return Err(error);
            }
            offset = end;
        }
        if let Err(error) = writer.writer().close().await {
            // A failed or conditional `412` complete leaves S3 multipart parts
            // billing until explicitly aborted; single-PUT writers no-op here.
            writer.cleanup().await;
            return Err(error);
        }
        writer.disarm();
        Ok(())
    }

    /// Copies slice bytes into the owned representation the store writes.
    pub async fn put_slice(&self, bytes: &[u8]) -> Result<String, BlobsError> {
        self.put(Bytes::copy_from_slice(bytes)).await
    }

    /// Stores a bounded stream of bytes and returns their digest and length.
    ///
    /// The stream is consumed one chunk at a time, so memory stays bounded by
    /// the incoming chunk and one remote write piece. A stream that yields
    /// more than `max_bytes` stops at once, cleans up every temporary object,
    /// and answers [`BlobsError::FileTooLarge`]. A local store publishes the
    /// finished scratch file with a hard link; a remote store streams into a
    /// staging object and conditionally copies it to the content key, so an
    /// object that already exists is reused and never replaced.
    pub async fn put_stream<S>(&self, stream: S, max_bytes: u64) -> Result<StoredBlob, BlobsError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
    {
        #[cfg(feature = "test-support")]
        self.pause_for_test().await;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_put_stream(root, scratch, stream, max_bytes).await
            }
            Backend::Remote => self.put_stream_remote(stream, max_bytes).await,
        }
    }

    /// Streams one upload through a remote staging object, then promotes it.
    ///
    /// The staging object is always removed, whether the stream fails, exceeds
    /// the bound, or finishes; a copy failure leaves the content key as it was
    /// and removes only the staging object this write created.
    async fn put_stream_remote<S>(
        &self,
        stream: S,
        max_bytes: u64,
    ) -> Result<StoredBlob, BlobsError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
    {
        let staging = format!("staging/stream-{}", Id::new());
        let writer = self
            .operator
            .writer_with(&staging)
            .chunk(S3_WRITE_CHUNK)
            .await
            .map_err(BlobsError::Backend)?;
        let mut upload = RemoteWriteGuard::new(writer, self.operator.clone(), staging.clone());
        let mut hasher = Sha256::new();
        let mut total = 0_u64;
        let mut stream = std::pin::pin!(stream);
        let mut failed = None;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    failed = Some(BlobsError::Upload(error));
                    break;
                }
            };
            let next = total.saturating_add(chunk.len() as u64);
            if next > max_bytes {
                failed = Some(BlobsError::FileTooLarge);
                break;
            }
            hasher.update(&chunk);
            if let Err(error) = upload.writer().write(opendal::Buffer::from(chunk)).await {
                failed = Some(BlobsError::Backend(error));
                break;
            }
            total = next;
        }
        if let Some(error) = failed {
            upload.cleanup().await;
            return Err(error);
        }
        if let Err(error) = upload.writer().close().await {
            upload.cleanup().await;
            return Err(BlobsError::Backend(error));
        }

        let sha256 = hex_digest(hasher.finalize());
        let key = key(&sha256)?;
        let promoted = self.promote_staging(&staging, &key).await;
        // The staging object has served its purpose whether or not the copy
        // succeeded; a leftover object is only a cleanup delay, not data loss.
        upload.cleanup().await;

        promoted?;
        Ok(StoredBlob {
            sha256,
            size: total,
        })
    }

    /// Promotes one complete staging object to its content key without
    /// replacing an object that already exists.
    async fn promote_staging(&self, staging: &str, key: &str) -> Result<(), BlobsError> {
        match self
            .operator
            .copy_with(staging, key)
            .if_not_exists(true)
            .await
        {
            Ok(_) => Ok(()),
            // Another writer stored these bytes first; the existing object is
            // the same content by definition.
            Err(error) if error.kind() == ErrorKind::ConditionNotMatch => Ok(()),
            // A compatible store may reject a conditional CopyObject. Falling
            // back to a conditional streamed write keeps the no-replace
            // invariant and the bounded memory of the upload.
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::Unsupported | ErrorKind::ConfigInvalid
                ) =>
            {
                self.copy_staging_streamed(staging, key).await
            }
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Copies a staging object to its content key through a conditional
    /// streamed write, for stores that cannot perform a conditional copy.
    async fn copy_staging_streamed(&self, staging: &str, key: &str) -> Result<(), BlobsError> {
        let metadata = self
            .operator
            .stat(staging)
            .await
            .map_err(BlobsError::Backend)?;
        let length = metadata.content_length();
        let writer = self
            .operator
            .writer_with(key)
            .if_not_exists(true)
            .chunk(S3_WRITE_CHUNK)
            .await
            .map_err(BlobsError::Backend)?;
        let mut writer = RemoteWriteGuard::abort_only(writer, self.operator.clone());
        if length > 0 {
            let mut stream = match self
                .operator
                .reader_with(staging)
                .content_length_hint(length)
                .await
            {
                Ok(reader) => match reader.into_bytes_stream(0..length).await {
                    Ok(stream) => stream,
                    Err(error) => {
                        writer.cleanup().await;
                        return Err(BlobsError::Backend(error));
                    }
                },
                Err(error) => {
                    writer.cleanup().await;
                    return Err(BlobsError::Backend(error));
                }
            };
            while let Some(chunk) = stream.next().await {
                let chunk = match chunk {
                    Ok(chunk) => chunk,
                    Err(error) => {
                        writer.cleanup().await;
                        return Err(BlobsError::RemoteRead(error));
                    }
                };
                if let Err(error) = writer.writer().write(opendal::Buffer::from(chunk)).await {
                    writer.cleanup().await;
                    return Err(BlobsError::Backend(error));
                }
            }
        }
        match writer.writer().close().await {
            Ok(_) => {
                writer.disarm();
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::ConditionNotMatch => {
                writer.cleanup().await;
                Ok(())
            }
            Err(error) => {
                writer.cleanup().await;
                Err(BlobsError::Backend(error))
            }
        }
    }

    /// Pauses the next write for a concurrency test; returns `(reached, release)`.
    #[cfg(feature = "test-support")]
    pub fn pause_next_put_for_test(
        &self,
    ) -> (
        std::sync::Arc<tokio::sync::Notify>,
        std::sync::Arc<tokio::sync::Notify>,
    ) {
        let pause = (
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        );
        let mut slot = self.put_pause.lock().expect("put pause lock");
        assert!(
            slot.replace(pause.clone()).is_none(),
            "the previous put pause was not consumed"
        );
        pause
    }

    #[cfg(feature = "test-support")]
    async fn pause_for_test(&self) {
        let pause = self.put_pause.lock().expect("put pause lock").take();
        if let Some((reached, release)) = pause {
            reached.notify_one();
            release.notified().await;
        }
    }

    /// Stores one installed Plugin archive under its package digest.
    ///
    /// A Package digest names its file map, not the archive bytes, so this is a
    /// named object rather than a content-addressed File. The key is
    /// `plugins/<digest>.tar.gz` on both backends. An existing object is never
    /// replaced: an identical archive is reused, and different bytes under the
    /// same package digest are a conflict.
    pub async fn put_plugin_archive(&self, digest: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        check_plugin_archive_size(bytes.len() as u64)?;
        let key = plugin_key(digest)?;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_put(root, scratch, &key, bytes).await?;
                let stored = self.read_local_plugin_archive(&root.join(&key)).await?;
                if stored != bytes {
                    return Err(BlobsError::ObjectConflict);
                }
            }
            Backend::Remote => {
                let written = self.write_remote(&key, Bytes::copy_from_slice(bytes)).await;
                match written {
                    Ok(_) => {}
                    // Another writer stored this package first. Identical
                    // archives are idempotent; different bytes are not.
                    Err(error) if error.kind() == ErrorKind::ConditionNotMatch => {
                        let stored = self.read_remote_plugin_archive(&key).await?;
                        if stored != bytes {
                            return Err(BlobsError::ObjectConflict);
                        }
                    }
                    Err(error) => return Err(BlobsError::Backend(error)),
                }
            }
        }

        Ok(())
    }

    /// Stores one public Page snapshot under the hash of its publish token.
    ///
    /// The object is `public-pages/<token_hash>.html`: a named object, not
    /// content-addressed, so publishing the Page again replaces the previous
    /// snapshot in one step and a reader never sees a partial write. A local
    /// store writes a scratch file and renames it into place; a remote store
    /// writes the object. The hash must be a lowercase hex SHA-256 and the
    /// bytes at most [`MAX_PUBLIC_PAGE_BYTES`]; both are checked before the
    /// store is touched.
    pub async fn put_public_page(&self, token_hash: &str, bytes: Bytes) -> Result<(), BlobsError> {
        if bytes.len() > MAX_PUBLIC_PAGE_BYTES {
            return Err(BlobsError::PublicPageTooLarge);
        }
        let key = public_page_key(token_hash)?;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_replace(root, scratch, "public-page", &key, &bytes).await
            }
            Backend::Remote => self
                .operator
                .write(&key, bytes)
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    /// Reads one public Page snapshot, answering `Ok(None)` when it is absent.
    pub async fn get_public_page(&self, token_hash: &str) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = public_page_key(token_hash)?;
        match self.operator.read(&key).await {
            Ok(buffer) => Ok(Some(buffer.to_vec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes one public Page snapshot. An already absent object is the
    /// requested state.
    pub async fn delete_public_page(&self, token_hash: &str) -> Result<(), BlobsError> {
        let key = public_page_key(token_hash)?;
        match self.operator.delete(&key).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Removes every public Page snapshot under `public-pages/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_public_pages(&self) -> Result<(), BlobsError> {
        let entries = self
            .operator
            .list_with(PUBLIC_PAGES_PREFIX)
            .recursive(true)
            .await
            .map_err(BlobsError::Backend)?;
        for entry in entries {
            if !entry.metadata().is_file() {
                continue;
            }
            let key = entry.path().trim_start_matches('/').to_owned();
            self.operator
                .delete(&key)
                .await
                .map_err(BlobsError::Backend)?;
        }

        Ok(())
    }

    /// Stores one public Bot template snapshot under the hash of its publish
    /// token.
    ///
    /// The object is `public-templates/<token_hash>.json`: a named object,
    /// not content-addressed, so updating the published template replaces the
    /// previous snapshot in one step and a reader never sees a partial write.
    /// A local store writes a scratch file and renames it into place; a remote
    /// store writes the object. The hash must be a lowercase hex SHA-256 and
    /// the bytes at most [`MAX_PUBLIC_TEMPLATE_BYTES`]; both are checked before
    /// the store is touched.
    pub async fn put_public_template(
        &self,
        token_hash: &str,
        bytes: &[u8],
    ) -> Result<(), BlobsError> {
        if bytes.len() > MAX_PUBLIC_TEMPLATE_BYTES {
            return Err(BlobsError::PublicTemplateTooLarge);
        }
        let key = public_template_key(token_hash)?;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_replace(root, scratch, "public-template", &key, bytes).await
            }
            Backend::Remote => self
                .operator
                .write(&key, Bytes::copy_from_slice(bytes))
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    /// Reads one public Bot template snapshot, answering `Ok(None)` when it is
    /// absent.
    pub async fn get_public_template(
        &self,
        token_hash: &str,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = public_template_key(token_hash)?;
        match self.operator.read(&key).await {
            Ok(buffer) => Ok(Some(buffer.to_vec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes one public Bot template snapshot. An already absent object is
    /// the requested state.
    pub async fn delete_public_template(&self, token_hash: &str) -> Result<(), BlobsError> {
        let key = public_template_key(token_hash)?;
        match self.operator.delete(&key).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Removes every public Bot template snapshot under `public-templates/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_public_templates(&self) -> Result<(), BlobsError> {
        let entries = self
            .operator
            .list_with(PUBLIC_TEMPLATES_PREFIX)
            .recursive(true)
            .await
            .map_err(BlobsError::Backend)?;
        for entry in entries {
            if !entry.metadata().is_file() {
                continue;
            }
            let key = entry.path().trim_start_matches('/').to_owned();
            self.operator
                .delete(&key)
                .await
                .map_err(BlobsError::Backend)?;
        }

        Ok(())
    }

    /// Stores one Bot template file under the digest of its bytes.
    ///
    /// The object is `bot-templates/<digest>.json`: content-addressed by the
    /// file's SHA-256, so one digest always names the same bytes. The digest
    /// must be 64 lowercase hex matching `sha256(bytes)` and the bytes at most
    /// [`MAX_BOT_TEMPLATE_BYTES`]; both are checked before the store is
    /// touched. Like a public Page snapshot, a local write renames a complete
    /// scratch file into place and a remote write stores the object directly.
    pub async fn put_bot_template(&self, digest: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        let key = bot_template_key(digest)?;
        if bytes.len() > MAX_BOT_TEMPLATE_BYTES {
            return Err(BlobsError::BotTemplateTooLarge);
        }
        if neha::blob::digest(bytes) != digest {
            return Err(BlobsError::BotTemplateDigestMismatch);
        }
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_replace(root, scratch, "bot-template", &key, bytes).await
            }
            Backend::Remote => self
                .operator
                .write(&key, Bytes::copy_from_slice(bytes))
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    /// Reads one Bot template file, answering `Ok(None)` when it is absent.
    pub async fn get_bot_template(&self, digest: &str) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = bot_template_key(digest)?;
        match self.operator.read(&key).await {
            Ok(buffer) => Ok(Some(buffer.to_vec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes one Bot template file. An already absent object is the
    /// requested state.
    pub async fn delete_bot_template(&self, digest: &str) -> Result<(), BlobsError> {
        let key = bot_template_key(digest)?;
        match self.operator.delete(&key).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Removes every Bot template file under `bot-templates/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_bot_templates(&self) -> Result<(), BlobsError> {
        let entries = self
            .operator
            .list_with(BOT_TEMPLATES_PREFIX)
            .recursive(true)
            .await
            .map_err(BlobsError::Backend)?;
        for entry in entries {
            if !entry.metadata().is_file() {
                continue;
            }
            let key = entry.path().trim_start_matches('/').to_owned();
            self.operator
                .delete(&key)
                .await
                .map_err(BlobsError::Backend)?;
        }

        Ok(())
    }

    /// Signs one Workspace archive `PUT` for a short-lived transfer Job.
    pub async fn presign_workspace_archive_write(
        &self,
        key: &str,
        expire: Duration,
    ) -> Result<PresignedTransfer, BlobsError> {
        self.presign_workspace_archive(key, expire, true).await
    }

    /// Signs one Workspace archive `GET` for a short-lived transfer Job.
    pub async fn presign_workspace_archive_read(
        &self,
        key: &str,
        expire: Duration,
    ) -> Result<PresignedTransfer, BlobsError> {
        self.presign_workspace_archive(key, expire, false).await
    }

    async fn presign_workspace_archive(
        &self,
        key: &str,
        expire: Duration,
        write: bool,
    ) -> Result<PresignedTransfer, BlobsError> {
        if matches!(self.backend, Backend::Local { .. }) {
            return Err(BlobsError::PresignUnsupported);
        }
        let signed = if write {
            self.operator.presign_write(key, expire).await
        } else {
            self.operator.presign_read(key, expire).await
        }
        .map_err(BlobsError::Backend)?;

        Ok(signed.into())
    }

    /// Returns the stored length of one Workspace archive object.
    ///
    /// A missing object is [`BlobsError::ArchiveMissing`], distinct from a
    /// store outage, so archive verification fails closed without retrying the
    /// PVC deletion.
    pub async fn workspace_archive_head(&self, key: &str) -> Result<u64, BlobsError> {
        match self.operator.stat(key).await {
            Ok(metadata) => Ok(metadata.content_length()),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(BlobsError::ArchiveMissing),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes one Workspace archive object. An already absent object is the
    /// requested state.
    pub async fn delete_workspace_archive(&self, key: &str) -> Result<(), BlobsError> {
        match self.operator.delete(key).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Lists every Workspace archive object under the Space's store root with
    /// its store-reported last-modified time in Unix microseconds.
    ///
    /// Only complete file entries under `workspaces/` with a canonical archive
    /// key are returned. `last_modified_micros` is `None` when the store did
    /// not report a parseable time; callers must fail closed on it.
    pub async fn list_workspace_archive_objects(
        &self,
    ) -> Result<Vec<ListedArchiveObject>, BlobsError> {
        let entries = self
            .operator
            .list_with("workspaces/")
            .recursive(true)
            .await
            .map_err(BlobsError::Backend)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.metadata().is_file())
            .filter_map(|entry| {
                let key = entry.path().trim_start_matches('/').to_owned();
                worker_archive_key_generation(&key)?;
                let last_modified_micros = entry.metadata().last_modified().map(|timestamp| {
                    let timestamp = timestamp.into_inner();
                    timestamp
                        .as_second()
                        .saturating_mul(1_000_000)
                        .saturating_add(i64::from(timestamp.subsec_nanosecond() / 1_000))
                });
                Some(ListedArchiveObject {
                    key,
                    last_modified_micros,
                })
            })
            .collect())
    }

    /// Reads one installed Plugin archive under its package digest.
    pub async fn get_plugin_archive(&self, digest: &str) -> Result<Vec<u8>, BlobsError> {
        let key = plugin_key(digest)?;
        match &self.backend {
            Backend::Local { root, .. } => self.read_local_plugin_archive(&root.join(&key)).await,
            Backend::Remote => self.read_remote_plugin_archive(&key).await,
        }
    }

    async fn read_local_plugin_archive(&self, path: &Path) -> Result<Vec<u8>, BlobsError> {
        let mut file = tokio::fs::File::open(path).await?;
        let metadata = file.metadata().await?;
        check_plugin_archive_size(metadata.len())?;
        let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
        (&mut file)
            .take(MAX_PLUGIN_ARCHIVE_BYTES.saturating_add(1))
            .read_to_end(&mut bytes)
            .await?;
        check_plugin_archive_size(bytes.len() as u64)?;

        Ok(bytes)
    }

    async fn read_remote_plugin_archive(&self, key: &str) -> Result<Vec<u8>, BlobsError> {
        self.read_remote_plugin_archive_with_limit(key, MAX_PLUGIN_ARCHIVE_BYTES)
            .await
    }

    /// Reads one remote archive without letting the client buffer past the
    /// advertised length or the configured archive limit.
    async fn read_remote_plugin_archive_with_limit(
        &self,
        key: &str,
        limit: u64,
    ) -> Result<Vec<u8>, BlobsError> {
        let metadata = self.operator.stat(key).await.map_err(BlobsError::Backend)?;
        let length = metadata.content_length();
        if length > limit {
            return Err(BlobsError::PluginArchiveTooLarge);
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut stream = self
            .operator
            .reader_with(key)
            .content_length_hint(length)
            .await
            .map_err(BlobsError::Backend)?
            .into_bytes_stream(0..length)
            .await
            .map_err(BlobsError::Backend)?;
        let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
        let mut total = 0_u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(classify_plugin_archive_read_error)?;
            let next = total.saturating_add(chunk.len() as u64);
            // Check before copying: a compatible endpoint may ignore Range and
            // answer 200 with a body larger than HEAD advertised.
            if next > limit || next > length {
                return Err(BlobsError::PluginArchiveTooLarge);
            }
            bytes.extend_from_slice(&chunk);
            total = next;
        }
        if total != length {
            return Err(BlobsError::PluginArchiveIncomplete);
        }

        Ok(bytes)
    }

    /// Reads the bytes stored under one digest of the record.
    pub async fn get(&self, sha256: &str) -> Result<Vec<u8>, BlobsError> {
        self.operator
            .read(&key(sha256)?)
            .await
            .map(|buffer| buffer.to_vec())
            .map_err(BlobsError::Backend)
    }

    /// Opens one File's bytes for a streaming response.
    pub async fn get_stream(&self, sha256: &str) -> Result<BlobStream, BlobsError> {
        let key = key(sha256)?;
        let metadata = self
            .operator
            .stat(&key)
            .await
            .map_err(BlobsError::Backend)?;
        let length = metadata.content_length();
        if length == 0 {
            return Ok(BlobStream::Empty);
        }
        let mut stream = self
            .operator
            .reader_with(&key)
            .content_length_hint(length)
            .await
            .map_err(BlobsError::Backend)?
            .into_bytes_stream(0..length)
            .await
            .map_err(BlobsError::Backend)?;
        // The stream is lazy: open the GET before the handler commits its
        // response headers, so an S3 object missing or unavailable at GET still
        // maps to the same API error as a buffered read. A backend that opens
        // lazily relies on the stat above for the same guarantee.
        if let Err(error) = stream.metadata().await {
            // Some backends open the GET successfully without exposing read
            // metadata. The stat above already supplied the length; Unsupported
            // says only that metadata is absent, not that the open failed.
            if error.kind() != ErrorKind::Unsupported {
                return Err(BlobsError::Backend(error));
            }
        }

        Ok(BlobStream::Read { length, stream })
    }

    /// Returns the stored length of one blob without reading its bytes.
    pub async fn size(&self, sha256: &str) -> Result<u64, BlobsError> {
        let key = key(sha256)?;
        let metadata = self
            .operator
            .stat(&key)
            .await
            .map_err(BlobsError::Backend)?;

        Ok(metadata.content_length())
    }

    /// Opens an exact byte range of one File's bytes for a streaming response.
    ///
    /// `range` is half-open (`start..end`). The digest must be a SHA-256 and
    /// the range must lie within the object's stored length; anything else is
    /// [`BlobsError::RangeNotSatisfiable`], which carries the total length so
    /// a caller can answer `416` with `Content-Range: bytes */total`. The
    /// returned stream has already opened its GET, so a backend failure maps
    /// to the same API error before response headers are sent.
    pub async fn get_range_stream(
        &self,
        sha256: &str,
        range: std::ops::Range<u64>,
    ) -> Result<BlobRange, BlobsError> {
        let key = key(sha256)?;
        let metadata = self
            .operator
            .stat(&key)
            .await
            .map_err(BlobsError::Backend)?;
        let total = metadata.content_length();
        if range.start >= range.end || range.start >= total || range.end > total {
            return Err(BlobsError::RangeNotSatisfiable { total });
        }
        let start = range.start;
        let length = range.end - range.start;
        let mut stream = self
            .operator
            .reader_with(&key)
            .content_length_hint(total)
            .await
            .map_err(BlobsError::Backend)?
            .into_bytes_stream(range)
            .await
            .map_err(BlobsError::Backend)?;
        if let Err(error) = stream.metadata().await
            && error.kind() != ErrorKind::Unsupported
        {
            return Err(BlobsError::Backend(error));
        }

        Ok(BlobRange {
            total,
            start,
            length,
            stream,
        })
    }

    /// Stores one rebuildable derived object under `derived/<kind>/<name>`.
    ///
    /// Derived objects are caches, so a write replaces the previous bytes. A
    /// local store writes a scratch file and renames it into place; a remote
    /// store writes the object. `name` is validated by `derived_key`, so a
    /// caller can only address one file directly under the kind's prefix.
    pub async fn put_derived(
        &self,
        kind: DerivedKind,
        name: &str,
        bytes: Bytes,
    ) -> Result<(), BlobsError> {
        let key = derived_key(kind, name)?;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local_replace(root, scratch, "derived", &key, &bytes).await
            }
            Backend::Remote => self
                .operator
                .write(&key, bytes)
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    /// Stores one derived object only when no writer has stored it yet.
    ///
    /// Page previews use this first-writer-wins cache: a requester's bytes can
    /// never replace a preview another request already persisted. Other derived
    /// caches keep [`Self::put_derived`]'s overwrite behavior.
    pub async fn put_derived_if_absent(
        &self,
        kind: DerivedKind,
        name: &str,
        bytes: Bytes,
    ) -> Result<(), BlobsError> {
        let key = derived_key(kind, name)?;
        match &self.backend {
            Backend::Local { root, scratch } => local_put(root, scratch, &key, &bytes).await,
            Backend::Remote => match self.write_remote(&key, bytes).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::ConditionNotMatch => Ok(()),
                Err(error) => Err(BlobsError::Backend(error)),
            },
        }
    }

    /// Reads one derived object, answering `Ok(None)` when it is absent.
    ///
    /// A store outage is an error, not a cache miss, so a caller can tell
    /// "render it again" from "the store is unavailable".
    pub async fn get_derived(
        &self,
        kind: DerivedKind,
        name: &str,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = derived_key(kind, name)?;
        match self.operator.read(&key).await {
            Ok(buffer) => Ok(Some(buffer.to_vec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Returns whether one derived object exists, without reading its bytes.
    pub async fn derived_exists(&self, kind: DerivedKind, name: &str) -> Result<bool, BlobsError> {
        let key = derived_key(kind, name)?;
        match self.operator.stat(&key).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Stores bytes under a digest they need not hash to.
    ///
    /// A test uses this to stand in for a Blob store that answered with the
    /// wrong bytes under a recorded digest. Production writes always name the
    /// bytes by their own digest.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn put_unchecked(&self, sha256: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        let key = key(sha256)?;
        match &self.backend {
            Backend::Local { root, scratch } => local_put(root, scratch, &key, bytes).await,
            Backend::Remote => self
                .operator
                .write(&key, bytes.to_vec())
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }
}

/// Removes every object that belongs to one Space.
///
/// The deployment store is always scoped through `for_space` here, so an
/// empty base prefix still removes only `spaces/<space_id>/`. Deleting an
/// absent prefix is already the requested state.
pub async fn purge_s3_space(base: &S3Storage, space_id: Id) -> Result<(), BlobsError> {
    let scoped = base.for_space(space_id);
    let operator = s3_operator(&scoped)?;
    operator
        .delete_with("")
        .recursive(true)
        .await
        .map(|_| ())
        .map_err(BlobsError::Backend)
}

/// One opened File body, with its length known before response headers are sent.
// The stream is moved straight into the response body; boxing it would add an
// allocation to every download only to shrink this short-lived enum.
#[allow(clippy::large_enum_variant)]
pub enum BlobStream {
    /// A stored object with no bytes.
    Empty,
    /// A body whose GET has already opened.
    Read {
        /// The object's byte length.
        length: u64,
        /// The opened body.
        stream: FuturesBytesStream,
    },
}

/// The digest and length of one streamed File upload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredBlob {
    /// The lowercase hex SHA-256 of the stored bytes.
    pub sha256: String,
    /// How many bytes were stored.
    pub size: u64,
}

/// One opened byte range of a stored blob.
pub struct BlobRange {
    /// The whole object's byte length, for `Content-Range`.
    pub total: u64,
    /// The first byte offset of this range.
    pub start: u64,
    /// The number of bytes in this range.
    pub length: u64,
    /// The opened body, already requested from the store.
    pub stream: FuturesBytesStream,
}

/// One rebuildable derived object kind under `derived/`.
///
/// Derived objects are caches, not Record data: their bytes can always be
/// rebuilt from the authoritative File or Page. `put_derived` replaces an older
/// object, `put_derived_if_absent` keeps the first writer, and `get_derived`
/// reports an absent cache as `Ok(None)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DerivedKind {
    /// The normalized image a vision model reads.
    Vision,
    /// A rendered first-page preview image.
    PagePreview,
}

impl DerivedKind {
    /// Returns the object sub-prefix one kind is stored under.
    fn prefix(self) -> &'static str {
        match self {
            Self::Vision => "derived/vision/",
            Self::PagePreview => "derived/page-preview/",
        }
    }
}

/// Lists one object to prove that an S3 store accepts its credentials.
async fn check_operator(operator: &Operator) -> Result<(), BlobsError> {
    operator
        .list_with("")
        .limit(1)
        .await
        .map(|_| ())
        .map_err(BlobsError::Backend)
}

/// Opens the local directory that holds the bytes.
fn local_operator(root: &Path) -> Result<Operator, BlobsError> {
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
async fn local_put(root: &Path, scratch: &Path, key: &str, bytes: &[u8]) -> Result<(), BlobsError> {
    tokio::fs::create_dir_all(scratch).await?;
    let mut temp = LocalTempFile::create(scratch.join(neha::id::Id::new().to_string()))?;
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
async fn local_put_stream<S>(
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
async fn local_replace(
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

/// Formats a SHA-256 digest as lowercase hex.
fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Returns where one derived object lives, refusing every other name shape.
///
/// A name is one path segment under the kind's prefix: non-empty, at most
/// [`MAX_DERIVED_NAME_BYTES`] bytes, and only ASCII letters, digits, `.`, `-`,
/// and `_`. A slash or `..` could escape the prefix, so both are refused.
fn derived_key(kind: DerivedKind, name: &str) -> Result<String, BlobsError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_DERIVED_NAME_BYTES
        && name != "."
        && !name.contains("..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'));
    if !valid {
        return Err(BlobsError::InvalidDerivedName);
    }

    Ok(format!("{}{name}", kind.prefix()))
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

/// Installs opendal's process-wide HTTP transport.
///
/// opendal is built without default features, so its reqwest transport must be
/// installed before the first S3 request; the first caller wins and the rest
/// do nothing.
fn install_http_transport() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(opendal::install_default);
}

/// How long one S3 operation may take before it fails as unavailable.
///
/// The same bound applies to control operations (`stat`, `delete`, presign)
/// and to the I/O operations behind reads, writes, and listings, so a network
/// black hole cannot hold a lifecycle lock or a Space startup forever.
const S3_TIMEOUT: Duration = Duration::from_secs(30);

/// Test-only credentials keyed by exact S3 endpoint, so a fake store opened
/// by one unit test never changes the credentials a real S3 test uses for its
/// own (different) endpoint.
#[cfg(any(test, feature = "test-support"))]
static TEST_S3_CREDENTIALS: std::sync::Mutex<
    Option<std::collections::HashMap<String, (String, String)>>,
> = std::sync::Mutex::new(None);

/// Installs credentials for the fake S3 at one exact endpoint.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn set_test_s3_credentials_for_endpoint(endpoint: &str, access_key: &str, secret_key: &str) {
    let mut guard = TEST_S3_CREDENTIALS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(
            endpoint.trim_end_matches('/').to_owned(),
            (access_key.to_owned(), secret_key.to_owned()),
        );
}

/// Test-only timeouts keyed by exact S3 endpoint, so one timeout test can
/// shorten the wait for its fake store without changing real S3 tests.
#[cfg(any(test, feature = "test-support"))]
static TEST_S3_TIMEOUTS: std::sync::Mutex<Option<std::collections::HashMap<String, Duration>>> =
    std::sync::Mutex::new(None);

/// Sets the request timeout for the fake S3 at one exact endpoint, for tests.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn set_test_s3_timeout_for_endpoint(endpoint: &str, timeout: Duration) {
    let mut guard = TEST_S3_TIMEOUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(endpoint.trim_end_matches('/').to_owned(), timeout);
}

/// Clears test-only credentials and timeout overrides for one exact endpoint.
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub fn clear_test_s3_overrides_for_endpoint(endpoint: &str) {
    let key = endpoint.trim_end_matches('/');
    if let Some(map) = TEST_S3_CREDENTIALS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        map.remove(key);
    }
    if let Some(map) = TEST_S3_TIMEOUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        map.remove(key);
    }
}

#[cfg(test)]
pub(crate) fn has_test_s3_overrides_for_endpoint(endpoint: &str) -> bool {
    let key = endpoint.trim_end_matches('/');
    let has_creds = TEST_S3_CREDENTIALS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|map| map.contains_key(key));
    let has_timeout = TEST_S3_TIMEOUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|map| map.contains_key(key));
    has_creds || has_timeout
}

/// Returns how long operations on one S3 store may take.
fn s3_timeout(storage: &S3Storage) -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(timeout) = TEST_S3_TIMEOUTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|map| map.get(storage.endpoint.trim_end_matches('/')))
    {
        return *timeout;
    }
    #[cfg(not(any(test, feature = "test-support")))]
    let _ = storage;
    S3_TIMEOUT
}

/// Opens the S3-compatible bucket and prefix that hold the bytes.
fn s3_operator(storage: &S3Storage) -> Result<Operator, BlobsError> {
    install_http_transport();

    #[cfg(any(test, feature = "test-support"))]
    let builder = {
        let mut builder = s3_builder(storage);
        let credentials = TEST_S3_CREDENTIALS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|map| map.get(storage.endpoint.trim_end_matches('/')))
            .cloned();
        if let Some((access_key, secret_key)) = credentials {
            builder = builder
                .access_key_id(&access_key)
                .secret_access_key(&secret_key);
        }
        builder
    };
    #[cfg(not(any(test, feature = "test-support")))]
    let builder = s3_builder(storage);
    let timeout = s3_timeout(storage);
    let operator = Operator::new(builder).map_err(BlobsError::Open)?;
    Ok(with_s3_transport(operator).layer(
        TimeoutLayer::new()
            .with_timeout(timeout)
            .with_io_timeout(timeout),
    ))
}

/// Gives one S3 operator a transport whose connection setup is bounded.
///
/// opendal's default process-wide transport uses a stock `reqwest::Client`
/// with no connect timeout, so a black-holed endpoint can hang connection
/// setup longer than the operation timeout layer. The per-operator transport
/// keeps each operator independent of whatever installed the process default.
fn with_s3_transport(operator: Operator) -> Operator {
    let client = reqwest::Client::builder()
        .connect_timeout(S3_CONNECT_TIMEOUT)
        .build()
        .expect("an S3 HTTP client");
    let transport = HttpTransporter::new(ReqwestTransport::new(client));
    let context = operator.base_context().with_http_transport(transport);
    // opendal 0.60 with `default-features = false` omits `auto-simulate`; S3
    // relies on SimulateLayer for recursive prefix purges (`purge_s3_space`).
    operator
        .with_context(context)
        .layer(SimulateLayer::default())
}

/// Builds the S3 client for the configured bucket, prefix, and options.
fn s3_builder(storage: &S3Storage) -> S3 {
    let mut builder = S3::default()
        .endpoint(&storage.endpoint)
        .bucket(&storage.bucket)
        .region(&storage.region)
        .root(&storage.prefix);
    if let Some(profile) = &storage.profile {
        builder = builder.profile(profile);
    }
    if storage.virtual_host {
        builder = builder.enable_virtual_host_style();
    }
    if let Some(key_id) = &storage.sse_kms_key_id {
        builder = builder.server_side_encryption_with_customer_managed_kms_key(key_id);
    }

    builder
}

/// Returns where a digest's bytes live: two hex digits, then the digest.
fn key(sha256: &str) -> Result<String, BlobsError> {
    if !is_sha256(sha256) {
        return Err(BlobsError::MalformedDigest(sha256.to_owned()));
    }

    Ok(format!("{}/{}", &sha256[..2], sha256))
}

/// Returns where one public Page snapshot lives under its publish-token hash.
fn public_page_key(token_hash: &str) -> Result<String, BlobsError> {
    if !is_sha256(token_hash) {
        return Err(BlobsError::MalformedDigest(token_hash.to_owned()));
    }

    Ok(format!("{PUBLIC_PAGES_PREFIX}{token_hash}.html"))
}

/// Returns where one public Bot template snapshot lives under its
/// publish-token hash.
fn public_template_key(token_hash: &str) -> Result<String, BlobsError> {
    if !is_sha256(token_hash) {
        return Err(BlobsError::MalformedDigest(token_hash.to_owned()));
    }

    Ok(format!("{PUBLIC_TEMPLATES_PREFIX}{token_hash}.json"))
}

/// Returns where one Bot template file lives under its SHA-256 digest.
fn bot_template_key(digest: &str) -> Result<String, BlobsError> {
    if !is_sha256(digest) {
        return Err(BlobsError::MalformedDigest(digest.to_owned()));
    }

    Ok(format!("{BOT_TEMPLATES_PREFIX}{digest}.json"))
}

/// Returns where an installed Plugin archive lives.
fn plugin_key(digest: &str) -> Result<String, BlobsError> {
    if !is_sha256(digest) {
        return Err(BlobsError::MalformedDigest(digest.to_owned()));
    }

    Ok(format!("plugins/{digest}.tar.gz"))
}

/// Maps opendal's bounded-stream length-mismatch errors back to the archive
/// contract errors before falling back to [`BlobsError::RemoteRead`].
fn classify_plugin_archive_read_error(error: std::io::Error) -> BlobsError {
    if let Some(opendal_error) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<opendal::Error>())
        && opendal_error.kind() == ErrorKind::Unexpected
    {
        match opendal_error.message() {
            "reader got too much data" => return BlobsError::PluginArchiveTooLarge,
            "reader got too little data" => return BlobsError::PluginArchiveIncomplete,
            _ => {}
        }
    }
    BlobsError::RemoteRead(error)
}

/// Rejects one compressed archive before it is written or read whole.
fn check_plugin_archive_size(bytes: u64) -> Result<(), BlobsError> {
    if bytes > MAX_PLUGIN_ARCHIVE_BYTES {
        return Err(BlobsError::PluginArchiveTooLarge);
    }

    Ok(())
}

/// The store cannot be used.
#[derive(Debug, Error)]
pub enum BlobsError {
    /// The store cannot be opened.
    #[error("the blob store cannot be opened: {0}")]
    Open(#[source] opendal::Error),
    /// A read or write failed.
    #[error("the blob store failed: {0}")]
    Backend(#[source] opendal::Error),
    /// A local blob could not be written.
    #[error("the blob store failed: {0}")]
    Local(#[from] std::io::Error),
    /// The incoming upload stream failed.
    #[error("the File upload failed: {0}")]
    Upload(#[source] std::io::Error),
    /// A remote archive stream failed.
    #[error("the blob store failed: {0}")]
    RemoteRead(#[source] std::io::Error),
    /// A digest of the record is not a SHA-256.
    #[error("a File's digest is not a SHA-256: {0}")]
    MalformedDigest(String),
    /// Different bytes already exist under one installed Package digest.
    #[error("the installed package archive does not match its digest")]
    ObjectConflict,
    /// A compressed Plugin archive exceeds the bounded read limit.
    #[error("the installed package archive is too large")]
    PluginArchiveTooLarge,
    /// A streamed File upload exceeds the caller's size limit.
    #[error("the File is larger than the allowed limit")]
    FileTooLarge,
    /// A public Page snapshot exceeds its fixed size limit.
    #[error("the public Page snapshot is larger than the allowed limit")]
    PublicPageTooLarge,
    /// A public Bot template snapshot exceeds its fixed size limit.
    #[error("the public Bot template snapshot is larger than the allowed limit")]
    PublicTemplateTooLarge,
    /// A Bot template file exceeds its fixed size limit.
    #[error("the Bot template is larger than the allowed limit")]
    BotTemplateTooLarge,
    /// A Bot template file's bytes do not hash to its digest.
    #[error("the Bot template does not match its digest")]
    BotTemplateDigestMismatch,
    /// A remote archive ended before its advertised length.
    #[error("the installed package archive is incomplete")]
    PluginArchiveIncomplete,
    /// The deployment's File store cannot sign single-object requests.
    #[error("the blob store cannot sign presigned requests")]
    PresignUnsupported,
    /// A recorded Workspace archive object is absent from the store.
    #[error("the Workspace archive object is missing")]
    ArchiveMissing,
    /// A requested byte range is empty or outside the stored object.
    #[error("the requested byte range is not satisfiable")]
    RangeNotSatisfiable {
        /// The object's full byte length.
        total: u64,
    },
    /// A derived object name could escape its kind's prefix.
    #[error("the derived object name is not allowed")]
    InvalidDerivedName,
}

impl BlobsError {
    /// Names the stage that failed, for logs; the display text can carry a
    /// remote response body and must not.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Open(_) => "open",
            Self::Backend(_) => "backend",
            Self::Local(_) => "local",
            Self::Upload(_) => "upload",
            Self::RemoteRead(_) => "read",
            Self::MalformedDigest(_) => "digest",
            Self::ObjectConflict => "conflict",
            Self::PluginArchiveTooLarge => "too_large",
            Self::FileTooLarge => "too_large",
            Self::PublicPageTooLarge => "too_large",
            Self::PublicTemplateTooLarge => "too_large",
            Self::BotTemplateTooLarge => "too_large",
            Self::BotTemplateDigestMismatch => "digest_mismatch",
            Self::PluginArchiveIncomplete => "incomplete",
            Self::PresignUnsupported => "presign_unsupported",
            Self::ArchiveMissing => "archive_missing",
            Self::RangeNotSatisfiable { .. } => "range",
            Self::InvalidDerivedName => "derived_name",
        }
    }

    /// Returns whether the dependency may recover: a temporary network or
    /// service failure or a rate limit answers `503 Unavailable`, while a
    /// configuration error or bytes missing under a recorded digest answers
    /// `500 Internal Server Error`.
    pub fn is_unavailable(&self) -> bool {
        let error = match self {
            Self::Open(error) | Self::Backend(error) => error,
            Self::Local(_)
            | Self::Upload(_)
            | Self::MalformedDigest(_)
            | Self::ObjectConflict
            | Self::PluginArchiveTooLarge
            | Self::FileTooLarge
            | Self::PublicPageTooLarge
            | Self::PublicTemplateTooLarge
            | Self::BotTemplateTooLarge
            | Self::BotTemplateDigestMismatch
            | Self::PluginArchiveIncomplete
            | Self::PresignUnsupported
            | Self::ArchiveMissing
            | Self::RangeNotSatisfiable { .. }
            | Self::InvalidDerivedName => return false,
            Self::RemoteRead(error) => {
                return error.get_ref().is_some_and(|source| {
                    source
                        .downcast_ref::<opendal::Error>()
                        .is_some_and(|error| error.is_temporary())
                });
            }
        };

        error.is_temporary() || matches!(error.kind(), ErrorKind::RateLimited)
    }

    /// Returns whether the store has no object under the requested key.
    pub fn is_missing(&self) -> bool {
        match self {
            Self::Backend(error) => error.kind() == ErrorKind::NotFound,
            Self::Local(error) | Self::RemoteRead(error) => {
                error.kind() == std::io::ErrorKind::NotFound
            }
            Self::ArchiveMissing => true,
            _ => false,
        }
    }

    /// Returns whether a Plugin archive exceeds the bounded read limit.
    pub fn is_too_large(&self) -> bool {
        matches!(
            self,
            Self::PluginArchiveTooLarge
                | Self::FileTooLarge
                | Self::PublicPageTooLarge
                | Self::PublicTemplateTooLarge
                | Self::BotTemplateTooLarge
        )
    }

    /// Returns whether a remote archive ended before its advertised length.
    pub fn is_incomplete(&self) -> bool {
        matches!(self, Self::PluginArchiveIncomplete)
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_s3 {
    //! The S3 test environment.
    //!
    //! The S3 tests run only when `NEHA_TEST_S3` is set. The endpoint, bucket,
    //! and region come from `NEHA_TEST_S3_*`; the credentials come from the
    //! process's `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`, which is
    //! where opendal's default credential chain reads them.

    use std::sync::OnceLock;

    use neha::config::S3Storage;

    /// Runs one S3 test on the single runtime the process keeps for them all.
    ///
    /// opendal installs one process-wide HTTP transport, and its reqwest client
    /// pool reuses connections that belong to the runtime which drove them. The
    /// test runner gives every `#[tokio::test]` its own runtime, so a
    /// connection from a finished test makes the next one fail with "dispatch
    /// task is gone". The S3 tests run their async bodies on this runtime
    /// instead.
    pub fn block_on<F: std::future::Future>(future: F) -> F::Output {
        static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

        RUNTIME
            .get_or_init(|| {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .expect("the S3 test runtime builds")
            })
            .block_on(future)
    }

    /// Returns the store the S3 tests run against, or `None` when they are off.
    ///
    /// `NEHA_TEST_S3` opens the tests explicitly. Once it is set, a missing
    /// variable refuses to skip quietly: the test fails and names what is
    /// missing.
    pub fn storage() -> Option<S3Storage> {
        std::env::var_os("NEHA_TEST_S3")?;
        require_credentials();

        Some(S3Storage {
            bucket: required("NEHA_TEST_S3_BUCKET"),
            region: std::env::var("NEHA_TEST_S3_REGION").unwrap_or_else(|_| "us-east-1".to_owned()),
            prefix: unique_prefix(),
            endpoint: required("NEHA_TEST_S3_ENDPOINT"),
            profile: None,
            virtual_host: false,
            sse_kms_key_id: None,
        })
    }

    /// Returns a prefix no other test run shares.
    pub fn unique_prefix() -> String {
        format!("spaces/test-{}", neha::id::Id::new())
    }

    /// Writes one object under a digest, as an outside writer would.
    pub async fn write_object(storage: &S3Storage, sha256: &str, bytes: &[u8]) {
        let operator = super::s3_operator(storage).expect("the test store opens");
        operator
            .write(&format!("{}/{}", &sha256[..2], sha256), bytes.to_vec())
            .await
            .expect("the test object writes");
    }

    /// Deletes one object of the store, as something outside the Space would.
    pub async fn delete(storage: &S3Storage, sha256: &str) {
        let operator = super::s3_operator(storage).expect("the test store opens");
        operator
            .delete(&format!("{}/{}", &sha256[..2], sha256))
            .await
            .expect("the test object deletes");
    }

    /// Returns the objects under the store's prefix, as path and length.
    pub async fn objects(storage: &S3Storage) -> Vec<(String, u64)> {
        let operator = super::s3_operator(storage).expect("the test store opens");
        let mut objects: Vec<_> = operator
            .list_with("")
            .recursive(true)
            .await
            .expect("the test bucket lists")
            .into_iter()
            .map(|entry| (entry.path().to_owned(), entry.metadata().content_length()))
            .collect();
        objects.sort();

        objects
    }

    /// Fails the test when the default chain has no credentials to read:
    /// `NEHA_TEST_S3` promises an S3 service, not a silently skipped test.
    fn require_credentials() {
        let missing: Vec<&str> = ["AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY"]
            .into_iter()
            .filter(|name| std::env::var_os(name).is_none())
            .collect();
        if missing.is_empty() {
            return;
        }
        let verb = if missing.len() == 1 { "is" } else { "are" };
        panic!(
            "NEHA_TEST_S3 is set but {} {verb} not",
            missing.join(" and ")
        );
    }

    fn required(name: &str) -> String {
        std::env::var(name).unwrap_or_else(|_| panic!("NEHA_TEST_S3 is set but {name} is not"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use futures_util::StreamExt as _;
    use neha::config::{S3Storage, Storage};

    use super::{BlobRange, BlobStream, Blobs, BlobsError, DerivedKind, Id, test_s3};
    use bytes::Bytes;

    #[test]
    fn s3_space_purge_removes_only_the_scoped_prefix_and_is_idempotent() {
        async fn seed_space(base: &S3Storage, root: &Path, space_id: Id) -> Vec<(String, u64)> {
            let blobs = Blobs::open(root, &Storage::S3(base.for_space(space_id))).unwrap();
            blobs.put_slice(b"abc").await.unwrap();
            blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
            let key = format!("workspaces/{ABC}/gen-1-000000000001.tar.gz");
            blobs
                .operator
                .write(&key, b"workspace".to_vec())
                .await
                .unwrap();
            vec![
                (format!("spaces/{space_id}/{}/{}", &ABC[..2], ABC), 3),
                (format!("spaces/{space_id}/plugins/{ABC}.tar.gz"), 7),
                (
                    format!("spaces/{space_id}/workspaces/{ABC}/gen-1-000000000001.tar.gz"),
                    9,
                ),
            ]
        }

        test_s3::block_on(async {
            let Some(base) = test_s3::storage() else {
                return;
            };
            let directory = tempfile::tempdir().unwrap();
            let root = local_blobs_dir(&directory);
            let first = Id::new();
            let second = Id::new();
            seed_space(&base, &root, first).await;
            let remaining = seed_space(&base, &root, second).await;

            super::purge_s3_space(&base, first).await.unwrap();
            assert_eq!(test_s3::objects(&base).await, remaining);
            super::purge_s3_space(&base, first).await.unwrap();
            assert_eq!(test_s3::objects(&base).await, remaining);

            let canary = S3Storage {
                prefix: test_s3::unique_prefix(),
                ..base.clone()
            };
            test_s3::write_object(&canary, ABC, b"keep").await;
            let empty_base = S3Storage {
                prefix: String::new(),
                ..base
            };
            let first = Id::new();
            let second = Id::new();
            seed_space(&empty_base, &root, first).await;
            seed_space(&empty_base, &root, second).await;
            let remaining = vec![
                (format!("{}/{}", &ABC[..2], ABC), 3),
                (format!("plugins/{ABC}.tar.gz"), 7),
                (format!("workspaces/{ABC}/gen-1-000000000001.tar.gz"), 9),
            ];

            super::purge_s3_space(&empty_base, first).await.unwrap();
            assert!(
                test_s3::objects(&empty_base.for_space(first))
                    .await
                    .is_empty()
            );
            assert_eq!(
                test_s3::objects(&empty_base.for_space(second)).await,
                remaining
            );
            assert_eq!(
                test_s3::objects(&canary).await,
                [(format!("{}/{}", &ABC[..2], ABC), 4)],
                "an empty base prefix must not remove the rest of the bucket"
            );
            super::purge_s3_space(&empty_base, first).await.unwrap();
            assert_eq!(
                test_s3::objects(&empty_base.for_space(second)).await,
                remaining
            );
            super::purge_s3_space(&empty_base, second).await.unwrap();
            assert!(
                test_s3::objects(&empty_base.for_space(second))
                    .await
                    .is_empty()
            );
            test_s3::delete(&canary, ABC).await;
        });
    }

    // The SHA-256 of `abc`, from FIPS 180-2.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn local_blobs_dir(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("blobs")
    }

    fn local_blobs(dir: &tempfile::TempDir) -> (PathBuf, Blobs) {
        let root = local_blobs_dir(dir);
        let blobs = Blobs::open(&root, &Storage::Local).unwrap();

        (root, blobs)
    }

    type ChunkResult = Result<Bytes, std::io::Error>;

    fn stream_of(parts: Vec<ChunkResult>) -> impl futures_util::Stream<Item = ChunkResult> + Send {
        futures_util::stream::iter(parts)
    }

    fn ok_chunks(payload: &[u8], size: usize) -> Vec<ChunkResult> {
        payload
            .chunks(size.max(1))
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect()
    }

    #[tokio::test]
    async fn bytes_are_stored_once_under_their_digest() {
        let dir = tempfile::tempdir().unwrap();
        let root = local_blobs_dir(&dir);
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::write(root.join("tmp").join("interrupted"), b"half").unwrap();
        let blobs = Blobs::open(&root, &Storage::Local).unwrap();
        blobs.check().await.unwrap();
        assert!(
            !root.join("tmp").exists(),
            "an interrupted write leaves nothing behind"
        );

        let first = blobs.put_slice(b"abc").await.unwrap();
        let second = blobs.put_slice(b"abc").await.unwrap();

        assert_eq!(first, ABC);
        assert_eq!(second, ABC);
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        let objects: Vec<_> = std::fs::read_dir(root.join(&ABC[..2]))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(objects, [std::ffi::OsStr::new(ABC)]);
        assert!(
            std::fs::read_dir(root.join("tmp"))
                .map_or(true, |mut entries| entries.next().is_none()),
            "a stored blob leaves no scratch file"
        );
        assert!(blobs.get(&"00".repeat(32)).await.is_err());
    }

    #[tokio::test]
    async fn an_existing_object_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        // An object that exists under a digest is kept as it is: the store
        // writes content-addressed data and never replaces it.
        let stored = root.join(&ABC[..2]).join(ABC);
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        std::fs::write(&stored, b"tampered").unwrap();

        let put = blobs.put_slice(b"abc").await.unwrap();

        assert_eq!(put, ABC);
        assert_eq!(std::fs::read(&stored).unwrap(), b"tampered");
        assert_eq!(blobs.get(ABC).await.unwrap(), b"tampered");
    }

    #[tokio::test]
    async fn a_missing_object_is_not_an_outage() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);

        let error = blobs.get(&"00".repeat(32)).await.unwrap_err();

        assert!(!error.is_unavailable(), "{error}");
    }

    #[tokio::test]
    async fn a_stream_opens_with_the_stored_length_and_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        let digest = blobs.put(Bytes::from_static(b"abc")).await.unwrap();

        let BlobStream::Read { length, mut stream } = blobs.get_stream(&digest).await.unwrap()
        else {
            panic!("a non-empty object has a stream");
        };

        assert_eq!(length, 3);
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, b"abc");
    }

    #[tokio::test]
    async fn an_empty_stream_has_no_get_and_a_missing_digest_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        let digest = blobs.put(Bytes::new()).await.unwrap();

        assert!(matches!(
            blobs.get_stream(&digest).await.unwrap(),
            BlobStream::Empty
        ));
        let error = blobs
            .get_stream(&"00".repeat(32))
            .await
            .err()
            .expect("a missing object is an error");
        assert!(error.is_missing(), "{error}");
    }

    #[tokio::test]
    async fn a_malformed_digest_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);

        for digest in [
            String::new(),
            "ab".to_owned(),
            "ab".repeat(31),
            "AB".repeat(32),
        ] {
            assert!(
                matches!(
                    blobs.get(&digest).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "{digest:?} must be refused, not sliced"
            );
        }
    }

    #[tokio::test]
    async fn plugin_archives_use_named_keys_and_never_replace_an_object() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);

        blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();
        blobs.put_plugin_archive(ABC, b"archive one").await.unwrap();

        assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
        assert!(matches!(
            blobs.put_plugin_archive(ABC, b"archive two").await,
            Err(BlobsError::ObjectConflict)
        ));
        assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive one");
        assert!(blobs.get_plugin_archive(ABC).await.unwrap() != b"archive two");
    }

    #[tokio::test]
    async fn an_oversized_plugin_archive_is_refused_before_it_is_read_whole() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let stored = root.join("plugins").join(format!("{ABC}.tar.gz"));
        std::fs::create_dir_all(stored.parent().unwrap()).unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stored)
            .unwrap();
        file.set_len(super::MAX_PLUGIN_ARCHIVE_BYTES + 1).unwrap();

        assert!(matches!(
            blobs.get_plugin_archive(ABC).await,
            Err(BlobsError::PluginArchiveTooLarge)
        ));
        assert!(matches!(
            blobs.put_plugin_archive(ABC, b"small").await,
            Err(BlobsError::PluginArchiveTooLarge)
        ));
    }

    #[test]
    fn s3_plugin_archives_round_trip_and_reuse_their_named_object() {
        test_s3::block_on(async {
            let Some(storage) = test_s3::storage() else {
                return;
            };
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

            blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
            assert_eq!(blobs.get_plugin_archive(ABC).await.unwrap(), b"archive");
            blobs.put_plugin_archive(ABC, b"archive").await.unwrap();
            assert!(matches!(
                blobs.put_plugin_archive(ABC, b"different").await,
                Err(BlobsError::ObjectConflict)
            ));
            assert_eq!(
                test_s3::objects(&storage).await,
                [(format!("plugins/{ABC}.tar.gz"), 7)]
            );
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_remote_reader_stops_before_buffering_a_body_larger_than_head() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use axum::Router;
        use axum::body::{Body, Bytes};
        use axum::http::{Method, StatusCode, header};
        use axum::routing::any;

        test_s3::block_on(async {
            let release = Arc::new(tokio::sync::Notify::new());
            let chunks = Arc::new(AtomicUsize::new(0));
            let gate = release.clone();
            let seen = chunks.clone();
            let app = Router::new().fallback(any(move |method: Method| {
                let gate = gate.clone();
                let seen = seen.clone();
                async move {
                    if method == Method::HEAD {
                        return axum::response::Response::builder()
                            .status(StatusCode::OK)
                            .header(header::CONTENT_LENGTH, "4096")
                            .header(header::ETAG, "\"fixture\"")
                            .header(header::LAST_MODIFIED, "Wed, 21 Oct 2015 07:28:00 GMT")
                            .body(Body::empty())
                            .unwrap();
                    }
                    let stream =
                        futures_util::stream::unfold((gate, seen), |(gate, seen)| async move {
                            let sent = seen.fetch_add(1, Ordering::SeqCst) + 1;
                            // The client must stop after the fifth 1 KiB chunk. If it
                            // tries to collect the body, it waits here forever.
                            if sent == 6 {
                                gate.notified().await;
                            }
                            if sent > 8 {
                                return None;
                            }
                            Some((
                                Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; 1024])),
                                (gate, seen),
                            ))
                        });
                    axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, "8192")
                        .header(header::CONTENT_TYPE, "application/octet-stream")
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            let storage = S3Storage {
                bucket: "neha".to_owned(),
                region: "us-east-1".to_owned(),
                prefix: "fixture".to_owned(),
                endpoint: format!("http://{address}"),
                profile: None,
                virtual_host: false,
                sse_kms_key_id: None,
            };
            let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();

            let read = tokio::time::timeout(
                Duration::from_secs(2),
                blobs.read_remote_plugin_archive_with_limit(&format!("plugins/{ABC}.tar.gz"), 4096),
            )
            .await
            .expect("the client stops at the first chunk past the advertised length");

            assert!(matches!(read, Err(BlobsError::PluginArchiveTooLarge)));
            assert!(chunks.load(Ordering::SeqCst) <= 6);
            release.notify_one();
            task.abort();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_remote_reader_reports_incomplete_when_body_is_truncated() {
        use axum::Router;
        use axum::body::{Body, Bytes};
        use axum::http::{Method, StatusCode, header};
        use axum::routing::any;

        test_s3::block_on(async {
            let app = Router::new().fallback(any(move |method: Method| async move {
                if method == Method::HEAD {
                    return axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_LENGTH, "4096")
                        .header(header::LAST_MODIFIED, "Wed, 21 Oct 2015 07:28:00 GMT")
                        .body(Body::empty())
                        .unwrap();
                }
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_LENGTH, "1024")
                    .header(header::CONTENT_TYPE, "application/octet-stream")
                    .body(Body::from(Bytes::from(vec![b'x'; 1024])))
                    .unwrap()
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            let storage = S3Storage {
                bucket: "neha".to_owned(),
                region: "us-east-1".to_owned(),
                prefix: "fixture".to_owned(),
                endpoint: format!("http://{address}"),
                profile: None,
                virtual_host: false,
                sse_kms_key_id: None,
            };
            let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();

            let read = blobs
                .read_remote_plugin_archive_with_limit(&format!("plugins/{ABC}.tar.gz"), 4096)
                .await;

            assert!(
                matches!(read, Err(BlobsError::PluginArchiveIncomplete)),
                "truncated remote stream must report PluginArchiveIncomplete, got {read:?}"
            );
            task.abort();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn purge_s3_space_recursively_removes_only_that_space_on_fake_s3() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            let base = s3.s3_storage("neha", "tenant");
            super::set_test_s3_credentials_for_endpoint(&base.endpoint, "test", "test");
            let first = Id::new();
            let second = Id::new();
            let first_blobs =
                Blobs::open_with_credentials(&base.for_space(first), "test", "test").unwrap();
            let second_blobs =
                Blobs::open_with_credentials(&base.for_space(second), "test", "test").unwrap();
            first_blobs.put(Bytes::from_static(b"first")).await.unwrap();
            first_blobs
                .put_plugin_archive(ABC, b"archive")
                .await
                .unwrap();
            second_blobs
                .put(Bytes::from_static(b"second"))
                .await
                .unwrap();

            super::purge_s3_space(&base, first).await.unwrap();

            let keys: Vec<String> = store.objects.lock().unwrap().keys().cloned().collect();
            let first_prefix = format!("tenant/spaces/{first}/");
            let second_prefix = format!("tenant/spaces/{second}/");
            assert!(
                !keys.iter().any(|key| key.starts_with(&first_prefix)),
                "first Space objects must be purged: {keys:?}"
            );
            assert!(
                keys.iter().any(|key| key.starts_with(&second_prefix)),
                "sibling Space objects must stay intact: {keys:?}"
            );
        });
    }

    #[test]
    fn a_store_that_is_down_answers_unavailable() {
        test_s3::block_on(async {
            // A store the tests can reach without the process environment: the
            // closed port fails the request itself, not the signing.
            let storage = S3Storage {
                bucket: "neha".to_owned(),
                region: "us-east-1".to_owned(),
                prefix: test_s3::unique_prefix(),
                endpoint: "http://127.0.0.1:1".to_owned(),
                profile: None,
                virtual_host: false,
                sse_kms_key_id: None,
            };
            let blobs = Blobs::open_with_credentials(&storage, "neha-test", "neha-test").unwrap();

            let error = blobs.put_slice(b"abc").await.unwrap_err();

            assert!(error.is_unavailable(), "{error}");
            let error = blobs.get_plugin_archive(ABC).await.unwrap_err();
            assert!(error.is_unavailable(), "{error}");
        });
    }

    #[test]
    fn a_store_without_credentials_is_not_usable() {
        test_s3::block_on(async {
            let Some(storage) = test_s3::storage() else {
                return;
            };
            // Only the config file and the EC2 metadata are disabled; the other
            // sources of the default chain are not promised to be empty.
            let blobs = Blobs::open_without_credentials(&storage).unwrap();

            let error = blobs.check().await.unwrap_err();

            assert!(!error.is_unavailable(), "{error}");
            assert!(error.to_string().contains("signing credential"), "{error}");
        });
    }

    #[test]
    fn s3_never_replaces_an_existing_object() {
        test_s3::block_on(async {
            let Some(storage) = test_s3::storage() else {
                return;
            };
            // A different content already sits under this digest; the conditional
            // write must report the object exists instead of replacing it.
            test_s3::write_object(&storage, ABC, b"seeded").await;
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

            let saved = blobs.put_slice(b"abc").await.unwrap();

            assert_eq!(saved, ABC);
            assert_eq!(blobs.get(ABC).await.unwrap(), b"seeded");
            assert_eq!(
                test_s3::objects(&storage).await,
                [(format!("{}/{}", &ABC[..2], ABC), 6)],
                "the seeded object is the only object"
            );
        });
    }

    #[test]
    fn s3_holds_one_object_per_content() {
        test_s3::block_on(async {
            let Some(storage) = test_s3::storage() else {
                return;
            };
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();

            let first = blobs.put_slice(b"abc").await.unwrap();
            let second = blobs.put_slice(b"abc").await.unwrap();

            assert_eq!(first, ABC);
            assert_eq!(second, ABC);
            assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
            assert_eq!(
                test_s3::objects(&storage).await,
                [(format!("{}/{}", &ABC[..2], ABC), 3)],
                "the same bytes are one object under the Space's prefix"
            );
        });
    }

    #[test]
    fn s3_streams_the_stored_bytes_with_their_length() {
        test_s3::block_on(async {
            let Some(storage) = test_s3::storage() else {
                return;
            };
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage.clone())).unwrap();
            // More than one chunk, so the stream must carry every byte.
            let bytes: Vec<u8> = (0..3 * 1024 * 1024)
                .map(|index| (index % 251) as u8)
                .collect();
            let digest = blobs.put(Bytes::from(bytes.clone())).await.unwrap();

            let BlobStream::Read { length, mut stream } = blobs.get_stream(&digest).await.unwrap()
            else {
                panic!("a non-empty object has a stream");
            };
            assert_eq!(length, bytes.len() as u64);
            let mut streamed = Vec::with_capacity(bytes.len());
            while let Some(chunk) = stream.next().await {
                streamed.extend_from_slice(&chunk.unwrap());
            }

            assert_eq!(streamed, bytes);
        });
    }
    #[test]
    fn archive_nonce_uses_the_random_suffix_not_the_uuid_timestamp() {
        use std::collections::HashSet;
        use std::str::FromStr as _;

        // UUID v7: the leading `01890a5dac96` is the millisecond timestamp; the
        // nonce must come from the random suffix `b302099a8057`.
        let id = Id::from_str("01890a5d-ac96-774b-bcce-b302099a8057").unwrap();
        let nonce = super::archive_nonce_from_id(&id);
        assert_eq!(nonce, "b302099a8057");
        assert!(!nonce.starts_with("01890a5"));
        assert_eq!(nonce.len(), 12);
        assert!(nonce.bytes().all(|byte| byte.is_ascii_hexdigit()));

        let nonces: HashSet<String> = (0..64)
            .map(|_| super::archive_nonce_from_id(&Id::new()))
            .collect();
        assert_eq!(nonces.len(), 64, "fresh Ids give distinct nonces");
        assert!(
            nonces.iter().all(
                |nonce| nonce.len() == 12 && nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
            ),
            "every nonce keeps the 12-hex format"
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn workspace_archive_keys_presign_headers_head_and_delete() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let objects = s3.store().clone();
            let mut storage = s3.s3_storage("neha", "test");
            storage.sse_kms_key_id = Some("alias/neha".to_owned());
            let blobs = Blobs::open_with_credentials(&storage, "test", "test").unwrap();
            let key = super::workspace_archive_key(Id::new(), 3, "00000000000a");
            assert!(key.starts_with("workspaces/"));
            assert!(key.ends_with("/gen-3-00000000000a.tar.gz"));

            let write = blobs
                .presign_workspace_archive_write(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                .await
                .unwrap();
            assert!(
                write.uri.contains("gen-3-00000000000a.tar.gz"),
                "{}",
                write.uri
            );
            assert!(write.uri.contains("X-Amz-Expires=2700"), "{}", write.uri);
            assert!(write.uri.contains("X-Amz-Signature="), "{}", write.uri);
            assert_eq!(
                write
                    .headers
                    .get("x-amz-server-side-encryption")
                    .map(String::as_str),
                Some("aws:kms")
            );
            assert_eq!(
                write
                    .headers
                    .get("x-amz-server-side-encryption-aws-kms-key-id")
                    .map(String::as_str),
                Some("alias/neha")
            );
            let read = blobs
                .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                .await
                .unwrap();
            assert!(read.uri.contains("X-Amz-Signature="), "{}", read.uri);

            // PUT through the presigned URL with its signed headers, then HEAD
            // and DELETE through the Space's operator.
            let client = reqwest::Client::new();
            let mut put = client.put(&write.uri).body(b"compressed".to_vec());
            for (name, value) in &write.headers {
                put = put.header(name, value);
            }
            assert!(put.send().await.unwrap().status().is_success());
            let object_key = format!("test/{key}");
            assert_eq!(
                blobs.workspace_archive_head(&key).await.unwrap(),
                b"compressed".len() as u64
            );
            assert_eq!(objects.len(&object_key), Some(10));
            blobs.delete_workspace_archive(&key).await.unwrap();
            assert!(matches!(
                blobs.workspace_archive_head(&key).await,
                Err(BlobsError::ArchiveMissing)
            ));
            assert_eq!(objects.len(&object_key), None);
            // Deleting an already absent object is the requested state.
            blobs.delete_workspace_archive(&key).await.unwrap();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_suspended_s3_request_times_out_instead_of_hanging() {
        use std::time::Duration;

        use crate::test_fake_s3::{FakeS3, FakeStore};

        async fn wait_for_request(store: &FakeStore, before: usize) {
            tokio::time::timeout(Duration::from_secs(5), async {
                while store.stall_hits() <= before {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the request reached the stalled store");
        }

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            super::set_test_s3_timeout_for_endpoint(s3.endpoint(), Duration::from_millis(500));
            let storage = s3.s3_storage("neha", "timeout");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            store.set_stall(true);
            let guard = Duration::from_secs(5);
            let mut hits = store.stall_hits();

            let error = tokio::time::timeout(guard, blobs.check())
                .await
                .expect("a hung S3 list must time out")
                .unwrap_err();
            assert!(error.is_unavailable(), "{error}");
            wait_for_request(&store, hits).await;
            hits = store.stall_hits();

            let error = tokio::time::timeout(
                guard,
                blobs.workspace_archive_head("workspaces/x/gen-1-000000000001.tar.gz"),
            )
            .await
            .expect("a hung S3 stat must time out")
            .unwrap_err();
            assert!(error.is_unavailable(), "{error}");
            assert!(!error.is_missing(), "{error}");
            wait_for_request(&store, hits).await;
            hits = store.stall_hits();

            let error = tokio::time::timeout(guard, blobs.get(ABC))
                .await
                .expect("a hung S3 read must time out")
                .unwrap_err();
            assert!(error.is_unavailable(), "{error}");
            wait_for_request(&store, hits).await;
            hits = store.stall_hits();

            let error = tokio::time::timeout(guard, blobs.put_slice(b"abc"))
                .await
                .expect("a hung S3 write must time out")
                .unwrap_err();
            assert!(error.is_unavailable(), "{error}");
            wait_for_request(&store, hits).await;

            store.set_stall(false);
            store.release_stalled();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_large_s3_object_uploads_as_multipart_chunks_and_keeps_its_bytes() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            let storage = s3.s3_storage("neha", "chunks");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            let payload: Vec<u8> = (0..(super::S3_WRITE_CHUNK * 4 + 1234))
                .map(|index| (index % 251) as u8)
                .collect();
            let digest = blobs.put_slice(&payload).await.unwrap();
            assert_eq!(digest, neha::blob::digest(&payload));
            let object_key = format!("chunks/{}/{}", &digest[..2], digest);
            let stored = store
                .objects
                .lock()
                .unwrap()
                .get(&object_key)
                .cloned()
                .expect("the large object was stored");
            assert_eq!(
                stored, payload,
                "multipart parts keep the object bytes in order"
            );
            assert!(
                store.part_uploads() >= 4,
                "the write used multipart parts: {}",
                store.part_uploads()
            );
            assert_eq!(store.pending_uploads(), 0);
            assert_eq!(store.aborted_uploads(), 0);

            // Re-uploading the same large object hits conditional `412` on
            // `CompleteMultipartUpload` and must abort its incomplete upload.
            let duplicate = blobs.put_slice(&payload).await.unwrap();
            assert_eq!(duplicate, digest);
            assert_eq!(
                store.aborted_uploads(),
                1,
                "a 412 duplicate multipart upload must be aborted"
            );
            assert_eq!(
                store.pending_uploads(),
                0,
                "no incomplete multipart upload remains after 412"
            );
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn a_stalled_s3_part_times_out_instead_of_waiting_for_the_whole_object() {
        use std::time::Duration;

        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            super::set_test_s3_timeout_for_endpoint(s3.endpoint(), Duration::from_millis(300));
            let storage = s3.s3_storage("neha", "stall-parts");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            store.set_part_stall(true);
            let payload = vec![7_u8; super::S3_WRITE_CHUNK * 2];
            let error = tokio::time::timeout(Duration::from_secs(5), blobs.put_slice(&payload))
                .await
                .expect("a stalled part must time out")
                .unwrap_err();
            assert!(error.is_unavailable(), "{error}");
            assert_eq!(store.part_uploads(), 0, "the stalled part never completed");
            assert!(store.stall_hits() >= 1, "the part upload reached the stall");
            assert_eq!(
                store.aborted_uploads(),
                1,
                "a timed-out multipart upload must be aborted"
            );
            assert_eq!(
                store.pending_uploads(),
                0,
                "no incomplete multipart upload remains after a part timeout"
            );
            store.set_part_stall(false);
            store.release_stalled();
        });
    }

    #[test]
    fn a_local_store_cannot_presign_a_workspace_archive() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        let error = test_s3::block_on(async {
            match blobs
                .presign_workspace_archive_write(
                    "workspaces/x/gen-1-000000000001.tar.gz",
                    super::WORKSPACE_ARCHIVE_PRESIGN_TTL,
                )
                .await
            {
                Ok(_) => panic!("a local store cannot presign"),
                Err(error) => error,
            }
        });
        assert!(matches!(error, BlobsError::PresignUnsupported));
        assert!(!error.is_unavailable());
    }
    #[test]
    fn s3_workspace_archive_presign_put_get_head_and_delete_round_trip() {
        let Some(storage) = test_s3::storage() else {
            return;
        };
        test_s3::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&directory), &Storage::S3(storage)).unwrap();
            let key = super::workspace_archive_key(Id::new(), 1, "000000000001");
            let payload = b"s3-archive-payload".to_vec();
            let write = blobs
                .presign_workspace_archive_write(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                .await
                .unwrap();
            assert!(write.uri.contains("X-Amz-Signature="), "{}", write.uri);
            let client = reqwest::Client::new();
            let mut put = client.put(&write.uri).body(payload.clone());
            for (name, value) in &write.headers {
                put = put.header(name, value);
            }
            assert!(
                put.send().await.unwrap().status().is_success(),
                "the presigned PUT reaches the S3 store"
            );
            assert_eq!(
                blobs.workspace_archive_head(&key).await.unwrap(),
                payload.len() as u64
            );
            let read = blobs
                .presign_workspace_archive_read(&key, super::WORKSPACE_ARCHIVE_PRESIGN_TTL)
                .await
                .unwrap();
            let mut get = client.get(&read.uri);
            for (name, value) in &read.headers {
                get = get.header(name, value);
            }
            let response = get.send().await.unwrap();
            assert!(response.status().is_success());
            assert_eq!(response.bytes().await.unwrap().to_vec(), payload);
            blobs.delete_workspace_archive(&key).await.unwrap();
            assert!(matches!(
                blobs.workspace_archive_head(&key).await,
                Err(BlobsError::ArchiveMissing)
            ));
        });
    }

    #[tokio::test]
    async fn a_streamed_upload_stores_its_digest_and_reuses_existing_content() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let payload = b"streamed upload bytes";

        let stored = blobs
            .put_stream(stream_of(ok_chunks(payload, 5)), 1024)
            .await
            .unwrap();

        assert_eq!(stored.sha256, neha::blob::digest(payload));
        assert_eq!(stored.size, payload.len() as u64);
        assert_eq!(blobs.get(&stored.sha256).await.unwrap(), payload);
        assert_eq!(
            blobs.size(&stored.sha256).await.unwrap(),
            payload.len() as u64
        );

        // The same content is one object; a second stream reuses it.
        let again = blobs
            .put_stream(stream_of(ok_chunks(payload, 64)), 1024)
            .await
            .unwrap();
        assert_eq!(again, stored);
        let objects: Vec<_> = std::fs::read_dir(root.join(&stored.sha256[..2]))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(objects, [std::ffi::OsStr::new(&stored.sha256)]);
        assert!(
            std::fs::read_dir(root.join("tmp"))
                .map_or(true, |mut entries| entries.next().is_none()),
            "a streamed upload leaves no scratch file"
        );
    }

    #[tokio::test]
    async fn a_stream_over_the_limit_stops_and_cleans_its_scratch_file() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let yielded = Arc::new(AtomicUsize::new(0));
        let counter = yielded.clone();
        let stream = futures_util::stream::iter(0..10).map(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok::<Bytes, std::io::Error>(Bytes::from_static(b"abcd"))
        });

        let error = blobs.put_stream(stream, 16).await.unwrap_err();

        assert!(matches!(error, BlobsError::FileTooLarge), "{error}");
        assert!(error.is_too_large());
        assert_eq!(
            yielded.load(Ordering::SeqCst),
            5,
            "the stream stops at the first chunk past the bound"
        );
        let entries: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [std::ffi::OsStr::new("tmp")]);
        assert!(
            std::fs::read_dir(root.join("tmp"))
                .map_or(true, |mut entries| entries.next().is_none()),
            "an oversized upload leaves no scratch file"
        );
    }

    #[tokio::test]
    async fn a_failed_stream_leaves_neither_blob_nor_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let stream = stream_of(vec![
            Ok(Bytes::from_static(b"abc")),
            Err(std::io::Error::other("the client went away")),
        ]);

        let error = blobs.put_stream(stream, 1024).await.unwrap_err();

        assert!(matches!(error, BlobsError::Upload(_)), "{error}");
        assert!(!error.is_unavailable());
        assert!(blobs.get(ABC).await.is_err());
        assert!(
            std::fs::read_dir(root.join("tmp"))
                .map_or(true, |mut entries| entries.next().is_none()),
            "a failed upload leaves no scratch file"
        );
    }

    #[tokio::test]
    async fn cancelling_a_pending_local_stream_removes_its_scratch_file() {
        use std::sync::Arc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let blobs = Arc::new(blobs);
        let upload = {
            let blobs = Arc::clone(&blobs);
            tokio::spawn(async move {
                let first = futures_util::stream::once(async {
                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"half"))
                });
                let pending = futures_util::stream::pending::<ChunkResult>();
                blobs.put_stream(first.chain(pending), 1024).await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let started = std::fs::read_dir(root.join("tmp"))
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter_map(|entry| entry.metadata().ok())
                            .any(|metadata| metadata.len() > 0)
                    })
                    .unwrap_or_default();
                if started {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the local upload started writing its scratch file");

        upload.abort();
        assert!(upload.await.unwrap_err().is_cancelled());
        assert!(
            std::fs::read_dir(root.join("tmp"))
                .map_or(true, |mut entries| entries.next().is_none()),
            "dropping the pending upload removes its scratch file synchronously"
        );
    }

    #[tokio::test]
    async fn ranges_stream_exact_bytes_and_reject_unsatisfiable_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        let digest = blobs.put_slice(b"0123456789").await.unwrap();

        let BlobRange {
            total,
            start,
            length,
            mut stream,
        } = blobs.get_range_stream(&digest, 2..5).await.unwrap();
        assert_eq!((total, start, length), (10, 2, 3));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, b"234");

        let last = blobs.get_range_stream(&digest, 9..10).await.unwrap();
        assert_eq!((last.start, last.length), (9, 1));

        for (start, end) in [(0_u64, 0_u64), (5, 5), (10, 11), (8, 12), (6, 4)] {
            let bad = start..end;
            let error = blobs
                .get_range_stream(&digest, bad.clone())
                .await
                .err()
                .unwrap_or_else(|| panic!("{bad:?} must be refused"));
            assert!(
                matches!(error, BlobsError::RangeNotSatisfiable { total: 10 }),
                "{bad:?}: {error}"
            );
            assert!(!error.is_missing());
            assert!(!error.is_unavailable());
        }

        let empty = blobs.put_slice(b"").await.unwrap();
        assert!(matches!(
            blobs.get_range_stream(&empty, 0..0).await,
            Err(BlobsError::RangeNotSatisfiable { total: 0 })
        ));
        let missing = blobs
            .get_range_stream(&"00".repeat(32), 0..1)
            .await
            .err()
            .expect("a missing object is an error");
        assert!(missing.is_missing(), "{missing}");
        assert!(matches!(
            blobs.get_range_stream("not-a-digest", 0..1).await,
            Err(BlobsError::MalformedDigest(_))
        ));
    }

    #[tokio::test]
    async fn derived_objects_round_trip_overwrite_and_stay_inside_their_kind() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);

        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "missing.jpg")
                .await
                .unwrap(),
            None
        );
        assert!(
            !blobs
                .derived_exists(DerivedKind::Vision, "missing.jpg")
                .await
                .unwrap()
        );

        blobs
            .put_derived(DerivedKind::Vision, "abc.jpg", Bytes::from_static(b"one"))
            .await
            .unwrap();
        assert!(
            blobs
                .derived_exists(DerivedKind::Vision, "abc.jpg")
                .await
                .unwrap()
        );
        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "abc.jpg")
                .await
                .unwrap(),
            Some(b"one".to_vec())
        );

        // A derived cache may be rebuilt: the newer bytes replace the old ones.
        blobs
            .put_derived(DerivedKind::Vision, "abc.jpg", Bytes::from_static(b"two"))
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "abc.jpg")
                .await
                .unwrap(),
            Some(b"two".to_vec())
        );
        assert_eq!(
            std::fs::read(root.join("derived").join("vision").join("abc.jpg")).unwrap(),
            b"two"
        );

        blobs
            .put_derived(
                DerivedKind::PagePreview,
                "abc.png",
                Bytes::from_static(b"png"),
            )
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "abc.png")
                .await
                .unwrap(),
            Some(b"png".to_vec())
        );
        assert_eq!(
            blobs
                .get_derived(DerivedKind::Vision, "abc.png")
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn a_derived_object_can_be_written_without_replacing_the_first_writer() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);

        blobs
            .put_derived_if_absent(
                DerivedKind::PagePreview,
                "requester-sha.png",
                Bytes::from_static(b"first"),
            )
            .await
            .unwrap();
        blobs
            .put_derived_if_absent(
                DerivedKind::PagePreview,
                "requester-sha.png",
                Bytes::from_static(b"second"),
            )
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "requester-sha.png")
                .await
                .unwrap(),
            Some(b"first".to_vec())
        );

        // Vision's rebuildable cache keeps its existing overwrite contract.
        blobs
            .put_derived(
                DerivedKind::PagePreview,
                "requester-sha.png",
                Bytes::from_static(b"rebuilt"),
            )
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "requester-sha.png")
                .await
                .unwrap(),
            Some(b"rebuilt".to_vec())
        );
    }

    #[tokio::test]
    async fn derived_names_reject_path_escape_and_out_of_shape_names() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        let mut bad = vec![
            String::new(),
            ".".to_owned(),
            "..".to_owned(),
            "a/b".to_owned(),
            "../x".to_owned(),
            "a..b".to_owned(),
            "a b".to_owned(),
            "a\\b".to_owned(),
            "a\nb".to_owned(),
            "café".to_owned(),
            "a".repeat(super::MAX_DERIVED_NAME_BYTES + 1),
        ];
        for name in bad.drain(..) {
            assert!(
                matches!(
                    blobs
                        .put_derived(DerivedKind::Vision, &name, Bytes::new())
                        .await,
                    Err(BlobsError::InvalidDerivedName)
                ),
                "put {name:?}"
            );
            assert!(
                matches!(
                    blobs.get_derived(DerivedKind::Vision, &name).await,
                    Err(BlobsError::InvalidDerivedName)
                ),
                "get {name:?}"
            );
            assert!(
                matches!(
                    blobs.derived_exists(DerivedKind::Vision, &name).await,
                    Err(BlobsError::InvalidDerivedName)
                ),
                "exists {name:?}"
            );
            assert!(matches!(
                blobs
                    .put_derived_if_absent(DerivedKind::Vision, &name, Bytes::new())
                    .await,
                Err(BlobsError::InvalidDerivedName)
            ));
        }

        let longest = "a".repeat(super::MAX_DERIVED_NAME_BYTES);
        blobs
            .put_derived(
                DerivedKind::PagePreview,
                &longest,
                Bytes::from_static(b"ok"),
            )
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, &longest)
                .await
                .unwrap(),
            Some(b"ok".to_vec())
        );
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_streamed_uploads_promote_through_staging_and_never_replace_content() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            let storage = s3.s3_storage("neha", "stream");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            let payload: Vec<u8> = (0..3000).map(|index| (index % 251) as u8).collect();

            let stored = blobs
                .put_stream(stream_of(ok_chunks(&payload, 128)), 64 * 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(stored.sha256, neha::blob::digest(&payload));
            assert_eq!(stored.size, payload.len() as u64);
            assert_eq!(blobs.get(&stored.sha256).await.unwrap(), payload);
            {
                let objects = store.objects.lock().unwrap();
                assert_eq!(
                    objects.keys().cloned().collect::<Vec<_>>(),
                    [format!("stream/{}/{}", &stored.sha256[..2], stored.sha256)],
                    "only the content object remains after promotion"
                );
            }

            let duplicate = blobs
                .put_stream(stream_of(ok_chunks(&payload, 512)), 64 * 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(duplicate, stored);
            assert_eq!(
                store.objects.lock().unwrap().len(),
                1,
                "no staging object remains after a duplicate stream"
            );

            // Different bytes already sit under this digest; a streamed upload
            // reuses the existing object instead of replacing it.
            let seeded_key = format!("stream/{}/{}", &ABC[..2], ABC);
            store
                .objects
                .lock()
                .unwrap()
                .insert(seeded_key.clone(), b"seeded".to_vec());
            let saved = blobs
                .put_stream(stream_of(ok_chunks(b"abc", 2)), 1024)
                .await
                .unwrap();
            assert_eq!(saved.sha256, ABC);
            assert_eq!(
                store
                    .objects
                    .lock()
                    .unwrap()
                    .get(&seeded_key)
                    .map(Vec::as_slice),
                Some(b"seeded".as_slice())
            );
            assert_eq!(store.objects.lock().unwrap().len(), 2);

            let error = blobs
                .put_stream(stream_of(ok_chunks(b"too many bytes", 4)), 8)
                .await
                .unwrap_err();
            assert!(matches!(error, BlobsError::FileTooLarge), "{error}");
            let objects = store.objects.lock().unwrap();
            assert_eq!(objects.len(), 2, "an oversized stream stores nothing");
            assert!(
                objects.keys().all(|key| !key.contains("staging/")),
                "an oversized stream removes its staging object"
            );
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_streamed_upload_removes_staging_when_the_copy_fails() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            let storage = s3.s3_storage("neha", "copyfail");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            store.set_copy_failure(true);

            let error = blobs
                .put_stream(stream_of(ok_chunks(b"abc", 2)), 1024)
                .await
                .unwrap_err();

            assert!(matches!(error, BlobsError::Backend(_)), "{error}");
            let objects = store.objects.lock().unwrap();
            assert!(
                objects.is_empty(),
                "a failed promotion leaves neither content nor staging: {:?}",
                objects.keys().collect::<Vec<_>>()
            );
            store.set_copy_failure(false);
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn cancelling_a_stalled_remote_stream_aborts_and_deletes_staging() {
        use std::sync::Arc;
        use std::time::Duration;

        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-stream").await;
            let blobs = Arc::new(blobs);
            store.set_part_stall(true);
            let payload = vec![7_u8; super::S3_WRITE_CHUNK + 1];
            let upload = {
                let blobs = Arc::clone(&blobs);
                tokio::spawn(async move {
                    blobs
                        .put_stream(
                            stream_of(ok_chunks(&payload, super::S3_WRITE_CHUNK)),
                            64 * 1024 * 1024,
                        )
                        .await
                })
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.stall_hits() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the remote part upload reached the stall");

            upload.abort();
            assert!(upload.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.pending_uploads() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the drop guard aborts the pending multipart upload");

            assert_eq!(store.aborted_uploads(), 1);
            assert_eq!(store.pending_uploads(), 0);
            assert!(store.objects.lock().unwrap().is_empty());
            store.set_part_stall(false);
            store.release_stalled();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn cancelling_a_stalled_conditional_copy_fallback_aborts_its_upload() {
        use std::sync::Arc;
        use std::time::Duration;

        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-copy-fallback").await;
            let blobs = Arc::new(blobs);
            let staging = "staging/stream-fallback";
            blobs
                .operator
                .write(staging, vec![9_u8; super::S3_WRITE_CHUNK + 1])
                .await
                .unwrap();
            store.set_unsupported_copy(true);
            store.set_part_stall(true);
            let promote = {
                let blobs = Arc::clone(&blobs);
                tokio::spawn(async move { blobs.promote_staging(staging, "ab/target").await })
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.stall_hits() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the conditional-copy fallback reached its stalled part upload");

            promote.abort();
            assert!(promote.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.pending_uploads() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("dropping the fallback aborts its incomplete multipart upload");

            assert_eq!(store.pending_uploads(), 0);
            assert_eq!(store.aborted_uploads(), 1);
            assert!(
                !store.objects.lock().unwrap().contains_key("ab/target"),
                "the aborted fallback never publishes its content key"
            );
            store.set_part_stall(false);
            store.set_unsupported_copy(false);
            store.release_stalled();
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn cancelling_a_stalled_buffered_put_aborts_its_upload() {
        use std::sync::Arc;
        use std::time::Duration;

        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("cancel-buffered-put").await;
            let blobs = Arc::new(blobs);
            store.set_part_stall(true);
            let payload = bytes::Bytes::from(vec![5_u8; super::S3_WRITE_CHUNK + 1]);
            let put = {
                let blobs = Arc::clone(&blobs);
                tokio::spawn(async move { blobs.put(payload).await })
            };
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.stall_hits() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("the buffered put reached its stalled part upload");

            put.abort();
            assert!(put.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(10), async {
                while store.pending_uploads() != 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("dropping the buffered put aborts its incomplete multipart upload");

            assert_eq!(store.pending_uploads(), 0);
            assert_eq!(store.aborted_uploads(), 1);
            assert!(store.objects.lock().unwrap().is_empty());
            store.set_part_stall(false);
            store.release_stalled();
        });
    }

    #[test]
    fn cancelling_a_local_put_before_or_during_its_write_leaves_no_scratch() {
        test_s3::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let (root, blobs) = local_blobs(&dir);
            for _ in 0..16 {
                let payload = vec![3_u8; 256 * 1024];
                let put = blobs.put(bytes::Bytes::from(payload));
                drop(put);
                let scratch = root.join("tmp");
                let entries = std::fs::read_dir(&scratch)
                    .map(|entries| entries.count())
                    .unwrap_or(0);
                assert_eq!(entries, 0, "a dropped local put leaks no scratch file");
            }
        });
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_ranges_and_derived_objects_round_trip() {
        use crate::test_fake_s3::FakeS3;

        test_s3::block_on(async {
            let s3 = FakeS3::start().await;
            let store = s3.store().clone();
            s3.register_credentials("test", "test");
            let storage = s3.s3_storage("neha", "range");
            let dir = tempfile::tempdir().unwrap();
            let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
            let payload: Vec<u8> = (0..4096).map(|index| (index % 251) as u8).collect();
            let digest = blobs
                .put_stream(stream_of(ok_chunks(&payload, 257)), 64 * 1024 * 1024)
                .await
                .unwrap()
                .sha256;

            let BlobRange {
                total,
                start,
                length,
                mut stream,
            } = blobs.get_range_stream(&digest, 100..250).await.unwrap();
            assert_eq!((total, start, length), (4096, 100, 150));
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                bytes.extend_from_slice(&chunk.unwrap());
            }
            assert_eq!(bytes, payload[100..250]);
            let error = blobs
                .get_range_stream(&digest, 4096..4097)
                .await
                .err()
                .expect("a range past the end is refused");
            assert!(
                matches!(error, BlobsError::RangeNotSatisfiable { total: 4096 }),
                "{error}"
            );
            let missing = blobs
                .get_range_stream(&"00".repeat(32), 0..1)
                .await
                .err()
                .expect("a missing object is an error");
            assert!(missing.is_missing(), "{missing}");

            assert_eq!(
                blobs
                    .get_derived(DerivedKind::Vision, "x.jpg")
                    .await
                    .unwrap(),
                None
            );
            assert!(
                !blobs
                    .derived_exists(DerivedKind::Vision, "x.jpg")
                    .await
                    .unwrap()
            );
            blobs
                .put_derived(DerivedKind::Vision, "x.jpg", Bytes::from_static(b"one"))
                .await
                .unwrap();
            blobs
                .put_derived(DerivedKind::Vision, "x.jpg", Bytes::from_static(b"two"))
                .await
                .unwrap();
            assert_eq!(
                blobs
                    .get_derived(DerivedKind::Vision, "x.jpg")
                    .await
                    .unwrap(),
                Some(b"two".to_vec())
            );
            assert!(
                blobs
                    .derived_exists(DerivedKind::Vision, "x.jpg")
                    .await
                    .unwrap()
            );
            assert!(
                store
                    .objects
                    .lock()
                    .unwrap()
                    .contains_key("range/derived/vision/x.jpg")
            );
            blobs
                .put_derived_if_absent(
                    DerivedKind::Vision,
                    "first.jpg",
                    Bytes::from_static(b"first"),
                )
                .await
                .unwrap();
            blobs
                .put_derived_if_absent(
                    DerivedKind::Vision,
                    "first.jpg",
                    Bytes::from_static(b"second"),
                )
                .await
                .unwrap();
            assert_eq!(
                blobs
                    .get_derived(DerivedKind::Vision, "first.jpg")
                    .await
                    .unwrap(),
                Some(b"first".to_vec())
            );
            assert!(
                store
                    .objects
                    .lock()
                    .unwrap()
                    .contains_key("range/derived/vision/first.jpg")
            );
            assert!(matches!(
                blobs
                    .put_derived(DerivedKind::Vision, "../escape.jpg", Bytes::new())
                    .await,
                Err(BlobsError::InvalidDerivedName)
            ));
        });
    }

    /// Returns the entry names directly under one directory, sorted.
    fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn public_page_snapshots_round_trip_replace_and_delete_under_their_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);

        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>one</p>"))
            .await
            .unwrap();
        assert_eq!(
            blobs.get_public_page(ABC).await.unwrap(),
            Some(b"<p>one</p>".to_vec())
        );
        let object = root.join("public-pages").join(format!("{ABC}.html"));
        assert_eq!(std::fs::read(&object).unwrap(), b"<p>one</p>");

        // A republish replaces the snapshot in place; no second object and no
        // scratch file remains.
        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>two</p>"))
            .await
            .unwrap();
        assert_eq!(
            blobs.get_public_page(ABC).await.unwrap(),
            Some(b"<p>two</p>".to_vec())
        );
        assert_eq!(std::fs::read(&object).unwrap(), b"<p>two</p>");
        assert_eq!(
            entries(&root.join("public-pages")),
            [std::ffi::OsStr::new(&format!("{ABC}.html"))]
        );
        assert!(
            std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
            "a stored snapshot leaves no scratch file"
        );

        blobs.delete_public_page(ABC).await.unwrap();
        assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
        blobs.delete_public_page(ABC).await.unwrap();
    }

    #[tokio::test]
    async fn public_page_snapshots_refuse_other_hashes_and_oversized_bytes_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        for bad in [
            String::new(),
            "ab".to_owned(),
            "AB".repeat(32),
            "../x".to_owned(),
            format!("{ABC}/x"),
            format!("{ABC}.html"),
        ] {
            assert!(
                matches!(
                    blobs
                        .put_public_page(&bad, Bytes::from_static(b"html"))
                        .await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "put {bad:?}"
            );
            assert!(
                matches!(
                    blobs.get_public_page(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "get {bad:?}"
            );
            assert!(
                matches!(
                    blobs.delete_public_page(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "delete {bad:?}"
            );
        }
        let error = blobs
            .put_public_page(
                ABC,
                Bytes::from(vec![b'<'; super::MAX_PUBLIC_PAGE_BYTES + 1]),
            )
            .await
            .expect_err("an oversized snapshot is refused");
        assert!(
            matches!(error, BlobsError::PublicPageTooLarge) && error.is_too_large(),
            "{error}"
        );
        assert!(!error.is_unavailable());
        assert!(
            !root.join("public-pages").exists(),
            "a refused snapshot writes nothing"
        );

        // Exactly the limit is accepted.
        blobs
            .put_public_page(ABC, Bytes::from(vec![b'<'; super::MAX_PUBLIC_PAGE_BYTES]))
            .await
            .unwrap();
        assert_eq!(
            blobs
                .get_public_page(ABC)
                .await
                .unwrap()
                .map(|bytes| bytes.len()),
            Some(super::MAX_PUBLIC_PAGE_BYTES)
        );
    }

    #[tokio::test]
    async fn deleting_every_public_page_leaves_the_rest_of_the_store_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (_root, blobs) = local_blobs(&dir);
        blobs.put_slice(b"abc").await.unwrap();
        blobs
            .put_derived(
                DerivedKind::PagePreview,
                "abc.png",
                Bytes::from_static(b"png"),
            )
            .await
            .unwrap();
        blobs
            .put_public_page(ABC, Bytes::from_static(b"one"))
            .await
            .unwrap();
        let other = "00".repeat(32);
        blobs
            .put_public_page(&other, Bytes::from_static(b"two"))
            .await
            .unwrap();

        blobs.delete_all_public_pages().await.unwrap();

        assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
        assert_eq!(blobs.get_public_page(&other).await.unwrap(), None);
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "abc.png")
                .await
                .unwrap(),
            Some(b"png".to_vec())
        );
        // An empty prefix is already the requested state.
        blobs.delete_all_public_pages().await.unwrap();
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_public_page_snapshots_round_trip_and_the_sweep_spares_other_objects() {
        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("pages").await;
            blobs.put_slice(b"abc").await.unwrap();
            assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
            blobs
                .put_public_page(ABC, Bytes::from_static(b"one"))
                .await
                .unwrap();
            let other = "00".repeat(32);
            blobs
                .put_public_page(&other, Bytes::from_static(b"two"))
                .await
                .unwrap();
            // A republish replaces the one object instead of adding another.
            blobs
                .put_public_page(ABC, Bytes::from_static(b"three"))
                .await
                .unwrap();
            assert_eq!(
                blobs.get_public_page(ABC).await.unwrap(),
                Some(b"three".to_vec())
            );
            assert_eq!(
                store_keys(&store),
                [
                    format!("pages/{}/{}", &ABC[..2], ABC),
                    format!("pages/public-pages/{other}.html"),
                    format!("pages/public-pages/{ABC}.html"),
                ]
            );

            blobs.delete_public_page(&other).await.unwrap();
            assert_eq!(blobs.get_public_page(&other).await.unwrap(), None);
            blobs.delete_all_public_pages().await.unwrap();
            assert_eq!(blobs.get_public_page(ABC).await.unwrap(), None);
            assert_eq!(
                store_keys(&store),
                [format!("pages/{}/{}", &ABC[..2], ABC)],
                "the sweep removes only the public-pages prefix"
            );
            blobs.delete_all_public_pages().await.unwrap();
        });
    }

    #[tokio::test]
    async fn public_template_snapshots_round_trip_replace_and_delete_under_their_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let payload = br#"{"format":"neha-bot-template","version":1,"name":"Public"}"#;
        assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);

        blobs.put_public_template(ABC, payload).await.unwrap();
        assert_eq!(
            blobs.get_public_template(ABC).await.unwrap(),
            Some(payload.to_vec())
        );
        let object = root.join("public-templates").join(format!("{ABC}.json"));
        assert_eq!(std::fs::read(&object).unwrap(), payload);

        // Publishing again replaces the snapshot in place; no second object
        // and no scratch file remain.
        blobs
            .put_public_template(ABC, b"updated snapshot")
            .await
            .unwrap();
        assert_eq!(
            blobs.get_public_template(ABC).await.unwrap(),
            Some(b"updated snapshot".to_vec())
        );
        assert_eq!(std::fs::read(&object).unwrap(), b"updated snapshot");
        assert_eq!(
            entries(&root.join("public-templates")),
            [std::ffi::OsStr::new(&format!("{ABC}.json"))]
        );
        assert!(
            std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
            "a stored template snapshot leaves no scratch file"
        );

        blobs.delete_public_template(ABC).await.unwrap();
        assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
        blobs.delete_public_template(ABC).await.unwrap();
    }

    #[tokio::test]
    async fn public_template_snapshots_refuse_other_hashes_and_oversized_bytes_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        for bad in [
            String::new(),
            "ab".to_owned(),
            "AB".repeat(32),
            "../x".to_owned(),
            format!("{ABC}/x"),
            format!("{ABC}.json"),
        ] {
            assert!(
                matches!(
                    blobs.put_public_template(&bad, b"template").await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "put {bad:?}"
            );
            assert!(
                matches!(
                    blobs.get_public_template(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "get {bad:?}"
            );
            assert!(
                matches!(
                    blobs.delete_public_template(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "delete {bad:?}"
            );
        }
        let error = blobs
            .put_public_template(ABC, &vec![b'<'; super::MAX_PUBLIC_TEMPLATE_BYTES + 1])
            .await
            .expect_err("an oversized snapshot is refused");
        assert!(
            matches!(error, BlobsError::PublicTemplateTooLarge) && error.is_too_large(),
            "{error}"
        );
        assert!(!error.is_unavailable());
        assert!(
            !root.join("public-templates").exists(),
            "a refused snapshot writes nothing"
        );

        // Exactly the limit is accepted.
        let largest = vec![b'y'; super::MAX_PUBLIC_TEMPLATE_BYTES];
        blobs.put_public_template(ABC, &largest).await.unwrap();
        assert_eq!(
            blobs
                .get_public_template(ABC)
                .await
                .unwrap()
                .map(|bytes| bytes.len()),
            Some(super::MAX_PUBLIC_TEMPLATE_BYTES)
        );
    }

    #[tokio::test]
    async fn deleting_every_public_template_leaves_the_rest_of_the_store_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        blobs.put_slice(b"abc").await.unwrap();
        blobs
            .put_derived(
                DerivedKind::PagePreview,
                "abc.png",
                Bytes::from_static(b"png"),
            )
            .await
            .unwrap();
        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
            .await
            .unwrap();
        let digest = neha::blob::digest(b"bot template");
        blobs
            .put_bot_template(&digest, b"bot template")
            .await
            .unwrap();
        let other = "00".repeat(32);
        blobs.put_public_template(ABC, b"one").await.unwrap();
        blobs.put_public_template(&other, b"two").await.unwrap();

        blobs.delete_all_public_templates().await.unwrap();

        assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
        assert_eq!(blobs.get_public_template(&other).await.unwrap(), None);
        assert!(
            root.join("public-templates")
                .read_dir()
                .map_or(true, |mut entries| entries.next().is_none()),
            "the sweep removes every public template snapshot"
        );
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "abc.png")
                .await
                .unwrap(),
            Some(b"png".to_vec())
        );
        assert_eq!(
            blobs.get_public_page(ABC).await.unwrap(),
            Some(b"<p>page</p>".to_vec()),
            "the sweep leaves public Page snapshots alone"
        );
        assert_eq!(
            blobs.get_bot_template(&digest).await.unwrap(),
            Some(b"bot template".to_vec()),
            "the sweep leaves Bot template files alone"
        );
        // An empty prefix is already the requested state.
        blobs.delete_all_public_templates().await.unwrap();
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_public_template_snapshots_round_trip_and_the_sweep_spares_other_objects() {
        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("public-templates").await;
            blobs.put_slice(b"abc").await.unwrap();
            assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
            blobs.put_public_template(ABC, b"one").await.unwrap();
            let other = "00".repeat(32);
            blobs.put_public_template(&other, b"two").await.unwrap();
            blobs
                .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
                .await
                .unwrap();
            // Republishing replaces the one object instead of adding another.
            blobs.put_public_template(ABC, b"three").await.unwrap();
            assert_eq!(
                blobs.get_public_template(ABC).await.unwrap(),
                Some(b"three".to_vec())
            );
            let mut expected = vec![
                format!("public-templates/{}/{}", &ABC[..2], ABC),
                format!("public-templates/public-pages/{ABC}.html"),
                format!("public-templates/public-templates/{other}.json"),
                format!("public-templates/public-templates/{ABC}.json"),
            ];
            expected.sort();
            assert_eq!(store_keys(&store), expected);

            blobs.delete_public_template(&other).await.unwrap();
            assert_eq!(blobs.get_public_template(&other).await.unwrap(), None);
            blobs.delete_all_public_templates().await.unwrap();
            assert_eq!(blobs.get_public_template(ABC).await.unwrap(), None);
            let mut remaining = vec![
                format!("public-templates/{}/{}", &ABC[..2], ABC),
                format!("public-templates/public-pages/{ABC}.html"),
            ];
            remaining.sort();
            assert_eq!(
                store_keys(&store),
                remaining,
                "the sweep removes only the public-templates prefix"
            );
            blobs.delete_all_public_templates().await.unwrap();
        });
    }

    #[tokio::test]
    async fn bot_template_files_round_trip_under_their_prefix_and_verify_their_digest() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        let payload = b"{\"format\":\"neha-bot-template\"}";
        let digest = neha::blob::digest(payload);
        assert_eq!(blobs.get_bot_template(&digest).await.unwrap(), None);

        blobs.put_bot_template(&digest, payload).await.unwrap();
        assert_eq!(
            blobs.get_bot_template(&digest).await.unwrap(),
            Some(payload.to_vec())
        );
        let object = root.join("bot-templates").join(format!("{digest}.json"));
        assert_eq!(std::fs::read(&object).unwrap(), payload);
        // Storing the same bytes under their digest is idempotent and leaves
        // no scratch file.
        blobs.put_bot_template(&digest, payload).await.unwrap();
        assert_eq!(
            entries(&root.join("bot-templates")),
            [std::ffi::OsStr::new(&format!("{digest}.json"))]
        );
        assert!(
            std::fs::read_dir(root.join("tmp")).map_or(true, |mut names| names.next().is_none()),
            "a stored template leaves no scratch file"
        );

        // A valid digest with different bytes is refused before anything is
        // written: content addressing is what makes the object immutable.
        let other = neha::blob::digest(b"one template");
        let error = blobs
            .put_bot_template(&other, b"another template")
            .await
            .unwrap_err();
        assert!(
            matches!(error, BlobsError::BotTemplateDigestMismatch),
            "{error}"
        );
        assert!(!error.is_unavailable());
        assert!(!error.is_too_large());
        assert_eq!(blobs.get_bot_template(&other).await.unwrap(), None);

        blobs.delete_bot_template(&digest).await.unwrap();
        assert_eq!(blobs.get_bot_template(&digest).await.unwrap(), None);
        blobs.delete_bot_template(&digest).await.unwrap();
    }

    #[tokio::test]
    async fn bot_template_files_refuse_malformed_digests_and_oversized_bytes_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        for bad in [
            String::new(),
            "ab".to_owned(),
            "AB".repeat(32),
            "../x".to_owned(),
            format!("{ABC}/x"),
            format!("{ABC}.json"),
        ] {
            assert!(
                matches!(
                    blobs.put_bot_template(&bad, b"template").await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "put {bad:?}"
            );
            assert!(
                matches!(
                    blobs.get_bot_template(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "get {bad:?}"
            );
            assert!(
                matches!(
                    blobs.delete_bot_template(&bad).await,
                    Err(BlobsError::MalformedDigest(_))
                ),
                "delete {bad:?}"
            );
        }

        let oversized = vec![b'x'; super::MAX_BOT_TEMPLATE_BYTES + 1];
        let digest = neha::blob::digest(&oversized);
        let error = blobs
            .put_bot_template(&digest, &oversized)
            .await
            .expect_err("an oversized template is refused");
        assert!(
            matches!(error, BlobsError::BotTemplateTooLarge) && error.is_too_large(),
            "{error}"
        );
        assert!(!error.is_unavailable());
        assert!(
            !root.join("bot-templates").exists(),
            "a refused template writes nothing"
        );

        // Exactly the limit is accepted.
        let largest = vec![b'y'; super::MAX_BOT_TEMPLATE_BYTES];
        let digest = neha::blob::digest(&largest);
        blobs.put_bot_template(&digest, &largest).await.unwrap();
        assert_eq!(
            blobs
                .get_bot_template(&digest)
                .await
                .unwrap()
                .map(|bytes| bytes.len()),
            Some(super::MAX_BOT_TEMPLATE_BYTES)
        );
    }

    #[tokio::test]
    async fn deleting_every_bot_template_leaves_the_rest_of_the_store_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (root, blobs) = local_blobs(&dir);
        blobs.put_slice(b"abc").await.unwrap();
        blobs
            .put_derived(
                DerivedKind::PagePreview,
                "abc.png",
                Bytes::from_static(b"png"),
            )
            .await
            .unwrap();
        blobs
            .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
            .await
            .unwrap();
        let one = neha::blob::digest(b"one");
        let two = neha::blob::digest(b"two");
        blobs.put_bot_template(&one, b"one").await.unwrap();
        blobs.put_bot_template(&two, b"two").await.unwrap();

        blobs.delete_all_bot_templates().await.unwrap();

        assert_eq!(blobs.get_bot_template(&one).await.unwrap(), None);
        assert_eq!(blobs.get_bot_template(&two).await.unwrap(), None);
        assert!(
            root.join("bot-templates")
                .read_dir()
                .map_or(true, |mut entries| entries.next().is_none()),
            "the sweep removes every template object"
        );
        assert_eq!(blobs.get(ABC).await.unwrap(), b"abc");
        assert_eq!(
            blobs
                .get_derived(DerivedKind::PagePreview, "abc.png")
                .await
                .unwrap(),
            Some(b"png".to_vec())
        );
        assert_eq!(
            blobs.get_public_page(ABC).await.unwrap(),
            Some(b"<p>page</p>".to_vec()),
            "the sweep leaves public Page snapshots alone"
        );
        // An empty prefix is already the requested state.
        blobs.delete_all_bot_templates().await.unwrap();
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn s3_bot_template_files_round_trip_and_the_sweep_spares_other_objects() {
        test_s3::block_on(async {
            let (_dir, blobs, _s3, store) = fake_s3_blobs("templates").await;
            blobs.put_slice(b"abc").await.unwrap();
            assert_eq!(blobs.get_bot_template(ABC).await.unwrap(), None);
            assert!(matches!(
                blobs.put_bot_template(ABC, b"wrong bytes").await,
                Err(BlobsError::BotTemplateDigestMismatch)
            ));
            blobs
                .put_public_page(ABC, Bytes::from_static(b"<p>page</p>"))
                .await
                .unwrap();
            blobs.put_bot_template(ABC, b"abc").await.unwrap();
            let other = neha::blob::digest(b"other template");
            blobs
                .put_bot_template(&other, b"other template")
                .await
                .unwrap();
            assert_eq!(
                blobs.get_bot_template(ABC).await.unwrap(),
                Some(b"abc".to_vec())
            );
            assert_eq!(
                blobs.get_bot_template(&other).await.unwrap(),
                Some(b"other template".to_vec())
            );
            let mut expected = vec![
                format!("templates/{}/{}", &ABC[..2], ABC),
                format!("templates/bot-templates/{other}.json"),
                format!("templates/bot-templates/{ABC}.json"),
                format!("templates/public-pages/{ABC}.html"),
            ];
            expected.sort();
            assert_eq!(store_keys(&store), expected);

            blobs.delete_bot_template(&other).await.unwrap();
            assert_eq!(blobs.get_bot_template(&other).await.unwrap(), None);
            blobs.delete_all_bot_templates().await.unwrap();
            assert_eq!(blobs.get_bot_template(ABC).await.unwrap(), None);
            let mut expected = vec![
                format!("templates/{}/{}", &ABC[..2], ABC),
                format!("templates/public-pages/{ABC}.html"),
            ];
            expected.sort();
            assert_eq!(
                store_keys(&store),
                expected,
                "the sweep removes only the bot-templates prefix"
            );
            blobs.delete_all_bot_templates().await.unwrap();
        });
    }

    /// Opens a store on a fresh fake S3 with its own prefix.
    #[cfg(feature = "test-support")]
    async fn fake_s3_blobs(
        prefix: &str,
    ) -> (
        tempfile::TempDir,
        Blobs,
        crate::test_fake_s3::FakeS3,
        crate::test_fake_s3::FakeStore,
    ) {
        use crate::test_fake_s3::FakeS3;

        let s3 = FakeS3::start().await;
        s3.register_credentials("test", "test");
        let storage = s3.s3_storage("neha", prefix);
        let dir = tempfile::tempdir().unwrap();
        let blobs = Blobs::open(&local_blobs_dir(&dir), &Storage::S3(storage)).unwrap();
        let store = s3.store().clone();

        (dir, blobs, s3, store)
    }

    /// Returns every object key of one fake store, sorted.
    #[cfg(feature = "test-support")]
    fn store_keys(store: &crate::test_fake_s3::FakeStore) -> Vec<String> {
        let mut keys: Vec<String> = store.objects.lock().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    }
}
