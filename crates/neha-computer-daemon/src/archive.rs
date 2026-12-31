//! Internal archive transfer commands for short-lived Supervisor Jobs.
//!
//! `neha-worker --internal-archive-pack` and
//! `neha-worker --internal-archive-unpack` move one Hosted Computer's
//! Workspace between its volume and a Space-issued pre-signed object store
//! URL. They are not part of the Bot CLI: only an invocation whose `argv[0]`
//! basename is `neha-worker` reaches them, and the URL and signed headers
//! arrive only through the read-only files the Supervisor mounts under
//! [`DEFAULT_XFER_DIR`], never through arguments or logs.
//!
//! Packing writes a deterministic `tar.gz`. With only `url`/`headers`, the
//! first pass walks the Workspace in sorted order into a hashing sink to
//! measure the exact compressed length and SHA-256, and the second pass
//! repeats the walk while streaming the same bytes into a pre-signed `PUT`
//! with that exact `Content-Length` (AWS S3 answers an unsized upload with
//! `411 Length Required`). A `parts.json` manifest instead makes one pass
//! split the same stream at its declared part size and upload at most two
//! exact-length parts at once, one pre-signed URL per part. The archive entry
//! rules skip what a Workspace can hold ephemerally: Unix
//! sockets, FIFOs, Chromium's `SingletonLock`/`SingletonSocket`/
//! `SingletonCookie`, tool caches, and symlinks whose target leaves the Workspace. Hard
//! links are stored as ordinary regular files, so hard-link identity is not
//! preserved and unpacking refuses hard-link entries outright. Device files
//! fail the whole Job, and a sparse file fails the pack with
//! `archive_sparse_unsupported` rather than silently allocating its holes.
//!
//! Unpacking streams a pre-signed `GET` through gzip or zstd (chosen by its
//! magic) and tar, validating every entry (relative path, entry type, symlink
//! target, conflicts) before it writes to the Workspace, hashes the raw
//! compressed stream while reading, and clears the Workspace when validation
//! fails or the digest differs from the expected one. When the first response
//! declares the complete length, an interrupted download resumes at the
//! interrupted byte with validated `Range` requests into the same decoder and
//! hasher. Every symlink in the finished tree is resolved against the real
//! filesystem (through chains and `..`) and must stay inside the Workspace. A
//! successful restore leaves every entry owned by the Worker's `10001:10001`
//! when the Job runs as root, or already owned by `10001:10001` when it runs
//! as the Worker user. A successful pack reports its SHA-256, byte count, and
//! optional part count as JSON to the termination log, or as one standalone
//! stdout line when `NEHA_XFER_RESULT=stdout`.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use flate2::read::MultiGzDecoder;
use flate2::{Compression, GzBuilder};
use futures_util::{StreamExt as _, TryStreamExt as _, stream};
use neha::blob::{ARCHIVE_PART_SIZE, ArchiveParts, MAX_ARCHIVE_PARTS};
use reqwest::header::{
    CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, HeaderName, HeaderValue, RANGE, TRANSFER_ENCODING,
};
use sha2::{Digest as _, Sha256};
use tar::{Builder, Entry, EntryType, Header};
use tokio::sync::mpsc;

/// The SHA-256, byte count, and optional part count of one compressed archive.
pub use neha::blob::ArchiveMetadata as ArchiveSummary;

/// The Worker image's user and group; restored entries belong to them.
pub const WORKER_UID: u32 = 10_001;
/// The Worker image's group id.
pub const WORKER_GID: u32 = 10_001;

/// The largest compressed archive one S3 `PUT` may carry.
///
/// S3's single-`PUT` limit is 5 GiB; 4.8 GB leaves headroom for the request
/// while covering real Workspaces.
pub const MAX_ARCHIVE_BYTES: u64 = 4_800_000_000;

/// The exit status `archive-pack` returns when the compressed Workspace is
/// over [`MAX_ARCHIVE_BYTES`]; stderr also names `archive_too_large`.
pub const ARCHIVE_TOO_LARGE_EXIT_CODE: u8 = 75;

/// The directory a transfer Job's Workspace is mounted at.
pub const DEFAULT_WORKSPACE: &str = "/workspace";
/// The directory the Supervisor mounts the short-lived transfer Secret at.
pub const DEFAULT_XFER_DIR: &str = "/run/neha-xfer";
/// The Kubernetes termination log the Supervisor reads a pack result from.
pub const DEFAULT_TERMINATION_LOG: &str = "/dev/termination-log";

/// The environment variable that names the transfer Secret directory.
pub const XFER_DIR_ENV: &str = "NEHA_XFER_DIR";
/// The environment variable that overrides the termination log path in test
/// builds. Production builds ignore it and always use
/// [`DEFAULT_TERMINATION_LOG`].
pub const XFER_TERMINATION_LOG_ENV: &str = "NEHA_XFER_TERMINATION_LOG";
/// The environment variable that carries the expected archive SHA-256.
pub const XFER_SHA256_ENV: &str = "NEHA_XFER_SHA256";
/// The internal environment that redirects the pack result to stdout.
///
/// Docker's Supervisor reads the result from the one-shot container's engine
/// logs because its read-only rootfs has no termination log; Kubernetes leaves
/// this unset and reads [`DEFAULT_TERMINATION_LOG`].
const XFER_RESULT_ENV: &str = "NEHA_XFER_RESULT";
/// A test-only override for the Workspace path; the transfer Job never sets it
/// and always uses [`DEFAULT_WORKSPACE`] (or the Worker's existing
/// `NEHA_WORKER_WORKING_DIR` when a container sets that). Only compiled into
/// builds with `cfg(any(test, feature = "test-support"))`; a production
/// `neha-worker` always uses [`DEFAULT_WORKSPACE`].
pub const XFER_WORKSPACE_ENV: &str = "NEHA_XFER_WORKSPACE";
/// A test-only override for the compressed-size limit. Only read when the
/// crate is built with `cfg(any(test, feature = "test-support"))`.
pub const XFER_MAX_BYTES_ENV: &str = "NEHA_XFER_MAX_BYTES";
/// The Worker container's own Workspace override, honored as a fallback.
#[cfg(any(test, feature = "test-support"))]
const WORKER_WORKSPACE_ENV: &str = "NEHA_WORKER_WORKING_DIR";
/// Legacy alias for [`WORKER_WORKSPACE_ENV`].
#[cfg(any(test, feature = "test-support"))]
const LEGACY_WORKER_WORKSPACE_ENV: &str = "NEHA_WORKER_WORKSPACE";

/// How long opening a connection to the object store may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest the transfer may go without progress: waiting for a response
/// header or body chunk, or for the upload stream to be consumed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Compressed chunks buffered between the blocking compressor and HTTP.
const TRANSFER_CHUNKS: usize = 8;
/// Parts uploaded to S3 at the same time.
const MAX_PART_UPLOADS: usize = 2;
/// A buffered part is streamed to HTTP in chunks this large so the upload
/// watchdog observes progress without copying the whole part again.
const PART_BODY_CHUNK: usize = 64 * 1024;
/// Range requests attempted after the first download response is interrupted.
const MAX_DOWNLOAD_RESUMES: usize = 3;
/// The pause before one range request retries a broken download.
const RESUME_BACKOFF: Duration = Duration::from_millis(100);
/// The first two bytes of every gzip member.
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
/// Zstandard's little-endian frame magic.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// How many symlinks one target resolution may expand before it is refused.
///
/// Linux refuses a walk after 40 link expansions; the same bound makes a link
/// cycle and an over-deep chain fail closed.
const MAX_SYMLINK_EXPANSIONS: usize = 40;

#[cfg(unix)]
const S_IFMT: u32 = 0o170_000;
#[cfg(unix)]
const S_IFIFO: u32 = 0o010_000;
#[cfg(unix)]
const S_IFCHR: u32 = 0o020_000;
#[cfg(unix)]
const S_IFBLK: u32 = 0o060_000;
#[cfg(unix)]
const S_IFSOCK: u32 = 0o140_000;

/// A failure packing a Workspace.
#[derive(Debug, thiserror::Error)]
pub enum PackError {
    /// The compressed archive grew past its limit; the Workspace and any
    /// existing termination log stay untouched.
    #[error(
        "archive_too_large: the compressed archive reached {bytes} bytes, over the {limit}-byte limit"
    )]
    TooLarge {
        /// Compressed bytes observed when the scan stopped.
        bytes: u64,
        /// The limit the scan was given.
        limit: u64,
    },
    /// The Workspace holds a sparse file whose holes tar cannot preserve here;
    /// archiving it would silently allocate its holes.
    #[error(
        "archive_sparse_unsupported: the workspace contains a sparse file, which cannot be archived without allocating its holes: {path}"
    )]
    SparseFile {
        /// The Workspace-relative path of the sparse file.
        path: PathBuf,
    },
    /// Any other packing failure.
    #[error(transparent)]
    Failed(#[from] anyhow::Error),
}

/// The internal marker that turns a sparse-file refusal into
/// [`PackError::SparseFile`].
#[derive(Debug, thiserror::Error)]
#[error(
    "archive_sparse_unsupported: the workspace contains a sparse file, which cannot be archived without allocating its holes: {path}"
)]
struct SparseFileError {
    path: PathBuf,
}

/// A pre-signed object store URL and the signed headers that go with it.
///
/// Neither the URL (its query carries the signature) nor the header values are
/// ever printed: this type deliberately has no `Debug` implementation and its
/// loading errors name only the file or the field shape.
#[derive(Clone)]
pub struct Transfer {
    url: reqwest::Url,
    headers: HeaderMap,
}

impl Transfer {
    /// Loads `url` and `headers` from the read-only transfer directory.
    ///
    /// `url` is one line of text; `headers` is a JSON object of header names
    /// to string values. Missing files, invalid headers, non-http(s) URLs and
    /// an explicit `transfer-encoding` header are refused.
    pub fn load(directory: &Path) -> Result<Self> {
        let url_path = directory.join("url");
        let url_text = std::fs::read_to_string(&url_path)
            .with_context(|| format!("cannot read the transfer URL {}", url_path.display()))?;
        let url = parse_transfer_url(&url_text)?;
        let headers_path = directory.join("headers");
        let headers_text = std::fs::read_to_string(&headers_path).with_context(|| {
            format!(
                "cannot read the transfer headers {}",
                headers_path.display()
            )
        })?;
        let headers = parse_transfer_headers(&headers_text)?;
        Ok(Self { url, headers })
    }
}

/// A validated multipart upload manifest: one pre-signed `PUT` per part.
///
/// Like [`Transfer`], this type deliberately has no `Debug` implementation:
/// every URI and header carries a signature that must not reach logs.
struct MultipartTransfer {
    part_size: u64,
    parts: Vec<Transfer>,
}

impl MultipartTransfer {
    /// Reads `parts.json` when present. A missing file selects the single-PUT
    /// path; an unreadable or invalid file fails instead of falling back.
    fn load_if_present(directory: &Path) -> Result<Option<Self>> {
        let path = directory.join("parts.json");
        // A Secret volume mounts keys as symlinks: a dangling link is an
        // unreadable manifest, not an absent one that may fall back.
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| {
                    format!(
                        "cannot inspect the multipart transfer manifest {}",
                        path.display()
                    )
                });
            }
        }
        let bytes = std::fs::read(&path).with_context(|| {
            format!(
                "cannot read the multipart transfer manifest {}",
                path.display()
            )
        })?;
        let manifest: ArchiveParts = serde_json::from_slice(&bytes).with_context(|| {
            format!(
                "the multipart transfer manifest {} is not valid",
                path.display()
            )
        })?;
        if manifest.part_size_bytes == 0 || manifest.part_size_bytes > ARCHIVE_PART_SIZE {
            bail!("the multipart transfer manifest has an unsupported part size");
        }
        if manifest.multipart_parts.is_empty() || manifest.multipart_parts.len() > MAX_ARCHIVE_PARTS
        {
            bail!("the multipart transfer manifest has an unsupported part count");
        }
        let mut parts = Vec::with_capacity(manifest.multipart_parts.len());
        for part in manifest.multipart_parts {
            parts.push(Transfer {
                url: parse_transfer_url_value(&part.uri)?,
                headers: parse_transfer_header_entries(part.headers)?,
            });
        }
        Ok(Some(Self {
            part_size: manifest.part_size_bytes,
            parts,
        }))
    }

    /// The most compressed bytes this manifest can carry.
    fn capacity(&self) -> u64 {
        self.part_size
            .saturating_mul(u64::try_from(self.parts.len()).expect("a part count fits u64"))
    }
}

/// Runs the `archive-pack` command from its environment.
pub async fn pack_command() -> Result<ArchiveSummary, PackError> {
    let directory = xfer_directory();
    let workspace = workspace_directory();
    let termination_log = termination_log_path();
    match MultipartTransfer::load_if_present(&directory).map_err(PackError::Failed)? {
        Some(multipart) => pack_multipart(&workspace, &multipart, &termination_log).await,
        None => {
            let transfer = Transfer::load(&directory).map_err(PackError::Failed)?;
            let limit = archive_size_limit().map_err(PackError::Failed)?;
            pack_with_limit(&workspace, &transfer, &termination_log, limit).await
        }
    }
}

/// Runs the `archive-unpack` command from its environment.
pub async fn unpack_command() -> Result<ArchiveSummary> {
    let transfer = Transfer::load(&xfer_directory())?;
    let expected = expected_sha256_from_env()?;
    unpack(&workspace_directory(), &transfer, &expected).await
}

/// Packs `workspace` as a deterministic `tar.gz` and streams it to the
/// pre-signed URL with its exact length, writing the result to
/// `termination_log` only after both passes agree.
pub async fn pack(
    workspace: &Path,
    transfer: &Transfer,
    termination_log: &Path,
) -> Result<ArchiveSummary, PackError> {
    pack_with_limit(workspace, transfer, termination_log, MAX_ARCHIVE_BYTES).await
}

/// The pack flow with an explicit compressed-size limit, for tests.
async fn pack_with_limit(
    workspace: &Path,
    transfer: &Transfer,
    termination_log: &Path,
    limit: u64,
) -> Result<ArchiveSummary, PackError> {
    let workspace = workspace.to_path_buf();
    let first_workspace = workspace.clone();
    let first = tokio::task::spawn_blocking(move || first_pass(&first_workspace, limit))
        .await
        .map_err(|error| PackError::Failed(anyhow!("the archive scan did not finish: {error}")))?;
    let first = first?;
    let client = transfer_client(None).map_err(PackError::Failed)?;

    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, io::Error>>(TRANSFER_CHUNKS);
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::runtime::Handle::current();
    let writer =
        tokio::task::spawn_blocking(move || second_pass(&workspace, tx, cancel_rx, handle));
    let progress = Arc::new(AtomicU64::new(0));
    let upload = {
        let counted = Arc::clone(&progress);
        let body_stream = stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        })
        .map(move |item| {
            counted.fetch_add(1, Ordering::Relaxed);
            item
        });
        let mut headers = transfer.headers.clone();
        headers.remove(CONTENT_LENGTH);
        headers.insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&first.bytes.to_string())
                .expect("a byte count is always a valid header value"),
        );
        let send = client
            .put(transfer.url.clone())
            .headers(headers)
            .body(reqwest::Body::wrap_stream(body_stream))
            .send();
        tokio::pin!(send);
        let mut seen = progress.load(Ordering::Relaxed);
        let mut deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
        loop {
            tokio::select! {
                response = &mut send => break upload_status(response),
                () = tokio::time::sleep_until(deadline) => {
                    let current = progress.load(Ordering::Relaxed);
                    if current == seen {
                        break Err(anyhow!("the archive upload stalled with no progress"));
                    }
                    seen = current;
                    deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
                }
            }
        }
    };
    // A response may arrive before the request body stream ends (an early
    // error or redirect); stop the compressor so the blocking task finishes.
    let _ = cancel_tx.send(true);
    let written = writer
        .await
        .map_err(|error| PackError::Failed(anyhow!("the archive upload task failed: {error}")))?;
    if let Err(upload_error) = upload {
        if let Err(scan_error) = &written
            && let Some(sparse) = scan_error.downcast_ref::<SparseFileError>()
        {
            return Err(PackError::SparseFile {
                path: sparse.path.clone(),
            });
        }
        return Err(PackError::Failed(upload_error));
    }
    let second = written.map_err(classify_pack_error)?;
    if second != first {
        return Err(PackError::Failed(anyhow!(
            "the workspace changed between the two archive scans: pass 1 was {} bytes ({}), pass 2 was {} bytes ({})",
            first.bytes,
            first.sha256,
            second.bytes,
            second.sha256
        )));
    }
    write_archive_result(termination_log, &first).map_err(PackError::Failed)?;
    Ok(first)
}

/// Packs `workspace` in one streaming pass, uploading exact-length parts as
/// the manifest's part size fills.
///
/// Every part but the last has exactly `part_size` bytes. The part URLs are
/// pre-signed for one upload each, so more parts than the manifest names fails
/// as `archive_too_large` instead of requesting another URL.
async fn pack_multipart(
    workspace: &Path,
    transfer: &MultipartTransfer,
    termination_log: &Path,
) -> Result<ArchiveSummary, PackError> {
    let client = transfer_client(None).map_err(PackError::Failed)?;
    let workspace = workspace.to_path_buf();
    let part_size = usize::try_from(transfer.part_size)
        .map_err(|_| PackError::Failed(anyhow!("the part size does not fit memory")))?;
    let limit = transfer.capacity();
    let (tx, rx) = mpsc::channel::<(u32, Vec<u8>)>(1);
    let producer =
        tokio::task::spawn_blocking(move || multipart_pass(&workspace, part_size, limit, tx));
    // Dropping the receiver on the first failure unblocks the producer. Join
    // it before returning so neither the workspace nor any upload outlives us.
    let uploads: Result<()> = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    })
    .map(|(index, data)| {
        let client = &client;
        async move {
            // PartSink numbers from one and enforces the manifest capacity.
            let part = &transfer.parts[index as usize - 1];
            upload_part(client, part, data)
                .await
                .with_context(|| format!("part {index} upload failed"))
        }
    })
    .buffer_unordered(MAX_PART_UPLOADS)
    .try_collect()
    .await;
    let produced = producer.await.map_err(|error| {
        PackError::Failed(anyhow!("the archive producer did not finish: {error}"))
    })?;
    // A closed upload channel is a consequence, not the upload error. Preserve
    // distinct exit codes for a sparse or over-limit workspace.
    if let Err(error @ (PackError::TooLarge { .. } | PackError::SparseFile { .. })) = produced {
        return Err(error);
    }
    uploads.map_err(PackError::Failed)?;
    let summary = produced?;
    write_archive_result(termination_log, &summary).map_err(PackError::Failed)?;
    Ok(summary)
}

/// Uploads one buffered part with its exact `Content-Length`, failing when the
/// upload makes no progress for [`IDLE_TIMEOUT`].
async fn upload_part(client: &reqwest::Client, part: &Transfer, data: Vec<u8>) -> Result<()> {
    let total = data.len();
    let progress = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&progress);
    let body = stream::unfold((data, 0_usize), move |(data, offset)| {
        let counted = Arc::clone(&counted);
        async move {
            if offset >= data.len() {
                return None;
            }
            let end = (offset + PART_BODY_CHUNK).min(data.len());
            let chunk = data[offset..end].to_vec();
            counted.fetch_add((end - offset) as u64, Ordering::Relaxed);
            Some((Ok::<Vec<u8>, io::Error>(chunk), (data, end)))
        }
    });
    let mut headers = part.headers.clone();
    headers.remove(CONTENT_LENGTH);
    headers.insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&total.to_string())
            .expect("a byte count is always a valid header value"),
    );
    let send = client
        .put(part.url.clone())
        .headers(headers)
        .body(reqwest::Body::wrap_stream(body))
        .send();
    tokio::pin!(send);
    let mut seen = 0_u64;
    let mut deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
    loop {
        tokio::select! {
            response = &mut send => return upload_status(response),
            () = tokio::time::sleep_until(deadline) => {
                let current = progress.load(Ordering::Relaxed);
                if current == seen {
                    bail!("the archive upload stalled with no progress");
                }
                seen = current;
                deadline = tokio::time::Instant::now() + IDLE_TIMEOUT;
            }
        }
    }
}

/// Produces one archive stream, hashing it and dividing it into exact parts.
fn multipart_pass(
    workspace: &Path,
    part_size: usize,
    limit: u64,
    tx: mpsc::Sender<(u32, Vec<u8>)>,
) -> Result<ArchiveSummary, PackError> {
    let mut sink = PartSink::new(limit, part_size, tx);
    match write_archive_into(workspace, &mut sink) {
        Ok(()) => sink.finish().map_err(classify_pack_error),
        Err(error) => {
            if sink.bytes > limit {
                Err(PackError::TooLarge {
                    bytes: sink.bytes,
                    limit,
                })
            } else {
                Err(classify_pack_error(error))
            }
        }
    }
}

/// Buffers one pack pass into exactly-sized upload parts.
struct PartSink {
    hasher: Sha256,
    bytes: u64,
    limit: u64,
    part_size: usize,
    next_part: u32,
    buffer: Vec<u8>,
    tx: mpsc::Sender<(u32, Vec<u8>)>,
}

impl PartSink {
    fn new(limit: u64, part_size: usize, tx: mpsc::Sender<(u32, Vec<u8>)>) -> Self {
        Self {
            hasher: Sha256::new(),
            bytes: 0,
            limit,
            part_size,
            next_part: 1,
            buffer: Vec::new(),
            tx,
        }
    }

    fn finish(mut self) -> Result<ArchiveSummary> {
        if !self.buffer.is_empty() {
            self.send_current()
                .context("cannot upload the final archive part")?;
        }
        let parts = self.next_part - 1;
        if parts == 0 {
            bail!("the archive produced no bytes");
        }
        Ok(ArchiveSummary {
            sha256: hex_digest(&Sha256::finalize(self.hasher)),
            bytes: self.bytes,
            parts: Some(parts),
        })
    }

    fn send_current(&mut self) -> io::Result<()> {
        let data = std::mem::take(&mut self.buffer);
        let index = self.next_part;
        self.tx
            .blocking_send((index, data))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the upload stream closed"))?;
        self.next_part += 1;
        Ok(())
    }
}

impl io::Write for PartSink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let total = self.bytes.saturating_add(buffer.len() as u64);
        self.bytes = total;
        if total > self.limit {
            return Err(io::Error::other(
                "the compressed archive exceeds its size limit",
            ));
        }
        self.hasher.update(buffer);
        let mut remaining = buffer;
        while !remaining.is_empty() {
            if self.buffer.is_empty() {
                self.buffer = Vec::with_capacity(self.part_size);
            }
            let room = self.part_size - self.buffer.len();
            let take = room.min(remaining.len());
            self.buffer.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            if self.buffer.len() == self.part_size {
                self.send_current()?;
            }
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Downloads a pre-signed archive into an emptied `workspace`, validating
/// every entry and the stream's SHA-256 before keeping the result.
pub async fn unpack(
    workspace: &Path,
    transfer: &Transfer,
    expected_sha256: &str,
) -> Result<ArchiveSummary> {
    let expected = normalize_sha256(expected_sha256)?;
    let root = workspace_root(workspace)?;
    let client = transfer_client(Some(IDLE_TIMEOUT))?;
    let mut headers = transfer.headers.clone();
    headers.remove(CONTENT_LENGTH);
    let response = client
        .get(transfer.url.clone())
        .headers(headers.clone())
        .send()
        .await
        .map_err(|error| anyhow!("the archive download failed: {}", http_error(error)))?;
    let status = response.status();
    if !status.is_success() {
        if status.is_redirection() {
            bail!(
                "the archive download was redirected (HTTP {status}); redirects are not followed"
            );
        }
        bail!("the archive download was rejected with HTTP {status}");
    }
    clear_directory(&root).context("cannot clear the workspace before restoring it")?;

    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>(TRANSFER_CHUNKS);
    let url = transfer.url.clone();
    let producer = tokio::spawn(async move {
        if let Err(message) = stream_download(client, response, url, headers, &tx).await {
            let _ = tx.send(Err(message)).await;
        }
    });
    let task_root = root.clone();
    let extraction = tokio::task::spawn_blocking(move || {
        restore_from_reader(ChannelReader::new(rx), &task_root, &expected)
    });
    match extraction.await {
        Ok(result) => {
            if result.is_err() {
                producer.abort();
            }
            let _ = producer.await;
            result
        }
        Err(error) => {
            producer.abort();
            let _ = producer.await;
            let _ = clear_directory(&root);
            Err(anyhow!("the archive restore did not finish: {error}"))
        }
    }
}

/// Streams one download into `tx`, resuming a broken response with `Range`
/// requests only when the first response declared the complete length.
///
/// The replacement response continues into the same channel, so the decoder
/// and SHA-256 hasher never see more than one continuous byte stream.
async fn stream_download(
    client: reqwest::Client,
    mut response: reqwest::Response,
    url: reqwest::Url,
    headers: HeaderMap,
    tx: &mpsc::Sender<Result<Vec<u8>, String>>,
) -> Result<(), String> {
    let total = response.content_length();
    let mut offset = 0_u64;
    let mut resumes = 0;
    loop {
        let failure = loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    offset += chunk.len() as u64;
                    if tx.send(Ok(chunk.to_vec())).await.is_err() {
                        return Ok(());
                    }
                }
                Ok(None) if total.is_none_or(|size| offset == size) => return Ok(()),
                Ok(None) => break format!("the archive download ended after {offset} bytes"),
                Err(error) => break format!("the archive download failed: {}", http_error(error)),
            }
        };
        let Some(total) = total.filter(|size| offset < *size) else {
            return Err(failure);
        };
        response = loop {
            if resumes >= MAX_DOWNLOAD_RESUMES {
                return Err(format!(
                    "{failure}; {MAX_DOWNLOAD_RESUMES} resume attempts were not enough"
                ));
            }
            resumes += 1;
            tokio::time::sleep(RESUME_BACKOFF).await;
            if let Ok(next) = client
                .get(url.clone())
                .headers(headers.clone())
                .header(RANGE, format!("bytes={offset}-"))
                .send()
                .await
            {
                break next;
            }
        };
        // A 200 would replay the prefix. An open-ended range must cover
        // exactly the rest of the originally sized object, in one response.
        let expected = format!("bytes {offset}-{}/{total}", total - 1);
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
            || response
                .headers()
                .get(CONTENT_RANGE)
                .is_none_or(|value| value != expected.as_str())
            || response.content_length() != Some(total - offset)
        {
            return Err("the archive download did not resume at the requested byte range".into());
        }
    }
}

/// Parses the transfer URL file.
fn parse_transfer_url(text: &str) -> Result<reqwest::Url> {
    let line = text.trim_end_matches(['\r', '\n']);
    parse_transfer_url_value(line)
}

/// Parses one HTTP(S) URL that must not carry credentials or whitespace.
fn parse_transfer_url_value(line: &str) -> Result<reqwest::Url> {
    if line.is_empty() {
        bail!("the transfer URL is empty");
    }
    if line
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        bail!("the transfer URL must be a single line without whitespace");
    }
    let url = reqwest::Url::parse(line).context("the transfer URL is not a valid URL")?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("the transfer URL must use http or https");
    }
    if url.host_str().is_none() {
        bail!("the transfer URL has no host");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("the transfer URL must not carry credentials");
    }
    Ok(url)
}

/// Parses the transfer headers JSON object.
fn parse_transfer_headers(text: &str) -> Result<HeaderMap> {
    let entries: BTreeMap<String, String> = serde_json::from_str(text)
        .context("the transfer headers must be a JSON object of string values")?;
    parse_transfer_header_entries(entries)
}

/// Converts a manifest's headers object into signed request headers.
fn parse_transfer_header_entries(entries: BTreeMap<String, String>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (name, value) in entries {
        let name =
            HeaderName::from_bytes(name.as_bytes()).context("a transfer header name is invalid")?;
        if name == TRANSFER_ENCODING {
            bail!("the transfer headers must not set {TRANSFER_ENCODING}");
        }
        let value = HeaderValue::from_str(&value).context("a transfer header value is invalid")?;
        headers.insert(name, value);
    }
    Ok(headers)
}

/// Builds the HTTP client for one transfer direction.
///
/// Redirects are never followed: S3 answers a missing signature with a `3xx`
/// redirect, and following it would send the signed headers to another host.
/// A proxy is bypassed for the same reason. Reads time out after
/// [`IDLE_TIMEOUT`]; uploads have no total deadline and use a progress
/// watchdog instead.
fn transfer_client(read_timeout: Option<Duration>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .no_proxy();
    if let Some(timeout) = read_timeout {
        builder = builder.read_timeout(timeout);
    }
    builder.build().map_err(|error| {
        anyhow!(
            "cannot build the archive transfer client: {}",
            http_error(error)
        )
    })
}

/// The request error without its URL, which carries the pre-signed signature.
fn http_error(error: reqwest::Error) -> String {
    error.without_url().to_string()
}

/// Reports whether a `PUT` response accepted the archive.
fn upload_status(response: Result<reqwest::Response, reqwest::Error>) -> Result<()> {
    let response =
        response.map_err(|error| anyhow!("the archive upload failed: {}", http_error(error)))?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    if status.is_redirection() {
        bail!("the archive upload was redirected (HTTP {status}); redirects are not followed");
    }
    bail!("the archive upload was rejected with HTTP {status}");
}

/// Writes the compact result message the Supervisor reads on success.
///
/// Kubernetes reads it from the termination log. When `NEHA_XFER_RESULT=stdout`
/// the same JSON is printed as one standalone stdout line instead, and the
/// termination log is neither written nor required.
fn write_archive_result(path: &Path, summary: &ArchiveSummary) -> Result<()> {
    let message =
        serde_json::to_string(summary).context("cannot encode the archive termination message")?;
    if std::env::var(XFER_RESULT_ENV).is_ok_and(|value| value == "stdout") {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{message}").context("cannot write the archive result to stdout")?;
        stdout
            .flush()
            .context("cannot write the archive result to stdout")?;
        return Ok(());
    }
    std::fs::write(path, message)
        .with_context(|| format!("cannot write the termination log {}", path.display()))
}

/// The first pack pass: measures the archive without contacting the network.
fn first_pass(workspace: &Path, limit: u64) -> Result<ArchiveSummary, PackError> {
    let exceeded = Arc::new(AtomicBool::new(false));
    let observed = Arc::new(AtomicU64::new(0));
    let sink = DigestSink {
        hasher: Sha256::new(),
        bytes: 0,
        limit,
        exceeded: Arc::clone(&exceeded),
        observed: Arc::clone(&observed),
    };
    match write_archive(workspace, sink) {
        Ok(sink) => {
            let (sha256, bytes) = sink.finish();
            Ok(ArchiveSummary {
                sha256,
                bytes,
                parts: None,
            })
        }
        Err(error) => {
            if exceeded.load(Ordering::Relaxed) {
                Err(PackError::TooLarge {
                    bytes: observed.load(Ordering::Relaxed),
                    limit,
                })
            } else {
                Err(classify_pack_error(error))
            }
        }
    }
}

/// Turns an archive-walk error into its typed packing failure.
fn classify_pack_error(error: anyhow::Error) -> PackError {
    if let Some(sparse) = error.downcast_ref::<SparseFileError>() {
        return PackError::SparseFile {
            path: sparse.path.clone(),
        };
    }
    PackError::Failed(error)
}

/// The second pack pass: produces the identical archive into the upload
/// channel and hashes what it produced.
fn second_pass(
    workspace: &Path,
    tx: mpsc::Sender<Result<Vec<u8>, io::Error>>,
    cancel: tokio::sync::watch::Receiver<bool>,
    handle: tokio::runtime::Handle,
) -> Result<ArchiveSummary> {
    let sink = ChannelSink {
        hasher: Sha256::new(),
        bytes: 0,
        tx,
        cancel,
        handle,
    };
    let sink = write_archive(workspace, sink)?;
    let (sha256, bytes) = sink.finish();
    Ok(ArchiveSummary {
        sha256,
        bytes,
        parts: None,
    })
}

/// Writes one deterministic `tar.gz` of `workspace` into `out`.
fn write_archive<W: Write>(workspace: &Path, mut out: W) -> Result<W> {
    write_archive_into(workspace, &mut out)?;
    Ok(out)
}

/// Writes one deterministic `tar.gz` of `workspace` into `out`, leaving the
/// writer available to the caller even when the pass fails.
fn write_archive_into<W: Write>(workspace: &Path, out: &mut W) -> Result<()> {
    let root = workspace_root(workspace)?;
    let encoder = GzBuilder::new().mtime(0).write(out, Compression::default());
    let mut builder = Builder::new(encoder);
    append_tree(&mut builder, &root, Path::new(""), &root)?;
    let encoder = builder
        .into_inner()
        .context("cannot finish the tar stream")?;
    encoder.finish().context("cannot finish the gzip stream")?;
    Ok(())
}

/// Returns the canonical path of an existing Workspace directory.
fn workspace_root(workspace: &Path) -> Result<PathBuf> {
    let root = std::fs::canonicalize(workspace)
        .with_context(|| format!("cannot resolve the workspace {}", workspace.display()))?;
    let metadata = std::fs::metadata(&root)
        .with_context(|| format!("cannot inspect the workspace {}", root.display()))?;
    if !metadata.is_dir() {
        bail!("the workspace {} is not a directory", root.display());
    }
    Ok(root)
}

/// Appends every archivable entry under `directory` in sorted order.
///
/// The traversal is depth-first over names sorted by their raw `OsStr` bytes;
/// each header is normalized to mtime 0, uid/gid 0, empty user/group names,
/// and a mode masked to `0o777`, so the bytes depend only on paths, contents,
/// entry types, symlink targets, and permission bits.
fn append_tree<W: Write>(
    builder: &mut Builder<W>,
    root: &Path,
    relative: &Path,
    directory: &Path,
) -> Result<()> {
    let mut children = std::fs::read_dir(directory)
        .with_context(|| {
            format!(
                "cannot read the workspace directory {}",
                directory.display()
            )
        })?
        .collect::<io::Result<Vec<_>>>()
        .with_context(|| {
            format!(
                "cannot list the workspace directory {}",
                directory.display()
            )
        })?;
    // A tag marks a subdirectory, never the volume containing all Bot folders.
    if !relative.as_os_str().is_empty()
        && let Some(tag) = children
            .iter()
            .find(|entry| entry.file_name() == CACHEDIR_TAG_NAME)
        && has_valid_cachedir_tag(&tag.path())?
    {
        children.retain(|entry| entry.file_name() == CACHEDIR_TAG_NAME);
    }
    children.sort_by_key(std::fs::DirEntry::file_name);
    for child in children {
        let name = child.file_name();
        let relative = relative.join(&name);
        if is_chromium_singleton(&name) {
            continue;
        }
        let path = child.path();
        let metadata = std::fs::symlink_metadata(&path)
            .with_context(|| format!("cannot inspect {}", relative.display()))?;
        #[cfg(unix)]
        if let Some(action) = special_entry(&metadata) {
            match action {
                SpecialEntry::Skip => continue,
                SpecialEntry::Reject => {
                    bail!(
                        "the workspace contains a device file, which cannot be archived: {}",
                        relative.display()
                    );
                }
            }
        }
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            let target = std::fs::read_link(&path)
                .with_context(|| format!("cannot read the symlink {}", relative.display()))?;
            if symlink_target_resolves_inside(root, &relative, &target, |link| {
                link_is_archivable(root, link)
            }) {
                let mut header = archive_header(EntryType::Symlink, entry_mode(&metadata), 0)?;
                builder
                    .append_link(&mut header, &relative, &target)
                    .with_context(|| {
                        format!("cannot archive the symlink {}", relative.display())
                    })?;
            }
            continue;
        }
        if file_type.is_dir() {
            if is_excluded_cache_dir(&relative) {
                continue;
            }
            let mut header = archive_header(EntryType::Directory, entry_mode(&metadata), 0)?;
            builder
                .append_data(&mut header, &relative, io::empty())
                .with_context(|| format!("cannot archive the directory {}", relative.display()))?;
            append_tree(builder, root, &relative, &path)?;
            continue;
        }
        if file_type.is_file() {
            let file = std::fs::File::open(&path)
                .with_context(|| format!("cannot open {}", relative.display()))?;
            let file_metadata = file
                .metadata()
                .with_context(|| format!("cannot inspect {}", relative.display()))?;
            if is_sparse(&file, &file_metadata)
                .with_context(|| format!("cannot check for holes in {}", relative.display()))?
            {
                return Err(SparseFileError {
                    path: relative.clone(),
                }
                .into());
            }
            let size = file_metadata.len();
            let mut header = archive_header(EntryType::Regular, entry_mode(&file_metadata), size)?;
            builder
                .append_data(&mut header, &relative, LimitedReader::new(file, size))
                .with_context(|| format!("cannot archive {}", relative.display()))?;
            continue;
        }
        bail!(
            "the workspace entry {} has an unsupported file type",
            relative.display()
        );
    }
    Ok(())
}

const CACHEDIR_TAG_NAME: &str = "CACHEDIR.TAG";
const CACHEDIR_TAG_SIGNATURE: &[u8] = b"Signature: 8a477f597d28d172789f06886806bc55";

fn has_valid_cachedir_tag(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if !metadata.is_file() => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    let mut prefix = Vec::new();
    std::fs::File::open(path)?
        .take(CACHEDIR_TAG_SIGNATURE.len() as u64)
        .read_to_end(&mut prefix)?;
    Ok(prefix == CACHEDIR_TAG_SIGNATURE)
}

fn is_excluded_cache_dir(relative: &Path) -> bool {
    [
        ".cache",
        ".window-manager",
        ".pnpm-store",
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".uv-cache",
        ".npm/_cacache",
        ".yarn/cache",
        ".cargo/registry/cache",
        ".cargo/registry/src",
        ".rustup/tmp",
        ".pip/cache",
    ]
    .iter()
    .any(|suffix| relative.ends_with(suffix))
}

/// A `..` after an omitted symlink can escape on restore even when it stayed
/// inside the source volume. Don't rely on such links to validate a chain.
fn link_is_archivable(root: &Path, link: &Path) -> bool {
    let Ok(relative) = link.strip_prefix(root) else {
        return false;
    };
    relative
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .all(|dir| {
            !is_excluded_cache_dir(dir)
                && matches!(
                    has_valid_cachedir_tag(&root.join(dir).join(CACHEDIR_TAG_NAME)),
                    Ok(false)
                )
        })
        && !relative.iter().any(is_chromium_singleton)
}

/// Whether a name is one of Chromium's per-profile singleton files.
///
/// Chromium creates these beside the profile as a symlink, socket, or cookie
/// file, and a restored Workspace must not carry the stale lock or socket.
/// The exact names are skipped wherever they appear in the Workspace.
fn is_chromium_singleton(name: &OsStr) -> bool {
    matches!(
        name.to_str(),
        Some("SingletonLock" | "SingletonSocket" | "SingletonCookie")
    )
}

/// What the packer does with one special Unix file type.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpecialEntry {
    /// Sockets and FIFOs are ephemeral and left out of the archive.
    Skip,
    /// Device files are refused so the Worker never archives one.
    Reject,
}

/// Classifies a special file from its raw Unix mode.
#[cfg(unix)]
fn special_entry(metadata: &std::fs::Metadata) -> Option<SpecialEntry> {
    use std::os::unix::fs::MetadataExt as _;
    special_kind(metadata.mode())
}

#[cfg(unix)]
fn special_kind(mode: u32) -> Option<SpecialEntry> {
    match mode & S_IFMT {
        S_IFSOCK | S_IFIFO => Some(SpecialEntry::Skip),
        S_IFBLK | S_IFCHR => Some(SpecialEntry::Reject),
        _ => None,
    }
}

/// Returns a file's permission bits, masked to the ordinary `rwx` bits.
#[cfg(unix)]
fn entry_mode(metadata: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn entry_mode(metadata: &std::fs::Metadata) -> u32 {
    if metadata.is_dir() { 0o755 } else { 0o644 }
}

/// Builds one normalized tar header for a deterministic archive.
fn archive_header(entry_type: EntryType, mode: u32, size: u64) -> Result<Header> {
    let mut header = Header::new_gnu();
    header.set_entry_type(entry_type);
    header.set_mode(mode);
    header.set_size(size);
    header.set_mtime(0);
    header.set_uid(0);
    header.set_gid(0);
    header
        .set_username("")
        .context("cannot encode a tar user name")?;
    header
        .set_groupname("")
        .context("cannot encode a tar group name")?;
    header
        .set_device_major(0)
        .context("cannot encode a tar device major")?;
    header
        .set_device_minor(0)
        .context("cannot encode a tar device minor")?;
    Ok(header)
}

/// One component still to walk while resolving a symlink target.
enum PathStep {
    Normal(OsString),
    Parent,
    Cur,
}

/// Splits a target path into its optional absolute base and remaining steps.
fn target_steps(target: &Path) -> Option<(Option<PathBuf>, Vec<PathStep>)> {
    let mut base = None;
    let mut steps = Vec::new();
    for component in target.components() {
        match component {
            Component::Prefix(prefix) => {
                if base.is_some() {
                    return None;
                }
                base = Some(PathBuf::from(prefix.as_os_str()));
            }
            Component::RootDir => match &mut base {
                Some(path) => path.push("/"),
                None => base = Some(PathBuf::from("/")),
            },
            Component::CurDir => steps.push(PathStep::Cur),
            Component::ParentDir => steps.push(PathStep::Parent),
            Component::Normal(name) => steps.push(PathStep::Normal(name.to_os_string())),
        }
    }
    if base.is_some() != target.is_absolute() {
        return None;
    }
    Some((base, steps))
}

/// Reports whether a symlink at `link_relative` with `target` really resolves
/// inside `root`.
///
/// The target is walked one component at a time with `symlink_metadata` and
/// `read_link`, as the kernel would, so a `..` after another symlink is judged
/// against that symlink's target. Only relative targets are accepted: a
/// Workspace keeps its links inside itself, so every absolute target is
/// refused. A missing component continues lexically (a dangling link stays
/// checkable), but the number of missing components is tracked so that a `..`
/// returning to a real directory resumes the filesystem check below it; `..`
/// may never step outside `root`, and a chain or cycle past
/// [`MAX_SYMLINK_EXPANSIONS`] expansions is refused. Every inspection error
/// fails closed.
fn symlink_target_resolves_inside(
    root: &Path,
    link_relative: &Path,
    target: &Path,
    can_follow: impl Fn(&Path) -> bool,
) -> bool {
    if target.as_os_str().is_empty() || target.as_os_str().as_encoded_bytes().contains(&0) {
        return false;
    }
    let Some((base, steps)) = target_steps(target) else {
        return false;
    };
    // Absolute targets are refused: a relocated Workspace cannot carry a link
    // that names a host path, even one that happens to land under `root`.
    if base.is_some() {
        return false;
    }
    let mut current = match link_relative.parent() {
        Some(parent) => root.join(parent),
        None => root.to_path_buf(),
    };
    let mut pending = VecDeque::from(steps);
    let mut expansions = 0_usize;
    let mut missing_depth = 0_usize;
    while let Some(step) = pending.pop_front() {
        match step {
            PathStep::Cur => {}
            PathStep::Parent => {
                if missing_depth > 0 {
                    current.pop();
                    missing_depth -= 1;
                } else if current == root || !current.pop() {
                    return false;
                }
            }
            PathStep::Normal(name) => {
                if missing_depth > 0 {
                    current.push(name);
                    missing_depth += 1;
                    continue;
                }
                let candidate = current.join(&name);
                match std::fs::symlink_metadata(&candidate) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        expansions += 1;
                        if expansions > MAX_SYMLINK_EXPANSIONS || !can_follow(&candidate) {
                            return false;
                        }
                        let Ok(link_target) = std::fs::read_link(&candidate) else {
                            return false;
                        };
                        if link_target.as_os_str().is_empty() {
                            return false;
                        }
                        let Some((link_base, link_steps)) = target_steps(&link_target) else {
                            return false;
                        };
                        // A link to an absolute target is refused even when the
                        // link itself lives inside the Workspace.
                        if link_base.is_some() {
                            return false;
                        }
                        for step in link_steps.into_iter().rev() {
                            pending.push_front(step);
                        }
                    }
                    Ok(metadata) => {
                        if !metadata.is_dir() && !pending.is_empty() {
                            return false;
                        }
                        current = candidate;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        current = candidate;
                        missing_depth = 1;
                    }
                    Err(_) => return false,
                }
            }
        }
    }
    current.starts_with(root)
}

/// Reports whether a regular file has holes that reading would fill.
///
/// `st_blocks` can undercount dense data during delayed allocation. Only pay
/// for a hole probe on suspect files; on unsupported filesystems keep refusing
/// to turn potential holes into allocated bytes on restore.
#[cfg(unix)]
fn is_sparse(file: &std::fs::File, metadata: &std::fs::Metadata) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;
    let size = metadata.len();
    if metadata.blocks().saturating_mul(512) >= size {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    return has_hole(file, size);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        Ok(true)
    }
}

#[cfg(target_os = "linux")]
fn has_hole(file: &std::fs::File, size: u64) -> io::Result<bool> {
    use rustix::fs::{SeekFrom, seek};
    use rustix::io::Errno;

    let hole = seek(file, SeekFrom::Hole(0));
    seek(file, SeekFrom::Start(0))?;
    match hole {
        Ok(offset) => Ok(offset < size),
        Err(Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS) => Ok(true),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
fn is_sparse(_file: &std::fs::File, _metadata: &std::fs::Metadata) -> io::Result<bool> {
    Ok(false)
}

/// Reads a file for exactly the archived size, refusing a file that shrank.
struct LimitedReader<R> {
    inner: R,
    remaining: u64,
}

impl<R> LimitedReader<R> {
    fn new(inner: R, expected: u64) -> Self {
        Self {
            inner,
            remaining: expected,
        }
    }
}

impl<R: Read> Read for LimitedReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 || buffer.is_empty() {
            return Ok(0);
        }
        let limit = buffer
            .len()
            .min(usize::try_from(self.remaining).unwrap_or(usize::MAX));
        let target = &mut buffer[..limit];
        let mut filled = 0;
        while filled < target.len() {
            match self.inner.read(&mut target[filled..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "a file shrank while it was archived",
                    ));
                }
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.remaining -= filled as u64;
        Ok(filled)
    }
}

/// Hashes and counts compressed archive bytes in the first pack pass.
struct DigestSink {
    hasher: Sha256,
    bytes: u64,
    limit: u64,
    exceeded: Arc<AtomicBool>,
    observed: Arc<AtomicU64>,
}

impl DigestSink {
    fn finish(self) -> (String, u64) {
        (hex_digest(&Sha256::finalize(self.hasher)), self.bytes)
    }
}

impl io::Write for DigestSink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.hasher.update(buffer);
        self.bytes = self.bytes.saturating_add(buffer.len() as u64);
        self.observed.store(self.bytes, Ordering::Relaxed);
        if self.bytes > self.limit {
            self.exceeded.store(true, Ordering::Relaxed);
            return Err(io::Error::other(
                "the compressed archive exceeds its size limit",
            ));
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Hashes the second pack pass while handing chunks to the HTTP body stream.
struct ChannelSink {
    hasher: Sha256,
    bytes: u64,
    tx: mpsc::Sender<Result<Vec<u8>, io::Error>>,
    cancel: tokio::sync::watch::Receiver<bool>,
    handle: tokio::runtime::Handle,
}

impl ChannelSink {
    fn finish(self) -> (String, u64) {
        (hex_digest(&Sha256::finalize(self.hasher)), self.bytes)
    }
}

impl io::Write for ChannelSink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.hasher.update(buffer);
        self.bytes = self.bytes.saturating_add(buffer.len() as u64);
        if *self.cancel.borrow() {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the upload was cancelled",
            ));
        }
        let chunk = Ok(buffer.to_vec());
        match self.tx.try_send(chunk) {
            Ok(()) => Ok(buffer.len()),
            Err(mpsc::error::TrySendError::Full(returned)) => {
                let tx = &self.tx;
                let cancel = &mut self.cancel;
                self.handle.block_on(async {
                    tokio::select! {
                        biased;
                        changed = cancel.wait_for(|&cancelled| cancelled) => {
                            let _ = changed;
                            Err(io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "the upload was cancelled",
                            ))
                        }
                        sent = tx.send(returned) => sent.map(|()| buffer.len()).map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::BrokenPipe,
                                "the upload stream closed",
                            )
                        }),
                    }
                })
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the upload stream closed",
            )),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads a restored archive from the download channel.
struct ChannelReader {
    rx: mpsc::Receiver<Result<Vec<u8>, String>>,
    buffer: Vec<u8>,
    offset: usize,
    done: bool,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<Result<Vec<u8>, String>>) -> Self {
        Self {
            rx,
            buffer: Vec::new(),
            offset: 0,
            done: false,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.offset < self.buffer.len() {
                let count = (self.buffer.len() - self.offset).min(out.len());
                out[..count].copy_from_slice(&self.buffer[self.offset..self.offset + count]);
                self.offset += count;
                if self.offset == self.buffer.len() {
                    self.buffer.clear();
                    self.offset = 0;
                }
                return Ok(count);
            }
            if self.done {
                return Ok(0);
            }
            match self.rx.blocking_recv() {
                Some(Ok(chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    self.buffer = chunk;
                    self.offset = 0;
                }
                Some(Err(message)) => {
                    self.done = true;
                    return Err(io::Error::other(message));
                }
                None => {
                    self.done = true;
                    return Ok(0);
                }
            }
        }
    }
}

/// Hashes and counts the raw compressed bytes of a download.
struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
    bytes: u64,
}

impl<R: Read> HashingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    fn finish(self) -> ArchiveSummary {
        ArchiveSummary {
            sha256: hex_digest(&Sha256::finalize(self.hasher)),
            bytes: self.bytes,
            parts: None,
        }
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(out)?;
        if read > 0 {
            self.hasher.update(&out[..read]);
            self.bytes += read as u64;
        }
        Ok(read)
    }
}

/// Extracts one archive from `reader` into an empty `root`, clearing `root`
/// when extraction fails or the complete stream does not match `expected`.
fn restore_from_reader<R: Read>(reader: R, root: &Path, expected: &str) -> Result<ArchiveSummary> {
    let mut raw = HashingReader::new(reader);
    let outcome = match extract_archive(&mut raw, root) {
        Ok(()) => {
            let summary = raw.finish();
            if summary.sha256 == expected {
                Ok(summary)
            } else {
                Err(anyhow!(
                    "the restored archive does not match the expected SHA-256: expected {expected}, got {}",
                    summary.sha256
                ))
            }
        }
        Err(error) => Err(error),
    };
    match outcome {
        Ok(summary) => Ok(summary),
        Err(error) => {
            if let Err(clear_error) = clear_directory(root) {
                return Err(error.context(format!(
                    "cannot clear the workspace after a failed restore: {clear_error}"
                )));
            }
            Err(error)
        }
    }
}

/// Validates and extracts every tar entry, drains the complete compressed
/// stream, and then verifies every restored symlink against the restored tree.
fn extract_archive<R: Read>(raw: &mut R, root: &Path) -> Result<()> {
    let mut magic = [0_u8; 4];
    let mut filled = 0;
    while filled < magic.len() {
        match raw.read(&mut magic[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => {
                return Err(error).context("the archive stream cannot be read");
            }
        }
    }
    if filled == 0 {
        bail!("the archive is empty");
    }
    // The format probe consumed these bytes, so replay them ahead of the
    // still-unread stream for whichever decoder is selected.
    let mut prefix = std::io::Cursor::new(magic[..filled].to_vec()).chain(&mut *raw);
    let mut seen = HashSet::new();
    let mut directories = BTreeMap::new();
    if magic[..filled].starts_with(&GZIP_MAGIC) {
        let decoder = MultiGzDecoder::new(&mut prefix);
        let mut decoder = extract_tar_entries(decoder, root, &mut seen, &mut directories)?;
        // MultiGzDecoder consumes every member and validates each member's CRC;
        // non-gzip bytes after a member are an invalid next header.
        io::copy(&mut decoder, &mut io::sink()).context("the gzip stream cannot be finished")?;
        let trailing = decoder.into_inner();
        let mut probe = [0_u8; 1];
        if trailing
            .read(&mut probe)
            .context("the archive stream cannot be finished")?
            != 0
        {
            bail!("the archive has trailing data after its gzip stream");
        }
    } else if filled == magic.len() && magic == ZSTD_MAGIC {
        let decoder = zstd::stream::read::Decoder::new(&mut prefix)
            .context("the zstd archive cannot be decoded")?;
        let mut decoder = extract_tar_entries(decoder, root, &mut seen, &mut directories)?;
        io::copy(&mut decoder, &mut io::sink()).context("the zstd stream cannot be finished")?;
        let mut trailing = decoder.finish();
        let mut probe = [0_u8; 1];
        if trailing
            .read(&mut probe)
            .context("the archive stream cannot be finished")?
            != 0
        {
            bail!("the archive has trailing data after its zstd stream");
        }
    } else {
        bail!("the archive is neither gzip nor zstd");
    }
    validate_workspace_symlinks(root)?;
    apply_directory_modes(root, &directories)
}

/// Reads every tar entry from one decoder and returns that decoder so the
/// remaining compressed stream can be drained and validated.
fn extract_tar_entries<R: Read>(
    decoder: R,
    root: &Path,
    seen: &mut HashSet<PathBuf>,
    directories: &mut BTreeMap<PathBuf, u32>,
) -> Result<R> {
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries().context("the archive cannot be read")? {
        let mut entry = entry.context("an archive entry cannot be read")?;
        extract_entry(&mut entry, root, seen, directories)?;
    }
    Ok(archive.into_inner())
}

/// Validates one entry and writes it inside `root`.
fn extract_entry<R: Read>(
    entry: &mut Entry<'_, R>,
    root: &Path,
    seen: &mut HashSet<PathBuf>,
    directories: &mut BTreeMap<PathBuf, u32>,
) -> Result<()> {
    let relative = validate_entry_path(&entry.path_bytes())?;
    let entry_type = entry.header().entry_type();
    if !seen.insert(relative.clone()) {
        bail!("the archive lists {} more than once", relative.display());
    }
    match entry_type {
        EntryType::Directory => {
            let mode = entry
                .header()
                .mode()
                .context("an archive directory has no usable mode")?
                & 0o777;
            let path = root.join(&relative);
            ensure_parents(root, &relative, directories)?;
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if !metadata.file_type().is_dir() {
                        bail!(
                            "the archive path {} conflicts with an existing entry",
                            relative.display()
                        );
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    create_directory(&path, &relative)?;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("cannot inspect the archive path {}", relative.display())
                    });
                }
            }
            directories.insert(relative, mode);
            Ok(())
        }
        EntryType::Regular => {
            let mode = entry
                .header()
                .mode()
                .context("an archive file has no usable mode")?
                & 0o777;
            ensure_parents(root, &relative, directories)?;
            let path = root.join(&relative);
            let mut file = open_new_file(&path, &relative)?;
            let expected = entry.size();
            let written = io::copy(entry, &mut file)
                .with_context(|| format!("cannot restore the file {}", relative.display()))?;
            if written != expected {
                bail!(
                    "the archive file {} ended after {written} of {expected} bytes",
                    relative.display()
                );
            }
            apply_file_owner(&file)?;
            set_file_mode(&file, mode)
                .with_context(|| format!("cannot set permissions on {}", relative.display()))?;
            Ok(())
        }
        EntryType::Symlink => {
            let target_bytes = entry
                .link_name_bytes()
                .context("an archive symlink has no target")?;
            let target = validate_symlink_target(&relative, &target_bytes)?;
            ensure_parents(root, &relative, directories)?;
            let path = root.join(&relative);
            ensure_absent(&path, &relative)?;
            create_symlink(&target, &path, &relative)?;
            apply_path_owner(&path, true)?;
            Ok(())
        }
        EntryType::Link => bail!(
            "the archive contains a hard link entry, which is not accepted (hard-link identity is not preserved): {}",
            relative.display()
        ),
        EntryType::Char | EntryType::Block | EntryType::Fifo => bail!(
            "the archive contains a special file entry, which is not accepted: {}",
            relative.display()
        ),
        other => bail!(
            "the archive contains an unsupported entry type {other:?}: {}",
            relative.display()
        ),
    }
}

/// Verifies that every symlink in the restored tree resolves inside `root`.
///
/// A symlink's real resolution can change when a later archive entry creates
/// another symlink on its path, so this runs after every entry exists rather
/// than only when each symlink is created.
fn validate_workspace_symlinks(root: &Path) -> Result<()> {
    let mut pending = vec![PathBuf::new()];
    let mut links = Vec::new();
    while let Some(relative) = pending.pop() {
        let directory = root.join(&relative);
        let entries = std::fs::read_dir(&directory).with_context(|| {
            format!("cannot read the restored directory {}", relative.display())
        })?;
        for entry in entries {
            let entry = entry.with_context(|| {
                format!("cannot list the restored directory {}", relative.display())
            })?;
            let name = entry.file_name();
            let child = if relative.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                relative.join(&name)
            };
            let metadata = std::fs::symlink_metadata(entry.path())
                .with_context(|| format!("cannot inspect the restored path {}", child.display()))?;
            if metadata.file_type().is_symlink() {
                links.push(child);
            } else if metadata.file_type().is_dir() {
                pending.push(child);
            }
        }
    }
    links.sort();
    for relative in links {
        let target = std::fs::read_link(root.join(&relative))
            .with_context(|| format!("cannot read the restored symlink {}", relative.display()))?;
        if !symlink_target_resolves_inside(root, &relative, &target, |_| true) {
            bail!(
                "the restored symlink {} points outside the workspace or cannot be resolved",
                relative.display()
            );
        }
    }
    Ok(())
}

/// Turns raw tar path bytes into a clean relative path, refusing absolute
/// paths, `..`, and nul bytes.
fn validate_entry_path(bytes: &[u8]) -> Result<PathBuf> {
    if bytes.is_empty() {
        bail!("the archive contains an empty path");
    }
    if bytes[0] == b'/' {
        bail!("the archive contains an absolute path");
    }
    if bytes.contains(&0) {
        bail!("the archive contains a path with a nul byte");
    }
    #[cfg(windows)]
    if bytes.contains(&b'\\') {
        bail!("the archive contains a path with a backslash");
    }
    let mut relative = PathBuf::new();
    for segment in bytes.split(|byte| *byte == b'/') {
        if segment.is_empty() || segment == b"." {
            continue;
        }
        if segment == b".." {
            bail!("the archive contains a parent-directory path component");
        }
        relative.push(path_component(segment)?);
    }
    if relative.as_os_str().is_empty() {
        bail!("the archive entry has no path components");
    }
    Ok(relative)
}

#[cfg(unix)]
fn path_component(bytes: &[u8]) -> Result<OsString> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(OsString::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn path_component(bytes: &[u8]) -> Result<OsString> {
    let text = std::str::from_utf8(bytes)
        .context("an archive path component is not valid UTF-8 on this platform")?;
    Ok(OsString::from(text))
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> Result<PathBuf> {
    let text =
        std::str::from_utf8(bytes).context("an archive symlink target is not valid UTF-8")?;
    Ok(PathBuf::from(text))
}

/// Checks the raw shape of a tar symlink target before the link is created.
///
/// Containment is checked against the complete restored tree by
/// [`validate_workspace_symlinks`], because a target may resolve differently
/// once later archive entries exist.
fn validate_symlink_target(link_relative: &Path, bytes: &[u8]) -> Result<PathBuf> {
    if bytes.is_empty() {
        bail!(
            "the archive contains a symlink with an empty target: {}",
            link_relative.display()
        );
    }
    if bytes.contains(&0) {
        bail!("the archive contains a symlink target with a nul byte");
    }
    path_from_bytes(bytes)
}

/// Creates any missing parent directories of a relative archive path, failing
/// when an existing ancestor is not a real directory (including a symlink).
fn ensure_parents(
    root: &Path,
    relative: &Path,
    directories: &mut BTreeMap<PathBuf, u32>,
) -> Result<()> {
    let Some(parent) = relative.parent() else {
        return Ok(());
    };
    let mut current = root.to_path_buf();
    let mut step = PathBuf::new();
    for component in parent.components() {
        let Component::Normal(name) = component else {
            bail!(
                "the archive path {} is not a normal relative path",
                relative.display()
            );
        };
        current.push(name);
        step.push(name);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if !metadata.file_type().is_dir() {
                    bail!(
                        "the archive path {} conflicts with an existing entry",
                        relative.display()
                    );
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_directory(&current, &step)?;
                directories.entry(step.clone()).or_insert(0o755);
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("cannot inspect the archive path {}", step.display())
                });
            }
        }
    }
    Ok(())
}

/// Creates one restored directory with an owner-writable working mode until
/// every child exists and the archived mode is applied.
fn create_directory(path: &Path, relative: &Path) -> Result<()> {
    std::fs::create_dir(path).with_context(|| {
        format!(
            "cannot create the restored directory {}",
            relative.display()
        )
    })?;
    set_path_mode(path, 0o700).with_context(|| {
        format!(
            "cannot set permissions on the restored directory {}",
            relative.display()
        )
    })?;
    apply_path_owner(path, false)
}

/// Reports that a destination is still free before creating a symlink.
fn ensure_absent(path: &Path, relative: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => bail!(
            "the archive path {} conflicts with an existing entry",
            relative.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("cannot inspect the archive path {}", relative.display())),
    }
}

#[cfg(unix)]
fn open_new_file(path: &Path, relative: &Path) -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot create the restored file {}", relative.display()))
}

#[cfg(not(unix))]
fn open_new_file(path: &Path, relative: &Path) -> Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("cannot create the restored file {}", relative.display()))
}

#[cfg(unix)]
fn create_symlink(target: &Path, path: &Path, relative: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, path)
        .with_context(|| format!("cannot create the restored symlink {}", relative.display()))
}

#[cfg(not(unix))]
fn create_symlink(_target: &Path, _path: &Path, relative: &Path) -> Result<()> {
    bail!(
        "symlink entries are not supported on this platform: {}",
        relative.display()
    )
}

#[cfg(unix)]
fn set_file_mode(file: &std::fs::File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))
}

#[cfg(not(unix))]
fn set_file_mode(_file: &std::fs::File, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_path_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777))
}

#[cfg(not(unix))]
fn set_path_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Gives a restored file to the Worker when this process may do so.
///
/// A root Job changes the owner to `10001:10001` and fails if it cannot. A
/// Job already running as `10001` finds every entry it created already owned
/// by `10001:10001` and does nothing. Any other unprivileged uid (a local test
/// run) cannot change ownership and leaves the creating user's ownership.
#[cfg(unix)]
#[allow(unsafe_code)]
fn apply_file_owner(file: &std::fs::File) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = file
        .metadata()
        .context("cannot inspect a restored file's owner")?;
    if metadata.uid() == WORKER_UID && metadata.gid() == WORKER_GID {
        return Ok(());
    }
    // SAFETY: `geteuid` is a read-only syscall with no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::fchown(file, Some(WORKER_UID), Some(WORKER_GID))
            .context("cannot give a restored file to the Worker user")?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_file_owner(_file: &std::fs::File) -> Result<()> {
    Ok(())
}

/// Gives a restored directory or symlink to the Worker when this process may
/// do so; see [`apply_file_owner`] for the ownership policy.
#[cfg(unix)]
#[allow(unsafe_code)]
fn apply_path_owner(path: &Path, symlink: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot inspect the restored entry {}", path.display()))?;
    if metadata.uid() == WORKER_UID && metadata.gid() == WORKER_GID {
        return Ok(());
    }
    // SAFETY: `geteuid` is a read-only syscall with no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let result = if symlink {
            std::os::unix::fs::lchown(path, Some(WORKER_UID), Some(WORKER_GID))
        } else {
            std::os::unix::fs::chown(path, Some(WORKER_UID), Some(WORKER_GID))
        };
        result.with_context(|| {
            format!(
                "cannot give the restored entry to the Worker user: {}",
                path.display()
            )
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_path_owner(_path: &Path, _symlink: bool) -> Result<()> {
    Ok(())
}

/// Applies archived modes to directories after every child exists.
///
/// The deepest directories are changed first so a restrictive parent mode
/// never prevents a child from being updated.
fn apply_directory_modes(root: &Path, directories: &BTreeMap<PathBuf, u32>) -> Result<()> {
    let mut order: Vec<(PathBuf, u32)> = directories
        .iter()
        .map(|(path, mode)| (path.clone(), *mode))
        .collect();
    order.sort_by(|left, right| {
        right
            .0
            .components()
            .count()
            .cmp(&left.0.components().count())
            .then_with(|| left.0.cmp(&right.0))
    });
    for (relative, mode) in order {
        let path = root.join(&relative);
        set_path_mode(&path, mode).with_context(|| {
            format!(
                "cannot set permissions on the restored directory {}",
                relative.display()
            )
        })?;
    }
    Ok(())
}

/// Removes every entry under `root`, keeping `root` itself.
///
/// Only the named directory is removed; symlinks are unlinked rather than
/// followed, and directory modes are relaxed first so a failed restore with
/// restrictive archived modes can still be cleaned up.
pub fn clear_directory(root: &Path) -> io::Result<()> {
    let entries = std::fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let path = entry.path();
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_dir() {
            make_directories_writable(&path);
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn make_directories_writable(directory: &Path) {
    let _ = set_path_mode(directory, 0o700);
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(metadata) = std::fs::symlink_metadata(&path)
            && metadata.file_type().is_dir()
        {
            make_directories_writable(&path);
        }
    }
}

/// Formats a digest as lowercase hex.
fn hex_digest(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

/// Validates and lowercases an expected archive SHA-256.
fn normalize_sha256(value: &str) -> Result<String> {
    let value = value.trim();
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("the expected SHA-256 must be 64 hexadecimal digits");
    }
    Ok(value.to_ascii_lowercase())
}

/// Reads the expected archive SHA-256 the Supervisor passes to unpack.
fn expected_sha256_from_env() -> Result<String> {
    let value =
        std::env::var(XFER_SHA256_ENV).with_context(|| format!("{XFER_SHA256_ENV} is not set"))?;
    normalize_sha256(&value).with_context(|| format!("{XFER_SHA256_ENV} is not a usable SHA-256"))
}

fn xfer_directory() -> PathBuf {
    environment_path(XFER_DIR_ENV, DEFAULT_XFER_DIR)
}

#[cfg(any(test, feature = "test-support"))]
fn workspace_directory() -> PathBuf {
    workspace_directory_from_lookup(|name| std::env::var_os(name))
}

#[cfg(any(test, feature = "test-support"))]
fn workspace_directory_from_lookup(mut lookup: impl FnMut(&str) -> Option<OsString>) -> PathBuf {
    for name in [
        XFER_WORKSPACE_ENV,
        WORKER_WORKSPACE_ENV,
        LEGACY_WORKER_WORKSPACE_ENV,
    ] {
        if let Some(value) = lookup(name)
            && !value.is_empty()
        {
            return PathBuf::from(value);
        }
    }
    PathBuf::from(DEFAULT_WORKSPACE)
}

#[cfg(not(any(test, feature = "test-support")))]
fn workspace_directory() -> PathBuf {
    PathBuf::from(DEFAULT_WORKSPACE)
}

#[cfg(any(test, feature = "test-support"))]
fn termination_log_path() -> PathBuf {
    environment_path(XFER_TERMINATION_LOG_ENV, DEFAULT_TERMINATION_LOG)
}

#[cfg(not(any(test, feature = "test-support")))]
fn termination_log_path() -> PathBuf {
    PathBuf::from(DEFAULT_TERMINATION_LOG)
}

#[cfg(any(test, feature = "test-support"))]
fn archive_size_limit() -> Result<u64> {
    match std::env::var(XFER_MAX_BYTES_ENV) {
        Ok(value) => value
            .trim()
            .parse::<u64>()
            .with_context(|| format!("{XFER_MAX_BYTES_ENV} is not a byte count")),
        Err(_) => Ok(MAX_ARCHIVE_BYTES),
    }
}

#[cfg(not(any(test, feature = "test-support")))]
fn archive_size_limit() -> Result<u64> {
    Ok(MAX_ARCHIVE_BYTES)
}

fn environment_path(name: &str, default: &str) -> PathBuf {
    match std::env::var_os(name) {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(default),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, SystemTime};

    use flate2::read::GzDecoder;
    use flate2::{Compression, GzBuilder};
    use sha2::Sha256;
    use tar::{Builder, EntryType, Header};

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn write_file(root: &Path, relative: &str, contents: &[u8], mode: u32) -> PathBuf {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, contents).unwrap();
        set_mode(&path, mode);
        path
    }

    fn set_modified(path: &Path, seconds: u64) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
        )
        .unwrap();
    }

    struct TarEntry {
        path: String,
        kind: EntryType,
        mode: u32,
        uid: u64,
        gid: u64,
        mtime: u64,
        uname: Option<String>,
        gname: Option<String>,
        link: Option<String>,
        data: Vec<u8>,
    }

    fn read_archive(bytes: &[u8]) -> Vec<TarEntry> {
        let mut archive = tar::Archive::new(GzDecoder::new(bytes));
        let mut entries = Vec::new();
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let header = entry.header().clone();
            let path = entry.path().unwrap().to_string_lossy().into_owned();
            let link = entry
                .link_name()
                .unwrap()
                .map(|target| target.to_string_lossy().into_owned());
            let mut data = Vec::new();
            entry.read_to_end(&mut data).unwrap();
            entries.push(TarEntry {
                path,
                kind: header.entry_type(),
                mode: header.mode().unwrap(),
                uid: header.uid().unwrap(),
                gid: header.gid().unwrap(),
                mtime: header.mtime().unwrap(),
                uname: header.username().unwrap().map(str::to_owned),
                gname: header.groupname().unwrap().map(str::to_owned),
                link,
                data,
            });
        }
        entries
    }

    fn entry<'a>(entries: &'a [TarEntry], path: &str) -> &'a TarEntry {
        entries
            .iter()
            .find(|entry| entry.path == path)
            .unwrap_or_else(|| panic!("missing archive entry {path}"))
    }

    #[test]
    fn part_sink_reserves_a_part_only_while_collecting_its_bytes() {
        let (tx, mut rx) = mpsc::channel(2);
        let mut sink = PartSink::new(u64::MAX, 8, tx);
        assert_eq!(
            sink.buffer.capacity(),
            0,
            "creating a sink reserves no archive part"
        );

        sink.write_all(b"abcd").unwrap();
        assert_eq!(
            sink.buffer.capacity(),
            8,
            "a part allocates lazily on its first byte"
        );
        sink.write_all(b"efgh").unwrap();
        let (index, data) = rx.try_recv().unwrap();
        assert_eq!(index, 1);
        assert_eq!(data.as_slice(), b"abcdefgh");
        assert_eq!(
            sink.buffer.capacity(),
            0,
            "a sent part leaves no empty reservation"
        );

        sink.write_all(b"tail").unwrap();
        sink.send_current().unwrap();
        let (index, data) = rx.try_recv().unwrap();
        assert_eq!(index, 2);
        assert_eq!(data.as_slice(), b"tail");
        assert_eq!(
            sink.buffer.capacity(),
            0,
            "the final partial part leaves no empty reservation"
        );
    }

    #[test]
    fn transfer_files_refuse_unsafe_urls_and_headers() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("headers"), "{}").unwrap();
        for (text, accepted) in [
            ("http://127.0.0.1/object?sig=1\n", true),
            ("https://example.test/object", true),
            ("ftp://example.test/object", false),
            ("http://user:pass@example.test/object", false),
            ("http://example.test/a b", false),
            ("http://example.test/a\nb", false),
            ("", false),
        ] {
            std::fs::write(directory.path().join("url"), text).unwrap();
            assert_eq!(
                Transfer::load(directory.path()).is_ok(),
                accepted,
                "{text:?}"
            );
        }
        std::fs::write(directory.path().join("url"), "http://127.0.0.1/object\n").unwrap();
        for (headers, accepted) in [
            (r#"{"x-amz-server-side-encryption":"aws:kms"}"#, true),
            (r#"{"transfer-encoding":"chunked"}"#, false),
            (r#"{"bad header":"1"}"#, false),
            (r#"{"x-signature":"line\r\nInjected: 1"}"#, false),
            (r#"{"x-signature":42}"#, false),
            ("[]", false),
        ] {
            std::fs::write(directory.path().join("headers"), headers).unwrap();
            assert_eq!(
                Transfer::load(directory.path()).is_ok(),
                accepted,
                "{headers}"
            );
        }
        std::fs::remove_file(directory.path().join("headers")).unwrap();
        assert!(Transfer::load(directory.path()).is_err());
    }

    #[test]
    fn only_a_regular_cache_tag_in_a_subdirectory_can_exclude_its_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_file(root, "CACHEDIR.TAG", CACHEDIR_TAG_SIGNATURE, 0o644);
        write_file(root, "short/CACHEDIR.TAG", b"Signature: 8a477f", 0o644);
        write_file(root, "wrong/CACHEDIR.TAG", &[b'x'; 43], 0o644);
        let durable = [
            "short/data",
            "wrong/data",
            "linked/data",
            "file/.cache",
            "not.npm/_cacache/data",
        ];
        for path in durable {
            write_file(root, path, b"keep", 0o644);
        }
        std::os::unix::fs::symlink("../CACHEDIR.TAG", root.join("linked/CACHEDIR.TAG")).unwrap();
        let entries = read_archive(&write_archive(root, Vec::new()).unwrap());
        for path in durable {
            assert_eq!(entry(&entries, path).data, b"keep");
        }
    }

    #[test]
    fn packed_archives_are_byte_deterministic_and_normalize_headers() {
        let first = tempfile::tempdir().unwrap();
        let long = format!("deep/{}/file.txt", "a".repeat(120));
        write_file(first.path(), "docs/readme.md", b"hello\n", 0o644);
        write_file(first.path(), "bin/tool", b"#!/bin/sh\n", 0o755);
        write_file(first.path(), &long, b"long\n", 0o640);
        std::os::unix::fs::symlink("readme.md", first.path().join("docs/link")).unwrap();
        set_mode(&first.path().join("bin"), 0o755);
        set_mode(&first.path().join("docs"), 0o750);
        set_modified(&first.path().join("docs/readme.md"), 100);
        set_modified(&first.path().join("bin/tool"), 200);

        let archived = write_archive(first.path(), Vec::new()).unwrap();
        assert_eq!(
            &archived[..4],
            &[0x1f, 0x8b, 8, 0],
            "the gzip header has no filename or extra fields"
        );
        assert_eq!(&archived[4..8], &[0, 0, 0, 0], "the gzip mtime is zero");
        assert_eq!(archived[9], 255, "the gzip OS byte is fixed");

        let entries = read_archive(&archived);
        let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
        let expected = vec![
            "bin".to_owned(),
            "bin/tool".to_owned(),
            "deep".to_owned(),
            format!("deep/{}", "a".repeat(120)),
            long.clone(),
            "docs".to_owned(),
            "docs/link".to_owned(),
            "docs/readme.md".to_owned(),
        ];
        assert_eq!(paths, expected);
        for entry in &entries {
            assert_eq!(entry.uid, 0, "{} uid", entry.path);
            assert_eq!(entry.gid, 0, "{} gid", entry.path);
            assert_eq!(entry.mtime, 0, "{} mtime", entry.path);
            assert_eq!(
                entry.uname.as_deref().unwrap_or(""),
                "",
                "{} user name",
                entry.path
            );
            assert_eq!(
                entry.gname.as_deref().unwrap_or(""),
                "",
                "{} group name",
                entry.path
            );
        }
        assert_eq!(entry(&entries, "bin").kind, EntryType::Directory);
        assert_eq!(entry(&entries, "bin").mode, 0o755);
        assert_eq!(entry(&entries, "bin/tool").kind, EntryType::Regular);
        assert_eq!(entry(&entries, "bin/tool").mode, 0o755);
        assert_eq!(entry(&entries, "docs").mode, 0o750);
        assert_eq!(entry(&entries, "docs/readme.md").mode, 0o644);
        assert_eq!(entry(&entries, &long).mode, 0o640);
        assert_eq!(entry(&entries, "docs/link").kind, EntryType::Symlink);
        assert_eq!(
            entry(&entries, "docs/link").link.as_deref(),
            Some("readme.md")
        );

        // Different creation order and timestamps still yield the same bytes.
        let second = tempfile::tempdir().unwrap();
        write_file(second.path(), &long, b"long\n", 0o640);
        write_file(second.path(), "bin/tool", b"#!/bin/sh\n", 0o755);
        write_file(second.path(), "docs/readme.md", b"hello\n", 0o644);
        std::os::unix::fs::symlink("readme.md", second.path().join("docs/link")).unwrap();
        set_mode(&second.path().join("bin"), 0o755);
        set_mode(&second.path().join("docs"), 0o750);
        set_modified(&second.path().join("docs/readme.md"), 900);
        set_modified(&second.path().join("bin/tool"), 800);
        assert_eq!(write_archive(second.path(), Vec::new()).unwrap(), archived);
        assert_eq!(write_archive(first.path(), Vec::new()).unwrap(), archived);
    }

    #[test]
    fn packing_a_multi_chunk_file_is_repeatable_and_restores_its_bytes() {
        let workspace = tempfile::tempdir().unwrap();
        let mut bytes = vec![0_u8; 128 * 1024];
        let mut state = 0x1234_5678_9abc_def0_u64;
        for byte in &mut bytes {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            *byte = (state >> 33) as u8;
        }
        write_file(workspace.path(), "blob.bin", &bytes, 0o644);

        let archived = write_archive(workspace.path(), Vec::new()).unwrap();
        assert_eq!(
            write_archive(workspace.path(), Vec::new()).unwrap(),
            archived
        );
        let expected = hex_digest(&Sha256::digest(&archived));
        let target = tempfile::tempdir().unwrap();
        restore_from_reader(archived.as_slice(), target.path(), &expected).unwrap();
        assert_eq!(
            std::fs::read(target.path().join("blob.bin")).unwrap(),
            bytes
        );
    }

    #[test]
    #[allow(unsafe_code)]
    fn packing_skips_ephemeral_entries_keeps_in_volume_links_and_downgrades_hard_links() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path();
        write_file(workspace, "keep.txt", b"keep", 0o644);
        std::fs::hard_link(workspace.join("keep.txt"), workspace.join("hard.txt")).unwrap();
        write_file(workspace, ".browser/Cookies", b"cookie", 0o600);
        std::os::unix::fs::symlink("/tmp/elsewhere", workspace.join(".browser/SingletonLock"))
            .unwrap();
        std::os::unix::fs::symlink("/etc/passwd", workspace.join(".browser/SingletonCookie"))
            .unwrap();
        let _browser_socket =
            std::os::unix::net::UnixListener::bind(workspace.join(".browser/SingletonSocket"))
                .unwrap();
        std::fs::create_dir_all(workspace.join("nested")).unwrap();
        write_file(workspace, "nested/SingletonLock", b"lock", 0o644);
        write_file(workspace, "node_modules/pkg/tool.js", b"tool", 0o755);
        std::fs::create_dir_all(workspace.join("node_modules/.bin")).unwrap();
        std::os::unix::fs::symlink("../pkg/tool.js", workspace.join("node_modules/.bin/tool"))
            .unwrap();
        std::os::unix::fs::symlink("../keep.txt", workspace.join("node_modules/inside-link"))
            .unwrap();
        std::os::unix::fs::symlink("../outside", workspace.join("escape")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", workspace.join("absolute-escape")).unwrap();
        let absolute_inside = workspace.join("keep.txt");
        std::os::unix::fs::symlink(&absolute_inside, workspace.join("absolute-inside")).unwrap();
        std::os::unix::fs::symlink("/proc/self/cwd", workspace.join("absolute-proc")).unwrap();
        std::os::unix::fs::symlink("/etc/../workspace/a", workspace.join("absolute-normalized"))
            .unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(workspace.join("sock")).unwrap();
        let fifo = workspace.join("pipe");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: creates one new FIFO inside this test's temporary directory.
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

        let archived = write_archive(workspace, Vec::new()).unwrap();
        let entries = read_archive(&archived);
        let paths: Vec<String> = entries.iter().map(|entry| entry.path.clone()).collect();
        let expected: Vec<String> = [
            ".browser",
            ".browser/Cookies",
            "hard.txt",
            "keep.txt",
            "nested",
            "node_modules",
            "node_modules/.bin",
            "node_modules/.bin/tool",
            "node_modules/inside-link",
            "node_modules/pkg",
            "node_modules/pkg/tool.js",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(paths, expected);

        let hard = entry(&entries, "hard.txt");
        assert_eq!(
            hard.kind,
            EntryType::Regular,
            "a hard link is stored as a regular file"
        );
        assert_eq!(hard.data, b"keep");
        assert_eq!(entry(&entries, "keep.txt").data, b"keep");
        let tool = entry(&entries, "node_modules/.bin/tool");
        assert_eq!(tool.kind, EntryType::Symlink);
        assert_eq!(tool.link.as_deref(), Some("../pkg/tool.js"));
        assert_eq!(
            entry(&entries, "node_modules/inside-link").link.as_deref(),
            Some("../keep.txt")
        );
        assert!(!entries.iter().any(|entry| entry.path.contains("Singleton")));
        assert!(!entries.iter().any(|entry| entry.path == "escape"));
        assert!(!entries.iter().any(|entry| entry.path == "absolute-escape"));
        for skipped in ["absolute-inside", "absolute-proc", "absolute-normalized"] {
            assert!(
                !entries.iter().any(|entry| entry.path == skipped),
                "{skipped} was archived"
            );
        }
        assert!(!entries.iter().any(|entry| entry.path == "sock"));
        assert!(!entries.iter().any(|entry| entry.path == "pipe"));

        assert_eq!(special_kind(S_IFCHR | 0o600), Some(SpecialEntry::Reject));
        assert_eq!(special_kind(S_IFBLK | 0o600), Some(SpecialEntry::Reject));
        assert_eq!(special_kind(S_IFIFO | 0o600), Some(SpecialEntry::Skip));
        assert_eq!(special_kind(S_IFSOCK | 0o600), Some(SpecialEntry::Skip));
        assert_eq!(special_kind(0o100_644), None);
    }

    #[tokio::test]
    async fn packing_past_the_limit_is_archive_too_large_without_network_or_metadata() {
        let workspace = tempfile::tempdir().unwrap();
        let data = write_file(workspace.path(), "data.bin", &[7_u8; 4096], 0o644);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let xfer = tempfile::tempdir().unwrap();
        std::fs::write(
            xfer.path().join("url"),
            format!("http://{address}/object?signature=secret\n"),
        )
        .unwrap();
        std::fs::write(xfer.path().join("headers"), "{}").unwrap();
        let transfer = Transfer::load(xfer.path()).unwrap();
        let logs = tempfile::tempdir().unwrap();
        let log = logs.path().join("termination-log");

        let error = pack_with_limit(workspace.path(), &transfer, &log, 64)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("archive_too_large"), "{error}");
        match error {
            PackError::TooLarge { bytes, limit } => {
                assert!(bytes > 64);
                assert_eq!(limit, 64);
            }
            PackError::Failed(error) => panic!("expected archive_too_large, got {error:#}"),
            PackError::SparseFile { .. } => {
                panic!("expected archive_too_large, got a sparse-file error")
            }
        }
        assert!(!log.exists(), "a failure writes no success metadata");
        assert_eq!(std::fs::read(&data).unwrap(), vec![7_u8; 4096]);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "the size limit must fail the pack before it opens a connection"
        );
    }

    type RawEntry<'a> = (&'a [u8], EntryType, Option<&'a [u8]>, &'a [u8]);

    fn raw_tar(entries: &[RawEntry<'_>]) -> Vec<u8> {
        let mut builder = Builder::new(Vec::new());
        for (name, kind, link, data) in entries {
            let mut header = Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(if *kind == EntryType::Directory {
                0o755
            } else {
                0o644
            });
            header.set_size(data.len() as u64);
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            {
                let old = header.as_old_mut();
                old.name[..name.len()].copy_from_slice(name);
                if let Some(link) = link {
                    old.linkname[..link.len()].copy_from_slice(link);
                }
            }
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    fn raw_archive(entries: &[RawEntry<'_>]) -> Vec<u8> {
        let tar = raw_tar(entries);
        let mut encoder = GzBuilder::new()
            .mtime(0)
            .write(Vec::new(), Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    fn gzip_member(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzBuilder::new()
            .mtime(0)
            .write(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn unpack_rejects_malicious_archives_and_clears_the_workspace() {
        let payload: &[u8] = b"data";
        let deep_names: Vec<Vec<u8>> = (0..45)
            .map(|index| format!("l{index:02}").into_bytes())
            .collect();
        let deep_targets: Vec<Vec<u8>> = (0..45)
            .map(|index| format!("l{:02}", index + 1).into_bytes())
            .collect();
        let deep_entries: Vec<RawEntry<'_>> = deep_names
            .iter()
            .zip(&deep_targets)
            .map(|(name, target)| {
                (
                    name.as_slice(),
                    EntryType::Symlink,
                    Some(target.as_slice()),
                    b"".as_slice(),
                )
            })
            .collect();
        let deep_archive = raw_archive(&deep_entries);
        let archives: Vec<(&str, Vec<u8>)> = vec![
            (
                "partial then traversal",
                raw_archive(&[
                    (b"partial.txt", EntryType::Regular, None, payload),
                    (b"../escape", EntryType::Regular, None, payload),
                ]),
            ),
            (
                "nested traversal",
                raw_archive(&[(b"dir/../../escape", EntryType::Regular, None, payload)]),
            ),
            (
                "absolute path",
                raw_archive(&[(b"/tmp/escape", EntryType::Regular, None, payload)]),
            ),
            (
                "escaping relative symlink",
                raw_archive(&[(b"link", EntryType::Symlink, Some(b"../../outside"), b"")]),
            ),
            (
                "escaping absolute symlink",
                raw_archive(&[(b"link", EntryType::Symlink, Some(b"/etc/passwd"), b"")]),
            ),
            (
                "order bypass escape first",
                raw_archive(&[
                    (b"a", EntryType::Directory, None, b""),
                    (b"dir", EntryType::Directory, None, b""),
                    (b"escape", EntryType::Symlink, Some(b"dir/b/../.."), b""),
                    (b"dir/b", EntryType::Symlink, Some(b"../a"), b""),
                ]),
            ),
            (
                "order bypass escape last",
                raw_archive(&[
                    (b"a", EntryType::Directory, None, b""),
                    (b"dir", EntryType::Directory, None, b""),
                    (b"dir/b", EntryType::Symlink, Some(b"../a"), b""),
                    (b"escape", EntryType::Symlink, Some(b"dir/b/../.."), b""),
                ]),
            ),
            (
                "symlink loop",
                raw_archive(&[
                    (b"loop_a", EntryType::Symlink, Some(b"loop_b"), b""),
                    (b"loop_b", EntryType::Symlink, Some(b"loop_a"), b""),
                ]),
            ),
            (
                "self symlink loop",
                raw_archive(&[(b"self", EntryType::Symlink, Some(b"self"), b"")]),
            ),
            (
                "dangling escape",
                raw_archive(&[(
                    b"dangling",
                    EntryType::Symlink,
                    Some(b"missing/../../outside"),
                    b"",
                )]),
            ),
            (
                "missing component escape",
                raw_archive(&[
                    (b"sub", EntryType::Directory, None, b""),
                    (b"sub/to_root", EntryType::Symlink, Some(b".."), b""),
                    (
                        b"sub/escape",
                        EntryType::Symlink,
                        Some(b"missing/../to_root/../../etc/passwd"),
                        b"",
                    ),
                ]),
            ),
            (
                "nested missing component escape",
                raw_archive(&[
                    (b"sub", EntryType::Directory, None, b""),
                    (b"sub/to_root", EntryType::Symlink, Some(b".."), b""),
                    (
                        b"sub/escape",
                        EntryType::Symlink,
                        Some(b"missing/sub/../../to_root/../../etc/passwd"),
                        b"",
                    ),
                ]),
            ),
            (
                "workspace-prefix absolute target",
                raw_archive(&[(
                    b"abs",
                    EntryType::Symlink,
                    Some(b"/workspace2/keep.txt"),
                    b"",
                )]),
            ),
            ("over-deep symlink chain", deep_archive),
            (
                "out-of-volume hard link",
                raw_archive(&[(b"hard", EntryType::Link, Some(b"../../outside"), b"")]),
            ),
            (
                "in-volume hard link",
                raw_archive(&[
                    (b"file", EntryType::Regular, None, payload),
                    (b"hard", EntryType::Link, Some(b"file"), b""),
                ]),
            ),
            (
                "character device",
                raw_archive(&[(b"dev", EntryType::Char, None, b"")]),
            ),
            (
                "block device",
                raw_archive(&[(b"dev", EntryType::Block, None, b"")]),
            ),
            (
                "fifo",
                raw_archive(&[(b"pipe", EntryType::Fifo, None, b"")]),
            ),
            (
                "duplicate entry",
                raw_archive(&[
                    (b"dup", EntryType::Regular, None, payload),
                    (b"dup", EntryType::Regular, None, payload),
                ]),
            ),
            (
                "file and child conflict",
                raw_archive(&[
                    (b"same", EntryType::Regular, None, payload),
                    (b"same/child", EntryType::Regular, None, payload),
                ]),
            ),
            (
                "write through symlink",
                raw_archive(&[
                    (b"dir", EntryType::Symlink, Some(b"real"), b""),
                    (b"dir/child", EntryType::Regular, None, payload),
                ]),
            ),
        ];
        for (name, archive) in archives {
            let root = tempfile::tempdir().unwrap();
            let expected = hex_digest(&Sha256::digest(&archive));
            assert!(
                restore_from_reader(archive.as_slice(), root.path(), &expected).is_err(),
                "{name} was accepted"
            );
            assert!(
                std::fs::read_dir(root.path()).unwrap().next().is_none(),
                "{name} left files behind"
            );
        }

        let good = raw_archive(&[(b"keep.txt", EntryType::Regular, None, payload)]);
        let truncated = good[..good.len() / 2].to_vec();
        let root = tempfile::tempdir().unwrap();
        assert!(
            restore_from_reader(
                truncated.as_slice(),
                root.path(),
                &hex_digest(&Sha256::digest(&truncated))
            )
            .is_err()
        );
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());

        let root = tempfile::tempdir().unwrap();
        assert!(
            restore_from_reader(
                good.as_slice(),
                root.path(),
                &hex_digest(&Sha256::digest(b"other"))
            )
            .is_err()
        );
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn packing_skips_real_escaping_symlinks_and_keeps_resolvable_in_volume_ones() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        write_file(root, "keep.txt", b"keep", 0o644);
        std::fs::create_dir(root.join("a")).unwrap();
        std::fs::create_dir(root.join("dir")).unwrap();
        std::os::unix::fs::symlink("../a", root.join("dir/b")).unwrap();
        std::os::unix::fs::symlink("dir/b/../..", root.join("escape_chain")).unwrap();
        std::os::unix::fs::symlink("dir/b/../keep.txt", root.join("chain_inside")).unwrap();
        write_file(root, "node_modules/pkg/bin.js", b"bin", 0o644);
        std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
        std::os::unix::fs::symlink("../pkg/bin.js", root.join("node_modules/.bin/x")).unwrap();
        std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
        std::os::unix::fs::symlink("sub/deeper", root.join("alias")).unwrap();
        std::os::unix::fs::symlink("alias/../../keep.txt", root.join("weird_inside")).unwrap();
        std::fs::create_dir(root.join(".cache")).unwrap();
        std::fs::create_dir(root.join("sub/deeper/child")).unwrap();
        std::os::unix::fs::symlink("../sub/deeper/child", root.join(".cache/deep")).unwrap();
        std::os::unix::fs::symlink(".cache/deep/../../../keep.txt", root.join("cache_escape"))
            .unwrap();
        std::os::unix::fs::symlink("missing/../keep.txt", root.join("dangling_inside")).unwrap();
        std::os::unix::fs::symlink("missing/../../outside", root.join("dangling_outside")).unwrap();
        std::os::unix::fs::symlink("missing_file", root.join("sub/a")).unwrap();
        std::os::unix::fs::symlink("..", root.join("sub/to_root")).unwrap();
        std::os::unix::fs::symlink(
            "missing/../to_root/../../etc/passwd",
            root.join("sub/missing_escape"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "missing/sub/../../to_root/../../etc/passwd",
            root.join("sub/nested_missing_escape"),
        )
        .unwrap();
        std::os::unix::fs::symlink("/etc/passwd", root.join("absolute_outside")).unwrap();

        let archived = write_archive(root, Vec::new()).unwrap();
        let entries = read_archive(&archived);
        for skipped in [
            "escape_chain",
            "cache_escape",
            "dangling_outside",
            "sub/missing_escape",
            "sub/nested_missing_escape",
            "absolute_outside",
        ] {
            assert!(
                !entries.iter().any(|entry| entry.path == skipped),
                "{skipped} was archived"
            );
        }
        assert_eq!(entry(&entries, "dir/b").link.as_deref(), Some("../a"));
        assert_eq!(
            entry(&entries, "chain_inside").link.as_deref(),
            Some("dir/b/../keep.txt")
        );
        assert_eq!(
            entry(&entries, "node_modules/.bin/x").link.as_deref(),
            Some("../pkg/bin.js")
        );
        assert_eq!(
            entry(&entries, "weird_inside").link.as_deref(),
            Some("alias/../../keep.txt")
        );
        assert_eq!(
            entry(&entries, "dangling_inside").link.as_deref(),
            Some("missing/../keep.txt")
        );
        assert_eq!(
            entry(&entries, "sub/a").link.as_deref(),
            Some("missing_file")
        );
        assert_eq!(entry(&entries, "sub/to_root").link.as_deref(), Some(".."));

        // The packer's output passes the strict restore check.
        let target = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&archived));
        restore_from_reader(archived.as_slice(), target.path(), &expected).unwrap();
        assert!(!target.path().join("escape_chain").exists());
        assert!(!target.path().join("sub/missing_escape").exists());
        assert!(!target.path().join("sub/nested_missing_escape").exists());
        assert_eq!(
            std::fs::read_link(target.path().join("sub/a")).unwrap(),
            PathBuf::from("missing_file")
        );
        assert_eq!(
            std::fs::read(target.path().join("node_modules/pkg/bin.js")).unwrap(),
            b"bin"
        );
        assert_eq!(
            std::fs::canonicalize(target.path().join("weird_inside")).unwrap(),
            std::fs::canonicalize(target.path().join("keep.txt")).unwrap()
        );
        assert_eq!(
            std::fs::canonicalize(target.path().join("chain_inside")).unwrap(),
            std::fs::canonicalize(target.path().join("keep.txt")).unwrap()
        );
    }

    #[test]
    fn unpack_accepts_in_volume_symlinks_through_relative_components() {
        let archive = raw_archive(&[
            (b"keep.txt", EntryType::Regular, None, b"keep"),
            (b"a", EntryType::Directory, None, b""),
            (b"dir", EntryType::Directory, None, b""),
            (b"dir/b", EntryType::Symlink, Some(b"../a"), b""),
            (b"sub", EntryType::Directory, None, b""),
            (b"sub/deeper", EntryType::Directory, None, b""),
            (b"alias", EntryType::Symlink, Some(b"sub/deeper"), b""),
            (
                b"chain_inside",
                EntryType::Symlink,
                Some(b"dir/b/../keep.txt"),
                b"",
            ),
            (
                b"weird_inside",
                EntryType::Symlink,
                Some(b"alias/../../keep.txt"),
                b"",
            ),
            (b"node_modules", EntryType::Directory, None, b""),
            (b"node_modules/pkg", EntryType::Directory, None, b""),
            (b"node_modules/pkg/bin.js", EntryType::Regular, None, b"bin"),
            (b"node_modules/.bin", EntryType::Directory, None, b""),
            (
                b"node_modules/.bin/x",
                EntryType::Symlink,
                Some(b"../pkg/bin.js"),
                b"",
            ),
            (
                b"dangling",
                EntryType::Symlink,
                Some(b"missing/../keep.txt"),
                b"",
            ),
            (
                b"dangling_simple",
                EntryType::Symlink,
                Some(b"missing/file.txt"),
                b"",
            ),
            (
                b"dangling_target",
                EntryType::Symlink,
                Some(b"missing_file"),
                b"",
            ),
        ]);
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&archive));
        restore_from_reader(archive.as_slice(), root.path(), &expected).unwrap();
        assert_eq!(
            std::fs::read_link(root.path().join("dir/b")).unwrap(),
            PathBuf::from("../a")
        );
        assert_eq!(
            std::fs::read_link(root.path().join("node_modules/.bin/x")).unwrap(),
            PathBuf::from("../pkg/bin.js")
        );
        assert_eq!(
            std::fs::read_link(root.path().join("chain_inside")).unwrap(),
            PathBuf::from("dir/b/../keep.txt")
        );
        assert_eq!(
            std::fs::read_link(root.path().join("weird_inside")).unwrap(),
            PathBuf::from("alias/../../keep.txt")
        );
        assert_eq!(
            std::fs::read_link(root.path().join("dangling")).unwrap(),
            PathBuf::from("missing/../keep.txt")
        );
        assert_eq!(
            std::fs::read_link(root.path().join("dangling_target")).unwrap(),
            PathBuf::from("missing_file")
        );
        assert_eq!(
            std::fs::canonicalize(root.path().join("node_modules/.bin/x")).unwrap(),
            std::fs::canonicalize(root.path().join("node_modules/pkg/bin.js")).unwrap()
        );
        assert_eq!(
            std::fs::canonicalize(root.path().join("chain_inside")).unwrap(),
            std::fs::canonicalize(root.path().join("keep.txt")).unwrap()
        );
        assert_eq!(
            std::fs::canonicalize(root.path().join("weird_inside")).unwrap(),
            std::fs::canonicalize(root.path().join("keep.txt")).unwrap()
        );
    }

    #[test]
    fn unpack_rejects_all_absolute_symlink_targets() {
        let cases: [fn(&Path) -> PathBuf; 6] = [
            |root| root.join("keep.txt"),
            |_root| PathBuf::from("/proc/self/cwd"),
            |_root| PathBuf::from("/etc/../workspace/a"),
            |_root| PathBuf::from("/etc/passwd"),
            |_root| PathBuf::from("/workspace2/keep.txt"),
            |root| {
                let name = root.file_name().unwrap().to_string_lossy();
                root.with_file_name(format!("{name}2")).join("keep.txt")
            },
        ];
        for make_target in cases {
            let fresh = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(fresh.path()).unwrap();
            let target = make_target(&root);
            let archive = raw_archive(&[
                (b"keep.txt", EntryType::Regular, None, b"keep"),
                (
                    b"abs_link",
                    EntryType::Symlink,
                    Some(target.as_os_str().as_bytes()),
                    b"",
                ),
            ]);
            let expected = hex_digest(&Sha256::digest(&archive));
            assert!(
                restore_from_reader(archive.as_slice(), &root, &expected).is_err(),
                "{target:?} was accepted"
            );
            assert!(
                std::fs::read_dir(&root).unwrap().next().is_none(),
                "{target:?} left files behind"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hole_probe_rewinds_dense_data_and_detects_a_trailing_hole() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"data").unwrap();
        assert!(!has_hole(&file, 4).unwrap());
        let mut head = [0; 4];
        file.read_exact(&mut head).unwrap();
        assert_eq!(&head, b"data");
        file.set_len(16 * 1024 * 1024).unwrap();
        assert!(is_sparse(&file, &file.metadata().unwrap()).unwrap());
    }

    #[tokio::test]
    async fn packing_refuses_a_sparse_file_without_network_or_metadata() {
        let workspace = tempfile::tempdir().unwrap();
        let normal = write_file(workspace.path(), "normal.txt", b"normal", 0o644);
        let sparse = workspace.path().join("sparse.bin");
        let file = std::fs::File::create(&sparse).unwrap();
        file.set_len(16 * 1024 * 1024).unwrap();
        assert!(
            is_sparse(&file, &file.metadata().unwrap()).unwrap(),
            "the test filesystem did not create a sparse file"
        );
        drop(file);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let xfer = tempfile::tempdir().unwrap();
        std::fs::write(
            xfer.path().join("url"),
            format!("http://{address}/object?signature=secret\n"),
        )
        .unwrap();
        std::fs::write(xfer.path().join("headers"), "{}").unwrap();
        let transfer = Transfer::load(xfer.path()).unwrap();
        let logs = tempfile::tempdir().unwrap();
        let log = logs.path().join("termination-log");

        let error = pack(workspace.path(), &transfer, &log).await.unwrap_err();
        assert!(
            error.to_string().contains("archive_sparse_unsupported"),
            "{error}"
        );
        match error {
            PackError::SparseFile { path } => assert_eq!(path, PathBuf::from("sparse.bin")),
            PackError::TooLarge { .. } => panic!("expected a sparse-file error, got too large"),
            PackError::Failed(error) => panic!("expected a sparse-file error, got {error:#}"),
        }
        assert!(!log.exists(), "a failure writes no success metadata");
        assert_eq!(std::fs::read(&normal).unwrap(), b"normal");
        assert_eq!(std::fs::metadata(&sparse).unwrap().len(), 16 * 1024 * 1024);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "a sparse file must fail the pack before it opens a connection"
        );
    }

    #[test]
    fn unpack_validates_every_gzip_member_and_rejects_trailing_data() {
        let valid = raw_archive(&[(b"keep.txt", EntryType::Regular, None, b"keep")]);
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&valid));
        restore_from_reader(valid.as_slice(), root.path(), &expected).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("keep.txt")).unwrap(),
            b"keep"
        );

        // Trailing non-gzip bytes after a complete member fail closed.
        let mut trailing = valid.clone();
        trailing.extend_from_slice(b"trailing data");
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&trailing));
        assert!(restore_from_reader(trailing.as_slice(), root.path(), &expected).is_err());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());

        // A second complete gzip member is consumed and its CRC verified.
        let mut multi = valid.clone();
        multi.extend_from_slice(&gzip_member(b"second member"));
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&multi));
        restore_from_reader(multi.as_slice(), root.path(), &expected).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("keep.txt")).unwrap(),
            b"keep"
        );

        // The digest covers the whole response, not just the first member.
        let root = tempfile::tempdir().unwrap();
        let first_only = hex_digest(&Sha256::digest(&valid));
        assert!(restore_from_reader(multi.as_slice(), root.path(), &first_only).is_err());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());

        // A bad CRC in the second member fails even when the SHA-256 matches.
        let mut bad_member = multi.clone();
        let crc = bad_member.len() - 8;
        bad_member[crc] ^= 0xff;
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&bad_member));
        assert!(restore_from_reader(bad_member.as_slice(), root.path(), &expected).is_err());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());

        // A bad CRC in the first member fails too.
        let mut bad_first = valid.clone();
        let crc = bad_first.len() - 8;
        bad_first[crc] ^= 0xff;
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&bad_first));
        assert!(restore_from_reader(bad_first.as_slice(), root.path(), &expected).is_err());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn unpack_restores_a_zstd_stream_and_rejects_trailing_data() {
        let tar = raw_tar(&[(b"keep.txt", EntryType::Regular, None, b"keep")]);
        let valid = zstd::stream::encode_all(tar.as_slice(), 0).unwrap();
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&valid));
        restore_from_reader(valid.as_slice(), root.path(), &expected).unwrap();
        assert_eq!(
            std::fs::read(root.path().join("keep.txt")).unwrap(),
            b"keep"
        );

        let mut trailing = valid;
        trailing.extend_from_slice(b"trailing data");
        let root = tempfile::tempdir().unwrap();
        let expected = hex_digest(&Sha256::digest(&trailing));
        assert!(restore_from_reader(trailing.as_slice(), root.path(), &expected).is_err());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn unpack_restores_a_packed_workspace_and_reports_its_digest() {
        let source = tempfile::tempdir().unwrap();
        write_file(source.path(), "docs/readme.md", b"hello\n", 0o644);
        write_file(source.path(), "bin/tool", b"#!/bin/sh\n", 0o755);
        set_mode(&source.path().join("docs"), 0o750);
        std::os::unix::fs::symlink("readme.md", source.path().join("docs/link")).unwrap();
        let long_target = format!("target-{}", "a".repeat(120));
        std::os::unix::fs::symlink(&long_target, source.path().join("docs/long-link")).unwrap();
        let archived = write_archive(source.path(), Vec::new()).unwrap();
        let expected = hex_digest(&Sha256::digest(&archived));

        let target = tempfile::tempdir().unwrap();
        let summary = restore_from_reader(archived.as_slice(), target.path(), &expected).unwrap();
        assert_eq!(summary.sha256, expected);
        assert_eq!(summary.bytes, archived.len() as u64);
        assert_eq!(
            std::fs::read(target.path().join("docs/readme.md")).unwrap(),
            b"hello\n"
        );
        assert_eq!(
            std::fs::read(target.path().join("bin/tool")).unwrap(),
            b"#!/bin/sh\n"
        );
        assert_eq!(
            std::fs::metadata(target.path().join("bin/tool"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            std::fs::metadata(target.path().join("docs"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::read_link(target.path().join("docs/link")).unwrap(),
            PathBuf::from("readme.md")
        );
        assert_eq!(
            std::fs::read_link(target.path().join("docs/long-link")).unwrap(),
            PathBuf::from(&long_target)
        );
    }

    #[test]
    fn workspace_directory_falls_back_to_legacy_worker_workspace() {
        let lookup = |pairs: &[(&str, &str)]| {
            workspace_directory_from_lookup(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            })
        };
        assert_eq!(
            lookup(&[("NEHA_WORKER_WORKSPACE", "/legacy/ws")]),
            PathBuf::from("/legacy/ws")
        );
        assert_eq!(
            lookup(&[
                ("NEHA_WORKER_WORKING_DIR", "/new/ws"),
                ("NEHA_WORKER_WORKSPACE", "/legacy/ws"),
            ]),
            PathBuf::from("/new/ws")
        );
        assert_eq!(lookup(&[]), PathBuf::from(DEFAULT_WORKSPACE));
    }
}
