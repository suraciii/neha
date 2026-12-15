//! The Workspace archive and restore transfer contract.
//!
//! One asynchronous endpoint pair moves a Worker's Workspace PVC to a
//! Space-issued S3 presigned `PUT` and restores it into a fresh PVC. The
//! Supervisor holds no S3 credentials: the short-lived presigned URL and its
//! signed headers travel only in a short-lived Secret mounted as two files, and
//! are deleted as soon as the transfer Job reaches a terminal state. Transfer
//! metadata (`sha256` and compressed byte count) returns through the Worker's
//! Kubernetes termination log instead.
//!
//! Archive Jobs run the Supervisor's current Worker image (`NEHA_WORKER_IMAGE`)
//! so an upgraded Supervisor can archive a silent Worker that stopped on an
//! older image predating the transfer subcommand. Restore Jobs run the image
//! the Space requests, which is also recorded on the fresh PVC for the later
//! Worker start.
//!
//! The names, labels, Secret keys, Worker arguments, and JSON wire shapes in
//! this module are the contract between `neha-space`, `neha-computer`, the
//! Supervisor, and the deployment NetworkPolicies.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::Pod;
use serde::{Deserialize, Serialize};

/// Label that distinguishes ordinary Worker resources from transfer Jobs.
pub const ROLE_LABEL: &str = "neha.role";
/// Index label on a Worker PVC that participates in (or kept metadata from) a
/// transfer. Reconciliation lists only PVCs with this label instead of every
/// Worker PVC in the namespace.
pub const TRANSFER_LABEL: &str = "neha.transfer";
/// The role of Worker Pods, reset Jobs, and token Secrets.
pub const WORKER_ROLE: &str = "worker";
/// The role of archive/restore Jobs, their Pods, and their credential Secrets.
pub const TRANSFER_ROLE: &str = "transfer";
/// PVC annotation recording the latest accepted archive generation.
pub const ARCHIVE_GENERATION_ANNOTATION: &str = "neha.archive-generation";
/// PVC annotation recording the latest accepted restore generation.
pub const RESTORE_GENERATION_ANNOTATION: &str = "neha.restore-generation";
/// Job label recording the archive generation.
pub const ARCHIVE_GENERATION_LABEL: &str = "neha.archive-generation";
/// Job label recording the restore generation.
pub const RESTORE_GENERATION_LABEL: &str = "neha.restore-generation";
/// PVC annotation carrying an unresolved archive intent (`timestamp:generation`).
pub const ARCHIVE_INTENT_ANNOTATION: &str = "neha.archive-intent";
/// PVC annotation carrying an unresolved restore intent (`timestamp:generation`).
pub const RESTORE_INTENT_ANNOTATION: &str = "neha.restore-intent";
/// PVC annotation recording the observed restore state (`"running"`,
/// `"complete"`, or `"failed"`), aligned with the reset state annotation.
pub const RESTORE_STATE_ANNOTATION: &str = "neha.restore-state";
/// Prefix of an archive Job name.
pub const ARCHIVE_JOB_PREFIX: &str = "neha-archive-";
/// Prefix of a restore Job name.
pub const RESTORE_JOB_PREFIX: &str = "neha-restore-";
/// Prefix of a transfer credential Secret name.
pub const TRANSFER_SECRET_PREFIX: &str = "neha-xfer-tok-";
/// Where the transfer Job mounts its credential Secret.
pub const XFER_MOUNT_PATH: &str = "/run/neha-xfer";
/// Environment variable naming the credential directory inside the Job.
pub const XFER_DIR_ENV: &str = "NEHA_XFER_DIR";
/// Environment variable carrying the expected archive digest for a restore.
pub const XFER_SHA256_ENV: &str = "NEHA_XFER_SHA256";
/// Secret data key holding the presigned URL as one line of text.
pub const XFER_URL_KEY: &str = "url";
/// Secret data key holding the signed headers as a JSON object string.
pub const XFER_HEADERS_KEY: &str = "headers";
/// The Worker executable invoked for both transfers.
pub const WORKER_BINARY: &str = "/usr/local/bin/neha-worker";
/// The archive-pack subcommand.
pub const ARCHIVE_PACK_ARG: &str = "--internal-archive-pack";
/// The archive-unpack subcommand.
pub const ARCHIVE_UNPACK_ARG: &str = "--internal-archive-unpack";
/// Upper bound on one archive Job's continuous runtime (30 minutes).
pub const ARCHIVE_ACTIVE_DEADLINE_SECONDS: i64 = 1800;
/// Upper bound on one restore Job's continuous runtime (300 seconds).
///
/// Space's `RESTORE_TIMEOUT` is five minutes (300 seconds) from the restore
/// request; the Job deadline aligns with that budget so an over-running
/// restore fails instead of outliving it. Space treats a timed-out restore as
/// failed and retries its cleanup after the Job reaches its terminal state.
pub const RESTORE_ACTIVE_DEADLINE_SECONDS: i64 = 300;
/// Smallest compressed archive byte count accepted from a termination message.
///
/// A gzip member cannot be shorter than its 10-byte header, 8-byte trailer,
/// and non-empty deflate framing (20 bytes overall). Refusing smaller values
/// keeps a zero or truncated `bytes` field from ever passing as verified
/// archive metadata and authorizing PVC deletion before a restore proves
/// possible.
pub const MIN_ARCHIVE_BYTES: u64 = 20;
/// A presigned URL longer than this is refused before it reaches a Secret.
pub const MAX_TRANSFER_URL_BYTES: usize = 16 * 1024;
/// A serialized headers object larger than this is refused.
pub const MAX_TRANSFER_HEADERS_BYTES: usize = 256 * 1024;
/// Length of a lowercase hex SHA-256 digest.
pub const SHA256_HEX_LENGTH: usize = 64;

/// Which transfer one archive or restore Job performs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// Compress the Workspace PVC and `PUT` it to the presigned URL.
    Archive,
    /// Download the archive from the presigned URL into a fresh PVC.
    Restore,
}

impl TransferKind {
    /// The PVC/job label recording this transfer's generation.
    #[must_use]
    pub const fn generation_label(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_GENERATION_LABEL,
            Self::Restore => RESTORE_GENERATION_LABEL,
        }
    }

    /// The PVC annotation recording this transfer's generation.
    #[must_use]
    pub const fn generation_annotation(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_GENERATION_ANNOTATION,
            Self::Restore => RESTORE_GENERATION_ANNOTATION,
        }
    }

    /// The PVC annotation carrying this transfer's unresolved intent.
    #[must_use]
    pub const fn intent_annotation(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_INTENT_ANNOTATION,
            Self::Restore => RESTORE_INTENT_ANNOTATION,
        }
    }

    /// The canonical prefix shared by this transfer's Job names.
    #[must_use]
    pub const fn job_prefix(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_JOB_PREFIX,
            Self::Restore => RESTORE_JOB_PREFIX,
        }
    }

    /// The Worker argument that runs this transfer.
    #[must_use]
    pub const fn worker_arg(self) -> &'static str {
        match self {
            Self::Archive => ARCHIVE_PACK_ARG,
            Self::Restore => ARCHIVE_UNPACK_ARG,
        }
    }

    /// The canonical Job name for one Computer and generation.
    #[must_use]
    pub fn job_name(self, computer: &str, generation: u64) -> String {
        format!("{}{computer}-g{generation}", self.job_prefix())
    }

    /// The Job's active deadline, aligned with its caller's timeout.
    #[must_use]
    pub const fn active_deadline_seconds(self) -> i64 {
        match self {
            Self::Archive => ARCHIVE_ACTIVE_DEADLINE_SECONDS,
            Self::Restore => RESTORE_ACTIVE_DEADLINE_SECONDS,
        }
    }
}

/// The observed state of one transfer Job.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// No transfer has been recorded for this Worker.
    None,
    /// The transfer Job is active or pending.
    Running,
    /// The transfer Job completed successfully.
    Complete,
    /// The transfer Job failed, was interrupted, or produced unusable metadata.
    Failed,
}

impl TransferState {
    /// Returns the stable spelling this state carries on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
        }
    }
}

/// The body returned by an accepted `POST /v1/workers/{computer}/archive` or
/// `/restore`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransferAcceptedResponse {
    /// The generation this transfer runs in.
    pub generation: u64,
}

/// The body returned by `GET /v1/workers/{computer}/archive`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArchiveStatusResponse {
    /// The transfer state.
    pub state: TransferState,
    /// The recorded archive generation; zero means no archive was recorded.
    pub generation: u64,
    /// The archive's SHA-256 hex digest once the Job completed successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The archive's compressed byte count once the Job completed successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// The body returned by `GET /v1/workers/{computer}/restore`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreStatusResponse {
    /// The transfer state.
    pub state: TransferState,
    /// The recorded restore generation; zero means no restore was recorded.
    pub generation: u64,
}

/// The body of `POST /v1/workers/{computer}/archive`.
///
/// Unknown fields remain accepted so a newer Space can add optional fields
/// without breaking an older Supervisor.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ArchiveRequest {
    /// The hosted Space identifier, when this Worker belongs to one.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Computer's Workspace path in the Space's data model.
    #[serde(default)]
    pub workspace: String,
    /// The public Host the Worker reports to the Space.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_host: Option<String>,
    /// The generation this archive runs in; recorded on the PVC.
    #[serde(default)]
    pub generation: u64,
    /// The short-lived presigned `PUT` URL.
    #[serde(default)]
    pub url: String,
    /// The signed request headers for the presigned URL.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// The body of `POST /v1/workers/{computer}/restore`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct RestoreRequest {
    /// The hosted Space identifier, when this Worker belongs to one.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Computer's Workspace path in the Space's data model.
    #[serde(default)]
    pub workspace: String,
    /// The public Host the Worker reports to the Space.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_host: Option<String>,
    /// The Computer token the Worker uses to connect out.
    #[serde(default)]
    pub token: String,
    /// The target Worker image tag.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The generation this restore runs in; recorded on the fresh PVC.
    #[serde(default)]
    pub generation: u64,
    /// The short-lived presigned `GET` URL.
    #[serde(default)]
    pub download_url: String,
    /// The signed request headers for the presigned URL.
    #[serde(default)]
    pub download_headers: BTreeMap<String, String>,
    /// The expected SHA-256 hex digest of the downloaded archive.
    #[serde(default)]
    pub sha256: String,
}

/// The canonical transfer Job name for one Computer and generation.
#[must_use]
pub fn transfer_job_name(kind: TransferKind, computer: &str, generation: u64) -> String {
    kind.job_name(computer, generation)
}

/// The canonical transfer credential Secret name for one Computer and generation.
///
/// The name does not distinguish archive from restore: a computer has at most
/// one active transfer at a time, and a new generation names a new Secret.
#[must_use]
pub fn transfer_secret_name(computer: &str, generation: u64) -> String {
    format!("{TRANSFER_SECRET_PREFIX}{computer}-g{generation}")
}

/// Parses a canonical decimal generation suffix after a prefix ending in `-g`,
/// refusing zero-padded or signed spellings so `g01` can never be confused
/// with `g1`.
fn canonical_generation(name: &str, prefix: &str) -> Option<u64> {
    let suffix = name.strip_prefix(prefix)?;
    let generation = suffix.parse::<u64>().ok()?;
    (generation.to_string() == suffix).then_some(generation)
}

/// Parses a canonical transfer Job name for one Computer.
#[must_use]
pub fn transfer_job_parts(name: &str, computer: &str) -> Option<(TransferKind, u64)> {
    for kind in [TransferKind::Archive, TransferKind::Restore] {
        let prefix = format!("{}{computer}-g", kind.job_prefix());
        if let Some(generation) = canonical_generation(name, &prefix) {
            return Some((kind, generation));
        }
    }
    None
}

/// Parses a canonical transfer Secret name for one Computer.
#[must_use]
pub fn transfer_secret_generation(name: &str, computer: &str) -> Option<u64> {
    let prefix = format!("{TRANSFER_SECRET_PREFIX}{computer}-g");
    canonical_generation(name, &prefix)
}

/// Validates one presigned URL before it may be stored in a Secret.
pub fn validate_transfer_url(value: &str, field: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{field} is required"));
    }
    if value.len() > MAX_TRANSFER_URL_BYTES {
        return Err(format!("{field} is too long"));
    }
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(format!("{field} must be a single-line URL"));
    }
    let parsed = url::Url::parse(value).map_err(|_| format!("{field} is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!("{field} is not an HTTP(S) URL"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{field} must not carry credentials"));
    }
    Ok(())
}

/// Serializes signed headers into the compact JSON object stored in the Secret.
///
/// Header names must be HTTP tokens. Values are validated with the same byte
/// rule as the Worker's `http::HeaderValue::from_str`: horizontal tab and
/// visible ASCII (`0x20..=0x7e`) are accepted; every other control byte, DEL
/// (`0x7f`), and `0x80..=0xff` (non-ASCII/obs-text) are refused before they
/// can reach a Secret.
pub fn encode_transfer_headers(headers: &BTreeMap<String, String>) -> Result<String, String> {
    for (name, value) in headers {
        if !valid_header_name(name) {
            return Err("headers contains an invalid header name".to_owned());
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err("headers must not set transfer-encoding".to_owned());
        }
        if !valid_header_value(value) {
            return Err("headers contains an invalid header value".to_owned());
        }
    }
    let encoded =
        serde_json::to_string(headers).map_err(|_| "headers could not be encoded".to_owned())?;
    if encoded.len() > MAX_TRANSFER_HEADERS_BYTES {
        return Err("headers is too large".to_owned());
    }
    Ok(encoded)
}

fn valid_header_value(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte == b'\t' || (0x20..=0x7e).contains(&byte))
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

/// Normalizes a SHA-256 hex digest to lowercase, refusing malformed values.
pub fn normalize_sha256(value: &str) -> Result<String, String> {
    if value.len() != SHA256_HEX_LENGTH || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("sha256 must be 64 hexadecimal characters".to_owned());
    }
    Ok(value.to_ascii_lowercase())
}

/// The metadata an archive Job reports through its termination log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveMetadata {
    /// Lowercase hex SHA-256 of the archive object.
    pub sha256: String,
    /// Compressed byte count of the archive object.
    pub bytes: u64,
}

/// Parses the `{"sha256":"...","bytes":...}` termination message.
///
/// A missing, malformed, or out-of-range message yields `None` so the caller
/// reports `failed` rather than inventing incomplete archive metadata.
#[must_use]
pub fn parse_archive_metadata(message: Option<&str>) -> Option<ArchiveMetadata> {
    let message = message?.trim();
    if message.is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(message).ok()?;
    let object = value.as_object()?;
    let sha256 = normalize_sha256(object.get("sha256")?.as_str()?).ok()?;
    let bytes = object.get("bytes")?.as_u64()?;
    if bytes < MIN_ARCHIVE_BYTES {
        return None;
    }
    Some(ArchiveMetadata { sha256, bytes })
}

/// Returns the termination message of the first container of a Pod.
#[must_use]
pub fn pod_termination_message(pod: &Pod) -> Option<&str> {
    pod.status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
        .and_then(|statuses| statuses.first())
        .and_then(|status| status.state.as_ref())
        .and_then(|state| state.terminated.as_ref())
        .and_then(|terminated| terminated.message.as_deref())
}

fn pod_container_exit_failed(pod: &Pod) -> bool {
    pod.status
        .as_ref()
        .and_then(|status| status.container_statuses.as_ref())
        .and_then(|statuses| statuses.first())
        .and_then(|status| status.state.as_ref())
        .and_then(|state| state.terminated.as_ref())
        .is_some_and(|terminated| terminated.exit_code != 0)
}

/// Returns whether a restore Pod reports an explicit failure.
///
/// A failed Pod phase, a container that exited non-zero, or a JSON error object
/// in the termination log all count; the Job condition alone may lag behind
/// the Pod observation by a watch event.
#[must_use]
pub fn restore_pod_failed(pod: &Pod) -> bool {
    let phase_failed = pod
        .status
        .as_ref()
        .and_then(|status| status.phase.as_deref())
        == Some("Failed");
    if phase_failed || pod_container_exit_failed(pod) {
        return true;
    }
    let Some(message) = pod_termination_message(pod).map(str::trim) else {
        return false;
    };
    if message.is_empty() {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(message)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .is_some_and(|object| object.get("error").is_some_and(|error| !error.is_null()))
}

/// Reads the archive metadata from a completed archive Pod.
///
/// A Pod whose phase failed or whose container exited non-zero yields `None`,
/// matching an absent or malformed termination message.
#[must_use]
pub fn archive_pod_metadata(pod: &Pod) -> Option<ArchiveMetadata> {
    let phase_failed = pod
        .status
        .as_ref()
        .and_then(|status| status.phase.as_deref())
        == Some("Failed");
    if phase_failed || pod_container_exit_failed(pod) {
        return None;
    }
    parse_archive_metadata(pod_termination_message(pod))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_reject_zero_padded_and_foreign_generations() {
        let computer = "01a22191-0000-7000-8000-000000000000";
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g12"), computer),
            Some((TransferKind::Archive, 12))
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-restore-{computer}-g3"), computer),
            Some((TransferKind::Restore, 3))
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g012"), computer),
            None
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-archive-{computer}-g+1"), computer),
            None
        );
        assert_eq!(
            transfer_job_parts(&format!("neha-clean-{computer}-g1"), computer),
            None
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-xfer-tok-{computer}-g7"), computer),
            Some(7)
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-xfer-tok-{computer}-g07"), computer),
            None
        );
        assert_eq!(
            transfer_secret_generation(&format!("neha-tok-{computer}"), computer),
            None
        );
    }

    #[test]
    fn archive_metadata_requires_a_valid_digest_and_byte_count() {
        let valid = r#"{"sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":42}"#;
        assert_eq!(
            parse_archive_metadata(Some(valid)),
            Some(ArchiveMetadata {
                sha256: "0".repeat(64),
                bytes: 42,
            })
        );
        let upper = format!(r#"{{"sha256":"{}","bytes":32}}"#, "A".repeat(64));
        assert_eq!(
            parse_archive_metadata(Some(upper.as_str())),
            Some(ArchiveMetadata {
                sha256: "a".repeat(64),
                bytes: 32,
            })
        );
        let minimum = format!(
            r#"{{"sha256":"{}","bytes":{MIN_ARCHIVE_BYTES}}}"#,
            "0".repeat(64)
        );
        assert_eq!(
            parse_archive_metadata(Some(minimum.as_str())),
            Some(ArchiveMetadata {
                sha256: "0".repeat(64),
                bytes: MIN_ARCHIVE_BYTES,
            })
        );
        for bad in [
            None,
            Some(""),
            Some("not json"),
            Some(r#"{"bytes":1}"#),
            Some(r#"{"sha256":"abc","bytes":1}"#),
            Some(
                r#"{"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}"#,
            ),
            Some(
                r#"{"sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":-1}"#,
            ),
            Some(
                r#"{"sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":0}"#,
            ),
            Some(
                r#"{"sha256":"0000000000000000000000000000000000000000000000000000000000000000","bytes":19}"#,
            ),
        ] {
            assert_eq!(parse_archive_metadata(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn urls_and_headers_are_validated_before_reaching_a_secret() {
        assert!(validate_transfer_url("https://s3.example/bucket/key?sig=1", "url").is_ok());
        assert!(validate_transfer_url("", "url").is_err());
        assert!(validate_transfer_url("ftp://s3.example/key", "url").is_err());
        assert!(validate_transfer_url("https://s3.example/key\nInjected: 1", "url").is_err());
        assert!(validate_transfer_url("https://user:pass@s3.example/key", "url").is_err());
        let mut headers = BTreeMap::new();
        headers.insert(
            "x-amz-server-side-encryption".to_owned(),
            "aws:kms".to_owned(),
        );
        assert_eq!(
            encode_transfer_headers(&headers).unwrap(),
            r#"{"x-amz-server-side-encryption":"aws:kms"}"#
        );
        assert_eq!(encode_transfer_headers(&BTreeMap::new()).unwrap(), "{}");
        let mut bad_name = BTreeMap::new();
        bad_name.insert("bad header".to_owned(), "1".to_owned());
        assert!(encode_transfer_headers(&bad_name).is_err());
        let mut bad_value = BTreeMap::new();
        bad_value.insert("x-sig".to_owned(), "a\r\nb".to_owned());
        assert!(encode_transfer_headers(&bad_value).is_err());
        let mut chunked = BTreeMap::new();
        chunked.insert("Transfer-Encoding".to_owned(), "chunked".to_owned());
        assert!(encode_transfer_headers(&chunked).is_err());
        for value in ["a\tb", "visible ~", "x-amz-meta-a_b"] {
            let mut good = BTreeMap::new();
            good.insert("x-sig".to_owned(), value.to_owned());
            assert!(encode_transfer_headers(&good).is_ok(), "{value:?}");
        }
        for value in [
            "a\u{0}b",
            "a\u{1f}b",
            "a\u{7f}b",
            "a\u{0b}b",
            "a\u{0c}b",
            "\u{80}",
            "\u{ff}",
            "caf\u{e9}",
        ] {
            let mut bad = BTreeMap::new();
            bad.insert("x-sig".to_owned(), value.to_owned());
            assert!(encode_transfer_headers(&bad).is_err(), "{value:?}");
        }
    }

    #[test]
    fn sha256_must_be_sixty_four_hex_characters() {
        assert_eq!(normalize_sha256(&"A".repeat(64)).unwrap(), "a".repeat(64));
        assert!(normalize_sha256(&"a".repeat(63)).is_err());
        assert!(normalize_sha256(&"g".repeat(64)).is_err());
    }

    #[test]
    fn active_deadlines_follow_the_space_timeouts() {
        assert_eq!(
            TransferKind::Archive.active_deadline_seconds(),
            ARCHIVE_ACTIVE_DEADLINE_SECONDS
        );
        assert_eq!(
            TransferKind::Restore.active_deadline_seconds(),
            RESTORE_ACTIVE_DEADLINE_SECONDS
        );
        assert_eq!(ARCHIVE_ACTIVE_DEADLINE_SECONDS, 1800);
        assert_eq!(RESTORE_ACTIVE_DEADLINE_SECONDS, 300);
    }
}
