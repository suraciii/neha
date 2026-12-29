//! Authoritative object key layout and validation rules for the blob store.

use std::time::Duration;

use neha::file::is_sha256;
use neha::id::Id;

use super::BlobsError;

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

/// The longest name one derived object may use under its kind's prefix.
pub(super) const MAX_DERIVED_NAME_BYTES: usize = 128;

/// The prefix every public Page snapshot lives under.
pub(super) const PUBLIC_PAGES_PREFIX: &str = "public-pages/";

/// The prefix every Workspace archive object lives under.
pub(super) const WORKSPACES_PREFIX: &str = "workspaces/";

/// The most bytes one public Bot template snapshot may hold.
///
/// A snapshot is one canonical `.neha-bot` document; 2 MiB matches the Bot
/// template and public Page bounds and keeps the public prefix from becoming
/// a store of arbitrary uploads.
pub const MAX_PUBLIC_TEMPLATE_BYTES: usize = 2 * 1024 * 1024;

/// The prefix every published Bot template snapshot lives under.
pub const PUBLIC_TEMPLATES_PREFIX: &str = "public-templates/";

/// The most bytes one temporary Bot chat link pointer may hold.
pub const MAX_PUBLIC_TEMP_CHAT_BYTES: usize = 4 * 1024;

/// The prefix every temporary Bot chat link pointer lives under.
pub const PUBLIC_TEMP_CHATS_PREFIX: &str = "public-temp-chats/";

/// The most bytes one Bot template file may hold.
///
/// A template is one UTF-8 JSON snapshot of a Bot; 2 MiB matches the public
/// Page snapshot bound and keeps the prefix from becoming a store of arbitrary
/// uploads.
pub const MAX_BOT_TEMPLATE_BYTES: usize = 2 * 1024 * 1024;

/// The prefix every Bot template file lives under.
pub const BOT_TEMPLATES_PREFIX: &str = "bot-templates/";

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
    /// A downscaled display thumbnail for an uploaded raster image.
    ImageThumb,
}

impl DerivedKind {
    /// Returns the object sub-prefix one kind is stored under.
    pub(super) fn prefix(self) -> &'static str {
        match self {
            Self::Vision => "derived/vision/",
            Self::PagePreview => "derived/page-preview/",
            Self::ImageThumb => "derived/thumbs/",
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
    format!("{WORKSPACES_PREFIX}{computer}/gen-{generation}-{nonce}.tar.gz")
}

/// Parses one canonical Workspace archive key and returns its generation.
///
/// Only `workspaces/<uuid>/gen-<decimal>-<8..16 hex nonce>.tar.gz` or the
/// equivalent `.tar.zst` key is an archive object; legacy nonce-less keys and
/// any other path under the prefix are foreign and never swept.
pub fn worker_archive_key_generation(key: &str) -> Option<u64> {
    let rest = key.strip_prefix(WORKSPACES_PREFIX)?;
    let (computer, file) = rest.split_once('/')?;
    computer.parse::<Id>().ok()?;
    let tail = file.strip_prefix("gen-")?;
    let tail = tail
        .strip_suffix(".tar.gz")
        .or_else(|| tail.strip_suffix(".tar.zst"))?;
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

/// Validates that `key` is one canonical Workspace archive object key.
pub(super) fn archive_key(key: &str) -> Result<&str, BlobsError> {
    if worker_archive_key_generation(key).is_none() {
        return Err(BlobsError::InvalidArchiveKey);
    }

    Ok(key)
}

/// Returns where a digest's bytes live: two hex digits, then the digest.
pub(super) fn key(sha256: &str) -> Result<String, BlobsError> {
    if !is_sha256(sha256) {
        return Err(BlobsError::MalformedDigest(sha256.to_owned()));
    }

    Ok(format!("{}/{}", &sha256[..2], sha256))
}

/// Returns where one public Page snapshot lives under its publish-token hash.
pub(super) fn public_page_key(token_hash: &str) -> Result<String, BlobsError> {
    if !is_sha256(token_hash) {
        return Err(BlobsError::MalformedDigest(token_hash.to_owned()));
    }

    Ok(format!("{PUBLIC_PAGES_PREFIX}{token_hash}.html"))
}

/// Returns where one public Bot template snapshot lives under its
/// publish-token hash.
pub(super) fn public_template_key(token_hash: &str) -> Result<String, BlobsError> {
    if !is_sha256(token_hash) {
        return Err(BlobsError::MalformedDigest(token_hash.to_owned()));
    }

    Ok(format!("{PUBLIC_TEMPLATES_PREFIX}{token_hash}.json"))
}

/// Returns where one temporary Bot chat link pointer lives under its
/// token hash.
pub(super) fn public_temp_chat_key(token_hash: &str) -> Result<String, BlobsError> {
    if !is_sha256(token_hash) {
        return Err(BlobsError::MalformedDigest(token_hash.to_owned()));
    }

    Ok(format!("{PUBLIC_TEMP_CHATS_PREFIX}{token_hash}.json"))
}

/// Returns where one Bot template file lives under its SHA-256 digest.
pub(super) fn bot_template_key(digest: &str) -> Result<String, BlobsError> {
    if !is_sha256(digest) {
        return Err(BlobsError::MalformedDigest(digest.to_owned()));
    }

    Ok(format!("{BOT_TEMPLATES_PREFIX}{digest}.json"))
}

/// Returns where an installed Plugin archive lives.
pub(super) fn plugin_key(digest: &str) -> Result<String, BlobsError> {
    if !is_sha256(digest) {
        return Err(BlobsError::MalformedDigest(digest.to_owned()));
    }

    Ok(format!("plugins/{digest}.tar.gz"))
}

/// Returns where one derived object lives, refusing every other name shape.
///
/// A name is one path segment under the kind's prefix: non-empty, at most
/// [`MAX_DERIVED_NAME_BYTES`] bytes, and only ASCII letters, digits, `.`, `-`,
/// and `_`. A slash or `..` could escape the prefix, so both are refused.
pub(super) fn derived_key(kind: DerivedKind, name: &str) -> Result<String, BlobsError> {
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

/// Formats a SHA-256 digest as lowercase hex.
pub(super) fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
