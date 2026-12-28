//! S3 operator construction, HTTP transport timeouts, multipart write cleanup,
//! and conditional-copy streaming fallback.

use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use neha::config::S3Storage;
use neha::id::Id;
use opendal::layers::{SimulateLayer, TimeoutLayer};
use opendal::services::S3;
use opendal::{ErrorKind, HttpTransporter, Operator, Writer};
use opendal_http_transport_reqwest::ReqwestTransport;
use sha2::{Digest as _, Sha256};

use super::keys::{hex_digest, key};
use super::{BlobsError, StoredBlob};

/// The largest piece one S3 write sends before its own I/O deadline resets.
///
/// A 32–64 MiB object uploaded as one request would share the 30s I/O timeout
/// across the whole body; sending 8 MiB parts keeps each part's deadline
/// independent, matching the object store's multipart minimum of 5 MiB.
pub(super) const S3_WRITE_CHUNK: usize = 8 * 1024 * 1024;

/// How long a best-effort `AbortMultipartUpload` may take after a failed or
/// superseded write before returning the original write outcome.
const S3_ABORT_TIMEOUT: Duration = Duration::from_secs(5);

/// How long opening a new S3 connection may take before failing as unavailable.
///
/// The per-operation timeout layer bounds the transfer itself; this bounds
/// connection setup so a black-holed endpoint fails promptly instead of waiting
/// for the platform TCP timeout.
const S3_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long one S3 operation may take before it fails as unavailable.
///
/// The same bound applies to control operations (`stat`, `delete`, presign)
/// and to the I/O operations behind reads, writes, and listings, so a network
/// black hole cannot hold a lifecycle lock or a Space startup forever.
const S3_TIMEOUT: Duration = Duration::from_secs(30);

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
        let delete_key = self.delete_key.take();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, writer.abort()).await;
                if let Some(key) = delete_key {
                    let _ = tokio::time::timeout(S3_ABORT_TIMEOUT, operator.delete(&key)).await;
                }
            });
        }
    }
}

/// Returns whether an S3-compatible store rejected a conditional
/// `If-None-Match: *` write because conditional writes are not supported.
///
/// OpenDAL 0.60 maps unrecognized 400/501 XML error codes (such as Aliyun OSS's
/// `NotImplemented` or `InvalidArgument` mentioning `If-None-Match`) to a
/// permanent `ErrorKind::Unexpected` rather than `ErrorKind::Unsupported`.
/// Only `ErrorStatus::Permanent` errors are matched (never temporary or
/// retry-exhausted `Persistent` failures), and body matching inspects
/// `error.message()` rather than formatted URI/bucket/key context; bare HTTP
/// 501 responses are matched via OpenDAL's formatted response parts.
pub(super) fn is_conditional_write_unsupported(error: &opendal::Error) -> bool {
    match error.kind() {
        ErrorKind::Unsupported => true,
        ErrorKind::Unexpected if error.is_permanent() => {
            let message = error.message().to_ascii_lowercase();
            if message.contains("notimplemented")
                || message.contains("not implemented")
                || message.contains("if-none-match")
            {
                return true;
            }
            error
                .to_string()
                .to_ascii_lowercase()
                .contains("parts { status: 501,")
        }
        _ => false,
    }
}

/// Writes one remote object under its content key without replacing it.
///
/// The operator's writer buffers into [`S3_WRITE_CHUNK`] pieces, so a large
/// object uploads as multipart parts and each part has its own I/O deadline
/// instead of one deadline covering the whole body. A small object still
/// completes as one conditional `PutObject`.
pub(super) async fn write_remote(
    operator: &Operator,
    key: &str,
    bytes: Bytes,
) -> Result<(), opendal::Error> {
    write_remote_with_condition(operator, key, bytes, true).await
}

/// Writes one remote object without a conditional `If-None-Match` header,
/// used as a fallback after a store rejects conditional writes as unsupported.
pub(super) async fn write_remote_unconditional(
    operator: &Operator,
    key: &str,
    bytes: Bytes,
) -> Result<(), opendal::Error> {
    write_remote_with_condition(operator, key, bytes, false).await
}

async fn write_remote_with_condition(
    operator: &Operator,
    key: &str,
    bytes: Bytes,
    if_not_exists: bool,
) -> Result<(), opendal::Error> {
    let mut future = operator.writer_with(key).chunk(S3_WRITE_CHUNK);
    if if_not_exists {
        future = future.if_not_exists(true);
    }
    let writer = future.await?;
    let mut writer = RemoteWriteGuard::abort_only(writer, operator.clone());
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

/// Streams one upload through a remote staging object, then promotes it.
///
/// The staging object is always removed, whether the stream fails, exceeds
/// the bound, or finishes; a copy failure leaves the content key as it was
/// and removes only the staging object this write created.
pub(super) async fn put_stream_remote<S>(
    operator: &Operator,
    stream: S,
    max_bytes: u64,
) -> Result<StoredBlob, BlobsError>
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send,
{
    let staging = format!("staging/stream-{}", Id::new());
    let writer = operator
        .writer_with(&staging)
        .chunk(S3_WRITE_CHUNK)
        .await
        .map_err(BlobsError::Backend)?;
    let mut upload = RemoteWriteGuard::new(writer, operator.clone(), staging.clone());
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
    let promoted = promote_staging(operator, &staging, &key).await;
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
pub(super) async fn promote_staging(
    operator: &Operator,
    staging: &str,
    key: &str,
) -> Result<(), BlobsError> {
    match operator.copy_with(staging, key).if_not_exists(true).await {
        Ok(_) => Ok(()),
        // Another writer stored these bytes first; the existing object is
        // the same content by definition.
        Err(error) if error.kind() == ErrorKind::ConditionNotMatch => Ok(()),
        // A compatible store may reject a conditional CopyObject. Falling
        // back to a streamed write keeps the no-replace invariant and the
        // bounded memory of the upload.
        Err(error)
            if error.kind() == ErrorKind::ConfigInvalid
                || is_conditional_write_unsupported(&error) =>
        {
            copy_staging_streamed(operator, staging, key).await
        }
        Err(error) => Err(BlobsError::Backend(error)),
    }
}

enum StreamWriteError {
    ConditionalUnsupported,
    Blobs(BlobsError),
}

/// Copies a staging object to its content key through a conditional
/// streamed write, for stores that cannot perform a conditional copy.
///
/// If the store also rejects conditional `PutObject`, checks `stat(key)` and
/// when absent tries an unconditional server-side `CopyObject` first so large
/// uploads avoid double-streaming, falling back to an unconditional streamed
/// write only if plain `CopyObject` is also unsupported.
async fn copy_staging_streamed(
    operator: &Operator,
    staging: &str,
    key: &str,
) -> Result<(), BlobsError> {
    let metadata = operator.stat(staging).await.map_err(BlobsError::Backend)?;
    let length = metadata.content_length();
    match stream_staging_to_key(operator, staging, key, length, true).await {
        Ok(()) => Ok(()),
        Err(StreamWriteError::ConditionalUnsupported) => match operator.stat(key).await {
            Ok(_) => Ok(()),
            Err(stat_error) if stat_error.kind() == ErrorKind::NotFound => {
                match operator.copy(staging, key).await {
                    Ok(_) => Ok(()),
                    Err(copy_error)
                        if copy_error.kind() == ErrorKind::ConfigInvalid
                            || is_conditional_write_unsupported(&copy_error) =>
                    {
                        stream_staging_to_key(operator, staging, key, length, false)
                            .await
                            .map_err(|error| match error {
                                StreamWriteError::Blobs(error) => error,
                                StreamWriteError::ConditionalUnsupported => {
                                    unreachable!(
                                        "unconditional write never reports conditional unsupported"
                                    )
                                }
                            })
                    }
                    Err(copy_error) => Err(BlobsError::Backend(copy_error)),
                }
            }
            Err(stat_error) => Err(BlobsError::Backend(stat_error)),
        },
        Err(StreamWriteError::Blobs(error)) => Err(error),
    }
}

async fn stream_staging_to_key(
    operator: &Operator,
    staging: &str,
    key: &str,
    length: u64,
    if_not_exists: bool,
) -> Result<(), StreamWriteError> {
    let mut future = operator.writer_with(key).chunk(S3_WRITE_CHUNK);
    if if_not_exists {
        future = future.if_not_exists(true);
    }
    let writer = future.await.map_err(|error| {
        if if_not_exists && is_conditional_write_unsupported(&error) {
            StreamWriteError::ConditionalUnsupported
        } else {
            StreamWriteError::Blobs(BlobsError::Backend(error))
        }
    })?;
    let mut writer = RemoteWriteGuard::abort_only(writer, operator.clone());
    if length > 0 {
        let mut stream = match operator
            .reader_with(staging)
            .content_length_hint(length)
            .await
        {
            Ok(reader) => match reader.into_bytes_stream(0..length).await {
                Ok(stream) => stream,
                Err(error) => {
                    writer.cleanup().await;
                    return Err(StreamWriteError::Blobs(BlobsError::Backend(error)));
                }
            },
            Err(error) => {
                writer.cleanup().await;
                return Err(StreamWriteError::Blobs(BlobsError::Backend(error)));
            }
        };
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    writer.cleanup().await;
                    return Err(StreamWriteError::Blobs(BlobsError::RemoteRead(error)));
                }
            };
            if let Err(error) = writer.writer().write(opendal::Buffer::from(chunk)).await {
                writer.cleanup().await;
                return Err(
                    if if_not_exists && is_conditional_write_unsupported(&error) {
                        StreamWriteError::ConditionalUnsupported
                    } else {
                        StreamWriteError::Blobs(BlobsError::Backend(error))
                    },
                );
            }
        }
    }
    match writer.writer().close().await {
        Ok(_) => {
            writer.disarm();
            Ok(())
        }
        Err(error) if if_not_exists && error.kind() == ErrorKind::ConditionNotMatch => {
            writer.cleanup().await;
            Ok(())
        }
        Err(error) if if_not_exists && is_conditional_write_unsupported(&error) => {
            writer.cleanup().await;
            Err(StreamWriteError::ConditionalUnsupported)
        }
        Err(error) => {
            writer.cleanup().await;
            Err(StreamWriteError::Blobs(BlobsError::Backend(error)))
        }
    }
}

/// Lists one object to prove that an S3 store accepts its credentials.
pub(super) async fn check_operator(operator: &Operator) -> Result<(), BlobsError> {
    operator
        .list_with("")
        .limit(1)
        .await
        .map(|_| ())
        .map_err(BlobsError::Backend)
}

/// Installs opendal's process-wide HTTP transport.
///
/// opendal is built without default features, so its reqwest transport must be
/// installed before the first S3 request; the first caller wins and the rest
/// do nothing.
pub(super) fn install_http_transport() {
    static INSTALLED: std::sync::Once = std::sync::Once::new();
    INSTALLED.call_once(opendal::install_default);
}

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
pub(super) fn s3_operator(storage: &S3Storage) -> Result<Operator, BlobsError> {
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
pub(super) fn with_s3_transport(operator: Operator) -> Operator {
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
pub(super) fn s3_builder(storage: &S3Storage) -> S3 {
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
