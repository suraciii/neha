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

mod keys;
mod local;
mod s3;
mod s3_multipart;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use neha::blob::digest;
use neha::config::{S3Storage, Storage};
use neha::id::Id;
use opendal::{ErrorKind, FuturesBytesStream, Operator};
use thiserror::Error;

pub use self::keys::{
    BOT_TEMPLATES_PREFIX, DerivedKind, MAX_BOT_TEMPLATE_BYTES, MAX_PLUGIN_ARCHIVE_BYTES,
    MAX_PUBLIC_PAGE_BYTES, MAX_PUBLIC_TEMP_CHAT_BYTES, MAX_PUBLIC_TEMPLATE_BYTES,
    PUBLIC_TEMP_CHATS_PREFIX, PUBLIC_TEMPLATES_PREFIX, WORKSPACE_ARCHIVE_PRESIGN_TTL,
    archive_nonce_from_id, new_workspace_archive_nonce, worker_archive_key_generation,
    workspace_archive_key,
};
#[cfg(test)]
pub(crate) use self::s3::has_test_s3_overrides_for_endpoint;
#[cfg(any(test, feature = "test-support"))]
pub use self::s3::{
    clear_test_s3_overrides_for_endpoint, set_test_s3_credentials_for_endpoint,
    set_test_s3_timeout_for_endpoint, test_s3,
};

#[cfg(test)]
use self::keys::MAX_DERIVED_NAME_BYTES;
#[cfg(test)]
use self::s3::S3_WRITE_CHUNK;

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

/// One part S3 reports as uploaded to an in-progress multipart upload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UploadedPart {
    /// The S3 part number, starting at 1.
    pub part_number: u32,
    /// The store-reported ETag, exactly as S3 quoted it.
    pub etag: String,
    /// How many bytes the part holds.
    pub size: u64,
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
    Remote {
        /// The signed multipart client; absent when the store was opened
        /// without a usable credential chain.
        multipart: Option<Arc<s3_multipart::S3MultipartClient>>,
    },
}

impl Blobs {
    /// Opens the store the configuration names.
    ///
    /// A local store keeps its objects under `blobs_dir`; callers pass the
    /// Space's blob root (`Home::blobs_dir`) and must hold single-writer
    /// ownership of that directory, because opening clears any leftover
    /// scratch files under `tmp/`. An S3 store ignores the directory.
    pub fn open(blobs_dir: &Path, storage: &Storage) -> Result<Self, BlobsError> {
        match storage {
            Storage::Local => {
                let root = blobs_dir.to_path_buf();
                let scratch = root.join("tmp");
                // A scratch file belongs to a write that never finished: a
                // complete blob is published before the record names it.
                let _ = std::fs::remove_dir_all(&scratch);
                let operator = local::local_operator(&root)?;
                Ok(Self {
                    operator,
                    backend: Backend::Local { root, scratch },
                    #[cfg(feature = "test-support")]
                    put_pause: std::sync::Mutex::new(None),
                })
            }
            Storage::S3(storage) => {
                let operator = s3::s3_operator(storage)?;
                let multipart = s3::multipart_client(storage)?;
                Ok(Self {
                    operator,
                    backend: Backend::Remote {
                        multipart: Some(Arc::new(multipart)),
                    },
                    #[cfg(feature = "test-support")]
                    put_pause: std::sync::Mutex::new(None),
                })
            }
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

        s3::check_operator(&self.operator).await
    }

    /// Checks a deployment store before any Space home exists.
    pub async fn check_storage(storage: &Storage) -> Result<(), BlobsError> {
        match storage {
            Storage::Local => Ok(()),
            Storage::S3(storage) => s3::check_operator(&s3::s3_operator(storage)?).await,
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
        s3::install_http_transport();
        let builder = s3::s3_builder(storage)
            .access_key_id(access_key)
            .secret_access_key(secret_key);
        let operator = Operator::new(builder).map_err(BlobsError::Open)?;
        let operator = s3::with_s3_transport(operator);
        let multipart = s3::multipart_client_with_credentials(storage, access_key, secret_key)?;

        Ok(Self {
            operator,
            backend: Backend::Remote {
                multipart: Some(Arc::new(multipart)),
            },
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
        s3::install_http_transport();
        let builder = s3::s3_builder(storage)
            .disable_config_load()
            .disable_ec2_metadata();
        let operator = Operator::new(builder).map_err(BlobsError::Open)?;
        let operator = s3::with_s3_transport(operator);

        Ok(Self {
            operator,
            // This constructor deliberately disables the credential chain, so
            // it must not offer a signer for multipart requests either.
            backend: Backend::Remote { multipart: None },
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
        let key = keys::key(&sha256)?;
        #[cfg(feature = "test-support")]
        self.pause_for_test().await;
        self.put_immutable(&key, bytes).await?;

        Ok(sha256)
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
    /// staging object and promotes it to the content key when absent, so an
    /// object that already exists is reused and never replaced.
    pub async fn put_stream<S>(&self, stream: S, max_bytes: u64) -> Result<StoredBlob, BlobsError>
    where
        S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
    {
        #[cfg(feature = "test-support")]
        self.pause_for_test().await;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local::local_put_stream(root, scratch, stream, max_bytes).await
            }
            Backend::Remote { .. } => {
                s3::put_stream_remote(&self.operator, stream, max_bytes).await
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
    /// `plugins/<digest>.tar.gz` on both backends. An identical archive is
    /// reused, and different bytes under the same package digest fail closed
    /// with [`BlobsError::ObjectConflict`]. The local backend publishes via a
    /// hard link so an existing object is atomically never replaced; the remote
    /// S3 backend checks existence with `stat`, then performs an unconditional
    /// PUT followed by a post-write read-back so an already-present object is
    /// never replaced and a conflicting concurrent upload race fails closed
    /// with [`BlobsError::ObjectConflict`].
    pub async fn put_plugin_archive(&self, digest: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        check_plugin_archive_size(bytes.len() as u64)?;
        let key = keys::plugin_key(digest)?;
        match &self.backend {
            Backend::Local { root, scratch } => {
                local::local_put(root, scratch, &key, bytes).await?;
                let stored =
                    local::read_local_bounded(&root.join(&key), MAX_PLUGIN_ARCHIVE_BYTES, || {
                        BlobsError::PluginArchiveTooLarge
                    })
                    .await?;
                if stored != bytes {
                    return Err(BlobsError::ObjectConflict);
                }
            }
            Backend::Remote { .. } => match self.operator.stat(&key).await {
                Ok(_) => {
                    self.verify_existing_plugin_archive(&key, bytes).await?;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    s3::write_remote(&self.operator, &key, Bytes::copy_from_slice(bytes))
                        .await
                        .map_err(BlobsError::Backend)?;
                    // A concurrent writer can commit different bytes under the
                    // same named key between the stat and this write; read the
                    // stored object back so the conflict fails closed like the
                    // local backend's post-write read.
                    self.verify_existing_plugin_archive(&key, bytes).await?;
                }
                Err(error) => return Err(BlobsError::Backend(error)),
            },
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
        let key = keys::public_page_key(token_hash)?;
        self.put_replace("public-page", &key, bytes).await
    }

    /// Reads one public Page snapshot, answering `Ok(None)` when it is absent.
    pub async fn get_public_page(&self, token_hash: &str) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = keys::public_page_key(token_hash)?;
        self.read_optional_bounded(&key, MAX_PUBLIC_PAGE_BYTES as u64, || {
            BlobsError::PublicPageTooLarge
        })
        .await
    }

    /// Deletes one public Page snapshot. An already absent object is the
    /// requested state.
    pub async fn delete_public_page(&self, token_hash: &str) -> Result<(), BlobsError> {
        let key = keys::public_page_key(token_hash)?;
        self.delete_if_present(&key).await
    }

    /// Removes every public Page snapshot under `public-pages/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_public_pages(&self) -> Result<(), BlobsError> {
        self.delete_prefix_entries(keys::PUBLIC_PAGES_PREFIX).await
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
        let key = keys::public_template_key(token_hash)?;
        self.put_replace("public-template", &key, Bytes::copy_from_slice(bytes))
            .await
    }

    /// Reads one public Bot template snapshot, answering `Ok(None)` when it is
    /// absent.
    pub async fn get_public_template(
        &self,
        token_hash: &str,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = keys::public_template_key(token_hash)?;
        self.read_optional_bounded(&key, MAX_PUBLIC_TEMPLATE_BYTES as u64, || {
            BlobsError::PublicTemplateTooLarge
        })
        .await
    }

    /// Deletes one public Bot template snapshot. An already absent object is
    /// the requested state.
    pub async fn delete_public_template(&self, token_hash: &str) -> Result<(), BlobsError> {
        let key = keys::public_template_key(token_hash)?;
        self.delete_if_present(&key).await
    }

    /// Removes every public Bot template snapshot under `public-templates/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_public_templates(&self) -> Result<(), BlobsError> {
        self.delete_prefix_entries(PUBLIC_TEMPLATES_PREFIX).await
    }

    /// Stores or replaces one temporary Bot chat link pointer under its token hash.
    pub async fn put_public_temp_chat(
        &self,
        token_hash: &str,
        bytes: &[u8],
    ) -> Result<(), BlobsError> {
        if bytes.len() > MAX_PUBLIC_TEMP_CHAT_BYTES {
            return Err(BlobsError::PublicTemplateTooLarge);
        }
        let key = keys::public_temp_chat_key(token_hash)?;
        self.put_replace("public-temp-chat", &key, Bytes::copy_from_slice(bytes))
            .await
    }

    /// Reads one temporary Bot chat link pointer, answering `Ok(None)` when absent.
    pub async fn get_public_temp_chat(
        &self,
        token_hash: &str,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = keys::public_temp_chat_key(token_hash)?;
        self.read_optional_bounded(&key, MAX_PUBLIC_TEMP_CHAT_BYTES as u64, || {
            BlobsError::PublicTemplateTooLarge
        })
        .await
    }

    /// Deletes one temporary Bot chat link pointer. An already absent object is
    /// the requested state.
    pub async fn delete_public_temp_chat(&self, token_hash: &str) -> Result<(), BlobsError> {
        let key = keys::public_temp_chat_key(token_hash)?;
        self.delete_if_present(&key).await
    }

    /// Removes every temporary Bot chat link pointer under `public-temp-chats/`.
    pub async fn delete_all_public_temp_chats(&self) -> Result<(), BlobsError> {
        self.delete_prefix_entries(PUBLIC_TEMP_CHATS_PREFIX).await
    }

    /// Stores one Bot template file under the digest of its bytes.
    ///
    /// The object is `bot-templates/<digest>.json`: content-addressed by the
    /// file's SHA-256, so one digest always names the same bytes. The digest
    /// must be 64 lowercase hex matching `sha256(bytes)` and the bytes at most
    /// [`MAX_BOT_TEMPLATE_BYTES`]; both are checked before the store is
    /// touched. Like content-addressed Files, neither backend replaces an
    /// existing object under the same digest.
    pub async fn put_bot_template(&self, digest: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        let key = keys::bot_template_key(digest)?;
        if bytes.len() > MAX_BOT_TEMPLATE_BYTES {
            return Err(BlobsError::BotTemplateTooLarge);
        }
        if neha::blob::digest(bytes) != digest {
            return Err(BlobsError::BotTemplateDigestMismatch);
        }
        self.put_immutable(&key, Bytes::copy_from_slice(bytes))
            .await
    }

    /// Reads one Bot template file, answering `Ok(None)` when it is absent.
    pub async fn get_bot_template(&self, digest: &str) -> Result<Option<Vec<u8>>, BlobsError> {
        let key = keys::bot_template_key(digest)?;
        self.read_optional_bounded(&key, MAX_BOT_TEMPLATE_BYTES as u64, || {
            BlobsError::BotTemplateTooLarge
        })
        .await
    }

    /// Deletes one Bot template file. An already absent object is the
    /// requested state.
    pub async fn delete_bot_template(&self, digest: &str) -> Result<(), BlobsError> {
        let key = keys::bot_template_key(digest)?;
        self.delete_if_present(&key).await
    }

    /// Removes every Bot template file under `bot-templates/`.
    ///
    /// Each object is listed and deleted on its own, so the sweep works the
    /// same on every S3-compatible store. Nothing outside the prefix is
    /// touched, and an empty prefix is already the requested state.
    pub async fn delete_all_bot_templates(&self) -> Result<(), BlobsError> {
        self.delete_prefix_entries(BOT_TEMPLATES_PREFIX).await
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
        let key = keys::archive_key(key)?;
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

    /// Returns whether this store can sign S3 multipart archive uploads.
    ///
    /// A local store, or one opened without a usable credential chain, answers
    /// `false`; callers then keep the single presigned `PUT` path.
    pub fn supports_multipart(&self) -> bool {
        matches!(self.backend, Backend::Remote { multipart: Some(_) })
    }

    /// Starts one multipart upload for a Workspace archive.
    pub async fn create_multipart_upload(&self, key: &str) -> Result<String, BlobsError> {
        let key = keys::archive_key(key)?;
        let client = self.multipart_client()?;
        client.create_multipart_upload(key).await
    }

    /// Signs one part `PUT` for a Workspace archive transfer Job.
    pub async fn presign_upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u32,
        expire: Duration,
    ) -> Result<PresignedTransfer, BlobsError> {
        let key = keys::archive_key(key)?;
        let client = self.multipart_client()?;
        client
            .presign_upload_part(key, upload_id, part_number, expire)
            .await
    }

    /// Lists every part uploaded to one multipart upload, following
    /// pagination.
    pub async fn list_parts(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<Vec<UploadedPart>, BlobsError> {
        let key = keys::archive_key(key)?;
        let client = self.multipart_client()?;
        client.list_parts(key, upload_id).await
    }

    /// Completes one multipart upload with the listed parts.
    pub async fn complete_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
        parts: &[UploadedPart],
    ) -> Result<(), BlobsError> {
        let key = keys::archive_key(key)?;
        let client = self.multipart_client()?;
        client
            .complete_multipart_upload(key, upload_id, parts)
            .await
    }

    /// Aborts one multipart upload. An upload already absent from the store is
    /// the requested state.
    pub async fn abort_multipart_upload(
        &self,
        key: &str,
        upload_id: &str,
    ) -> Result<(), BlobsError> {
        let key = keys::archive_key(key)?;
        let client = self.multipart_client()?;
        client.abort_multipart_upload(key, upload_id).await
    }

    fn multipart_client(&self) -> Result<&s3_multipart::S3MultipartClient, BlobsError> {
        match &self.backend {
            Backend::Remote {
                multipart: Some(client),
            } => Ok(client),
            _ => Err(BlobsError::MultipartUnsupported),
        }
    }

    /// Returns the stored length of one Workspace archive object.
    ///
    /// A missing object is [`BlobsError::ArchiveMissing`], distinct from a
    /// store outage, so archive verification fails closed without retrying the
    /// PVC deletion.
    pub async fn workspace_archive_head(&self, key: &str) -> Result<u64, BlobsError> {
        let key = keys::archive_key(key)?;
        match self.operator.stat(key).await {
            Ok(metadata) => Ok(metadata.content_length()),
            Err(error) if error.kind() == ErrorKind::NotFound => Err(BlobsError::ArchiveMissing),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes one Workspace archive object. An already absent object is the
    /// requested state.
    pub async fn delete_workspace_archive(&self, key: &str) -> Result<(), BlobsError> {
        let key = keys::archive_key(key)?;
        self.delete_if_present(key).await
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
            .list_with(keys::WORKSPACES_PREFIX)
            .recursive(true)
            .await
            .map_err(BlobsError::Backend)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.metadata().is_file())
            .filter_map(|entry| {
                let key = entry.path().trim_start_matches('/').to_owned();
                worker_archive_key_generation(&key)?;
                Some(ListedArchiveObject {
                    key,
                    last_modified_micros: last_modified_micros(entry.metadata()),
                })
            })
            .collect())
    }

    /// Reads one installed Plugin archive under its package digest.
    pub async fn get_plugin_archive(&self, digest: &str) -> Result<Vec<u8>, BlobsError> {
        let key = keys::plugin_key(digest)?;
        self.read_bounded(
            &key,
            MAX_PLUGIN_ARCHIVE_BYTES,
            || BlobsError::PluginArchiveTooLarge,
            Some(|| BlobsError::PluginArchiveIncomplete),
        )
        .await
    }

    /// Reads the bytes stored under one digest of the record.
    pub async fn get(&self, sha256: &str) -> Result<Vec<u8>, BlobsError> {
        self.operator
            .read(&keys::key(sha256)?)
            .await
            .map(|buffer| buffer.to_vec())
            .map_err(BlobsError::Backend)
    }

    /// Opens one File's bytes for a streaming response.
    pub async fn get_stream(&self, sha256: &str) -> Result<BlobStream, BlobsError> {
        let total = self.size(sha256).await?;
        self.open_stream_with_size(sha256, total).await
    }

    /// Opens one File's bytes for a streaming response using a stored length
    /// already retrieved via [`Self::size`], avoiding a second `HEAD` request.
    pub async fn open_stream_with_size(
        &self,
        sha256: &str,
        total: u64,
    ) -> Result<BlobStream, BlobsError> {
        let key = keys::key(sha256)?;
        if total == 0 {
            return Ok(BlobStream::Empty);
        }
        let stream = self.open_bytes_stream(&key, total, 0..total).await?;

        Ok(BlobStream::Read {
            length: total,
            stream,
        })
    }

    /// Returns the stored length of one blob without reading its bytes.
    pub async fn size(&self, sha256: &str) -> Result<u64, BlobsError> {
        let key = keys::key(sha256)?;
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
        let total = self.size(sha256).await?;
        self.open_range_with_size(sha256, total, range).await
    }

    /// Opens an exact byte range of one File's bytes using a total length
    /// already retrieved via [`Self::size`], avoiding a second `HEAD` request.
    pub async fn open_range_with_size(
        &self,
        sha256: &str,
        total: u64,
        range: std::ops::Range<u64>,
    ) -> Result<BlobRange, BlobsError> {
        let key = keys::key(sha256)?;
        if range.start >= range.end || range.start >= total || range.end > total {
            return Err(BlobsError::RangeNotSatisfiable { total });
        }
        let start = range.start;
        let length = range.end - range.start;
        let stream = self.open_bytes_stream(&key, total, range).await?;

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
        let key = keys::derived_key(kind, name)?;
        self.put_replace("derived", &key, bytes).await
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
        let key = keys::derived_key(kind, name)?;
        self.put_immutable(&key, bytes).await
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
        let key = keys::derived_key(kind, name)?;
        match self.operator.read(&key).await {
            Ok(buffer) => Ok(Some(buffer.to_vec())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Returns whether one derived object exists, without reading its bytes.
    pub async fn derived_exists(&self, kind: DerivedKind, name: &str) -> Result<bool, BlobsError> {
        let key = keys::derived_key(kind, name)?;
        match self.operator.stat(&key).await {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    /// Deletes rebuildable derived objects of one `kind` whose store-reported
    /// last-modified time is at or before `cutoff_micros` (Unix microseconds).
    ///
    /// Age comes from the store's last-modified time (filesystem `mtime` for a
    /// local store), never access time; an object without a usable timestamp is
    /// left alone. One call examines at most `max_objects` objects and deletes at
    /// most that many. `cursor` is the last key the previous call examined: the
    /// pass resumes after it, so a prefix larger than the bound is swept over
    /// successive calls instead of examining only its first page every time.
    /// Reaching the end of the prefix clears `cursor` so the next call starts
    /// over. Returns how many objects were deleted.
    pub async fn prune_derived_older_than(
        &self,
        kind: DerivedKind,
        cutoff_micros: i64,
        max_objects: usize,
        cursor: &mut Option<String>,
    ) -> Result<usize, BlobsError> {
        if max_objects == 0 {
            return Ok(0);
        }
        let prefix = kind.prefix();
        let mut lister = self
            .operator
            .lister_with(prefix)
            .recursive(true)
            .limit(max_objects)
            .start_after(cursor.as_deref().unwrap_or(prefix))
            .await
            .map_err(BlobsError::Backend)?;
        let mut scanned = 0_usize;
        let mut deleted = 0_usize;
        while scanned < max_objects {
            let Some(entry) = lister.next().await else {
                *cursor = None;
                return Ok(deleted);
            };
            let entry = entry.map_err(BlobsError::Backend)?;
            if !entry.metadata().is_file() {
                continue;
            }
            let key = entry.path().trim_start_matches('/').to_owned();
            scanned += 1;
            let old = last_modified_micros(entry.metadata())
                .is_some_and(|modified| modified <= cutoff_micros);
            if old {
                match self.delete_if_present(&key).await {
                    Ok(()) => deleted += 1,
                    Err(error) => {
                        *cursor = Some(key.clone());
                        return Err(error);
                    }
                }
            }
            // Remember the last examined object, including an undeleted one,
            // so a failed delete or a page of fresh objects cannot pin later
            // passes to the same page.
            *cursor = Some(key);
        }
        Ok(deleted)
    }

    /// Stores bytes under a digest they need not hash to.
    ///
    /// A test uses this to stand in for a Blob store that answered with the
    /// wrong bytes under a recorded digest. Production writes always name the
    /// bytes by their own digest.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub async fn put_unchecked(&self, sha256: &str, bytes: &[u8]) -> Result<(), BlobsError> {
        let key = keys::key(sha256)?;
        match &self.backend {
            Backend::Local { root, scratch } => local::local_put(root, scratch, &key, bytes).await,
            Backend::Remote { .. } => self
                .operator
                .write(&key, bytes.to_vec())
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    async fn verify_existing_plugin_archive(
        &self,
        key: &str,
        bytes: &[u8],
    ) -> Result<(), BlobsError> {
        let stored = self
            .read_remote_bounded(
                key,
                MAX_PLUGIN_ARCHIVE_BYTES,
                || BlobsError::PluginArchiveTooLarge,
                Some(|| BlobsError::PluginArchiveIncomplete),
            )
            .await?;
        if stored != bytes {
            return Err(BlobsError::ObjectConflict);
        }
        Ok(())
    }

    async fn put_immutable(&self, key: &str, bytes: Bytes) -> Result<(), BlobsError> {
        match &self.backend {
            Backend::Local { root, scratch } => local::local_put(root, scratch, key, &bytes).await,
            Backend::Remote { .. } => match self.operator.stat(key).await {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    s3::write_remote(&self.operator, key, bytes)
                        .await
                        .map_err(BlobsError::Backend)
                }
                Err(error) => Err(BlobsError::Backend(error)),
            },
        }
    }

    async fn put_replace(&self, label: &str, key: &str, bytes: Bytes) -> Result<(), BlobsError> {
        match &self.backend {
            Backend::Local { root, scratch } => {
                local::local_replace(root, scratch, label, key, &bytes).await
            }
            Backend::Remote { .. } => self
                .operator
                .write(key, bytes)
                .await
                .map(|_| ())
                .map_err(BlobsError::Backend),
        }
    }

    async fn delete_if_present(&self, key: &str) -> Result<(), BlobsError> {
        match self.operator.delete(key).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(BlobsError::Backend(error)),
        }
    }

    async fn delete_prefix_entries(&self, prefix: &str) -> Result<(), BlobsError> {
        let entries = self
            .operator
            .list_with(prefix)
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

    async fn open_bytes_stream(
        &self,
        key: &str,
        total: u64,
        range: std::ops::Range<u64>,
    ) -> Result<FuturesBytesStream, BlobsError> {
        let mut stream = self
            .operator
            .reader_with(key)
            .content_length_hint(total)
            .await
            .map_err(BlobsError::Backend)?
            .into_bytes_stream(range)
            .await
            .map_err(BlobsError::Backend)?;
        // The stream is lazy: open the GET before the handler commits its
        // response headers, so an S3 object missing or unavailable at GET still
        // maps to the same API error as a buffered read. A backend that opens
        // lazily relies on the stat above for the same guarantee.
        if let Err(error) = stream.metadata().await
            && error.kind() != ErrorKind::Unsupported
        {
            return Err(BlobsError::Backend(error));
        }

        Ok(stream)
    }

    async fn read_optional_bounded(
        &self,
        key: &str,
        limit: u64,
        too_large: fn() -> BlobsError,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        match &self.backend {
            Backend::Local { root, .. } => {
                match local::read_local_bounded(&root.join(key), limit, too_large).await {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(error) if error.is_missing() => Ok(None),
                    Err(error) => Err(error),
                }
            }
            Backend::Remote { .. } => self.read_remote_atomic_bounded(key, limit, too_large).await,
        }
    }

    async fn read_bounded(
        &self,
        key: &str,
        limit: u64,
        too_large: fn() -> BlobsError,
        incomplete: Option<fn() -> BlobsError>,
    ) -> Result<Vec<u8>, BlobsError> {
        match &self.backend {
            Backend::Local { root, .. } => {
                local::read_local_bounded(&root.join(key), limit, too_large).await
            }
            Backend::Remote { .. } => {
                self.read_remote_bounded(key, limit, too_large, incomplete)
                    .await
            }
        }
    }

    /// Reads one remote object in a single atomic `GET`, stopping before
    /// buffering more than `limit` bytes.
    ///
    /// Using one `GET` instead of `HEAD` + ranged `GET` avoids a second round
    /// trip and eliminates the TOCTOU window on mutable snapshots (such as
    /// `public-pages/` and `public-templates/`) replaced in place.
    async fn read_remote_atomic_bounded(
        &self,
        key: &str,
        limit: u64,
        too_large: fn() -> BlobsError,
    ) -> Result<Option<Vec<u8>>, BlobsError> {
        let mut stream = match self
            .operator
            .reader(key)
            .await
            .map_err(BlobsError::Backend)?
            .into_bytes_stream(..)
            .await
        {
            Ok(stream) => stream,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(BlobsError::Backend(error)),
        };
        let advertised = match stream.metadata().await {
            Ok(metadata) => {
                let length = metadata.content_length();
                if length > limit {
                    return Err(too_large());
                }
                Some(length)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) if error.kind() == ErrorKind::Unsupported => None,
            Err(error) => return Err(BlobsError::Backend(error)),
        };
        let mut bytes = Vec::with_capacity(
            advertised
                .and_then(|len| usize::try_from(len).ok())
                .unwrap_or(0),
        );
        let mut total = 0_u64;
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|error| classify_bounded_read_error(error, too_large, None))?;
            let next = total.saturating_add(chunk.len() as u64);
            if next > limit {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
            total = next;
        }
        if let Some(expected) = advertised
            && total != expected
        {
            return Err(BlobsError::RemoteRead(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the remote object ended before its advertised length",
            )));
        }

        Ok(Some(bytes))
    }

    #[cfg(test)]
    async fn read_remote_plugin_archive_with_limit(
        &self,
        key: &str,
        limit: u64,
    ) -> Result<Vec<u8>, BlobsError> {
        self.read_remote_bounded(
            key,
            limit,
            || BlobsError::PluginArchiveTooLarge,
            Some(|| BlobsError::PluginArchiveIncomplete),
        )
        .await
    }

    /// Reads one remote object without letting the client buffer past the
    /// advertised length or the configured size limit.
    async fn read_remote_bounded(
        &self,
        key: &str,
        limit: u64,
        too_large: fn() -> BlobsError,
        incomplete: Option<fn() -> BlobsError>,
    ) -> Result<Vec<u8>, BlobsError> {
        let metadata = self.operator.stat(key).await.map_err(BlobsError::Backend)?;
        let length = metadata.content_length();
        if length > limit {
            return Err(too_large());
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
            let chunk =
                chunk.map_err(|error| classify_bounded_read_error(error, too_large, incomplete))?;
            let next = total.saturating_add(chunk.len() as u64);
            // Check before copying: a compatible endpoint may ignore Range and
            // answer 200 with a body larger than HEAD advertised.
            if next > limit || next > length {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
            total = next;
        }
        if total != length {
            return Err(match incomplete {
                Some(error) => error(),
                None => BlobsError::RemoteRead(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the remote object ended before its advertised length",
                )),
            });
        }

        Ok(bytes)
    }
}

/// Removes every object that belongs to one Space.
///
/// The deployment store is always scoped through `for_space` here, so an
/// empty base prefix still removes only `spaces/<space_id>/`. Deleting an
/// absent prefix is already the requested state.
pub async fn purge_s3_space(base: &S3Storage, space_id: Id) -> Result<(), BlobsError> {
    let scoped = base.for_space(space_id);
    let operator = s3::s3_operator(&scoped)?;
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

/// Converts one object's store-reported last-modified time into Unix microseconds.
fn last_modified_micros(metadata: &opendal::Metadata) -> Option<i64> {
    metadata.last_modified().map(|timestamp| {
        let timestamp = timestamp.into_inner();
        timestamp
            .as_second()
            .saturating_mul(1_000_000)
            .saturating_add(i64::from(timestamp.subsec_nanosecond() / 1_000))
    })
}

/// Maps opendal's bounded-stream length-mismatch errors back to the object's
/// contract errors before falling back to [`BlobsError::RemoteRead`].
fn classify_bounded_read_error(
    error: std::io::Error,
    too_large: fn() -> BlobsError,
    incomplete: Option<fn() -> BlobsError>,
) -> BlobsError {
    if let Some(opendal_error) = error
        .get_ref()
        .and_then(|source| source.downcast_ref::<opendal::Error>())
        && opendal_error.kind() == ErrorKind::Unexpected
    {
        match opendal_error.message() {
            "reader got too much data" => return too_large(),
            "reader got too little data" => {
                if let Some(incomplete) = incomplete {
                    return incomplete();
                }
            }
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
    /// The configured store cannot sign S3 multipart uploads.
    #[error("the blob store does not support multipart uploads")]
    MultipartUnsupported,
    /// A recorded Workspace archive object is absent from the store.
    #[error("the Workspace archive object is missing")]
    ArchiveMissing,
    /// A Workspace archive key does not match the canonical `workspaces/` shape.
    #[error("the Workspace archive key is not allowed")]
    InvalidArchiveKey,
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
            Self::MultipartUnsupported => "multipart_unsupported",
            Self::ArchiveMissing => "archive_missing",
            Self::InvalidArchiveKey => "archive_key",
            Self::RangeNotSatisfiable { .. } => "range",
            Self::InvalidDerivedName => "derived_name",
        }
    }

    /// Returns the static OpenDAL error kind when this failure came from
    /// opening or calling the underlying operator.
    pub fn backend_kind(&self) -> Option<&'static str> {
        match self {
            Self::Open(error) | Self::Backend(error) => Some(error.kind().into_static()),
            _ => None,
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
            | Self::MultipartUnsupported
            | Self::ArchiveMissing
            | Self::InvalidArchiveKey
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

    /// Returns whether a stored object exceeds its bounded read or write limit.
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
