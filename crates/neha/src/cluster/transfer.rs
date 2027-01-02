//! Workspace transfer HTTP bodies and credential validation shared by both
//! Supervisors and the Space client. Requests deliberately omit `Debug`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use crate::blob::ArchiveMetadata;
use crate::blob::{ARCHIVE_PART_SIZE, ArchiveParts, MAX_ARCHIVE_PARTS};

/// Minimum compressed size shared with the archive reader (including zstd).
pub const MIN_ARCHIVE_BYTES: u64 = 16;
/// A presigned URL longer than this is refused before it reaches a Secret.
pub const MAX_TRANSFER_URL_BYTES: usize = 16 * 1024;
/// A serialized headers object larger than this is refused.
pub const MAX_TRANSFER_HEADERS_BYTES: usize = 256 * 1024;
/// Length of a lowercase hex SHA-256 digest.
pub const SHA256_HEX_LENGTH: usize = 64;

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
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TransferAcceptedResponse {
    /// The generation this transfer runs in.
    pub generation: u64,
}

/// The body returned by `GET /v1/workers/{computer}/archive`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
    /// Absent for an older Worker or a single PUT.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<u32>,
}

/// The body returned by `GET /v1/workers/{computer}/restore`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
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
#[derive(Clone, Default, Deserialize, Serialize)]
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
    /// Optional part URLs. The single PUT remains available to older Workers.
    #[serde(flatten, deserialize_with = "deserialize_multipart")]
    pub multipart: Option<ArchiveParts>,
}

// A flattened Option would silently turn a malformed manifest into a single
// PUT. Only the absence of both fields means a legacy request.
fn deserialize_multipart<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ArchiveParts>, D::Error> {
    #[derive(Deserialize)]
    struct Fields {
        multipart_parts: Option<Vec<crate::blob::ArchivePart>>,
        part_size_bytes: Option<u64>,
    }
    let fields = Fields::deserialize(deserializer)?;
    match (fields.multipart_parts, fields.part_size_bytes) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(serde::de::Error::missing_field("multipart_parts")),
        (Some(multipart_parts), size) => Ok(Some(ArchiveParts {
            multipart_parts,
            part_size_bytes: size.unwrap_or(ARCHIVE_PART_SIZE),
        })),
    }
}

impl ArchiveRequest {
    /// A multipart-only transfer need not grant access to a second PUT.
    pub fn validate_upload_url(&self) -> Result<(), String> {
        if self.multipart.is_some() && self.url.is_empty() && self.headers.is_empty() {
            return Ok(());
        }
        validate_transfer_url(&self.url, "url")
    }
}

/// The body of `POST /v1/workers/{computer}/restore`.
#[derive(Clone, Default, Deserialize, Serialize)]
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

/// Generation and optional owner fence for a cancellation request.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelArchiveQuery {
    /// Owning Space, if any.
    pub space_id: Option<String>,
    /// Only the matching attempt may be cancelled.
    pub generation: std::num::NonZeroU64,
}

/// Bind a transfer to the same Computer and Space on either backend.
fn transfer_target(
    computer: &str,
    space: &mut Option<String>,
    query_space: Option<&str>,
    workspace: &str,
    generation: u64,
    public_host: Option<&str>,
    public_base: Option<&str>,
) -> Result<(), String> {
    if let Some(query) = query_space {
        if space.as_deref().is_some_and(|body| body != query) {
            return Err("space_id disagrees between the query string and the body".into());
        }
        *space = Some(query.to_owned());
    }
    if space
        .as_deref()
        .is_some_and(|id| !super::valid_identifier(id))
    {
        return Err("space_id is not an identifier".into());
    }
    if workspace != super::expected_workspace(computer, space.as_deref()) {
        return Err("workspace does not match the Computer".into());
    }
    if let Some(host) = public_host {
        super::validate_public_host(host, space.as_deref(), public_base)
            .map_err(|error| error.to_string())?;
    }
    if generation == 0 {
        return Err("generation must be greater than zero".into());
    }
    Ok(())
}

impl ArchiveRequest {
    /// Resolve the owner and validate the request before dispatching it.
    pub fn validated(
        mut self,
        computer: &str,
        query_space: Option<&str>,
        public_base: Option<&str>,
    ) -> Result<Self, String> {
        transfer_target(
            computer,
            &mut self.space_id,
            query_space,
            &self.workspace,
            self.generation,
            self.public_host.as_deref(),
            public_base,
        )?;
        self.validate_upload_url()?;
        encode_transfer_headers(&self.headers)?;
        Ok(self)
    }
}

impl RestoreRequest {
    /// Resolve the owner and normalize the expected digest before dispatch.
    pub fn validated(
        mut self,
        computer: &str,
        query_space: Option<&str>,
        public_base: Option<&str>,
    ) -> Result<Self, String> {
        transfer_target(
            computer,
            &mut self.space_id,
            query_space,
            &self.workspace,
            self.generation,
            self.public_host.as_deref(),
            public_base,
        )?;
        if self.token.is_empty() {
            return Err("token is required".into());
        }
        super::validate_worker_image(self.image.as_deref()).map_err(|error| error.to_string())?;
        validate_transfer_url(&self.download_url, "download_url")?;
        encode_transfer_headers(&self.download_headers)?;
        self.sha256 = normalize_sha256(&self.sha256)?;
        Ok(self)
    }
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

/// Reserve space for the single PUT fallback in a 1 MiB Kubernetes Secret.
/// URL lengths depend on the endpoint, key prefix and temporary credentials.
pub const MAX_ARCHIVE_MANIFEST_BYTES: usize =
    1024 * 1024 - MAX_TRANSFER_URL_BYTES - MAX_TRANSFER_HEADERS_BYTES;

/// Validate and encode the manifest before mounting it in a transfer job.
pub fn encode_archive_parts(parts: &ArchiveParts) -> Result<Vec<u8>, String> {
    if parts.part_size_bytes != ARCHIVE_PART_SIZE
        || !(1..=MAX_ARCHIVE_PARTS).contains(&parts.multipart_parts.len())
    {
        return Err("invalid archive part size or count".into());
    }
    for part in &parts.multipart_parts {
        validate_transfer_url(&part.uri, "multipart_parts.uri")?;
        validate_headers(&part.headers)?;
    }
    let bytes = serde_json::to_vec(parts).map_err(|_| "cannot encode archive parts")?;
    if bytes.len() > MAX_ARCHIVE_MANIFEST_BYTES {
        return Err("the archive part manifest is too large".into());
    }
    Ok(bytes)
}

/// Serializes signed headers into the compact JSON object stored in the Secret.
///
/// Header names must be HTTP tokens. Values are validated with the same byte
/// rule as the Worker's `http::HeaderValue::from_str`: horizontal tab and
/// visible ASCII (`0x20..=0x7e`) are accepted; every other control byte, DEL
/// (`0x7f`), and `0x80..=0xff` (non-ASCII/obs-text) are refused before they
/// can reach a Secret.
pub fn encode_transfer_headers(headers: &BTreeMap<String, String>) -> Result<String, String> {
    validate_headers(headers)?;
    let encoded =
        serde_json::to_string(headers).map_err(|_| "headers could not be encoded".to_owned())?;
    if encoded.len() > MAX_TRANSFER_HEADERS_BYTES {
        return Err("headers is too large".to_owned());
    }
    Ok(encoded)
}

fn validate_headers(headers: &BTreeMap<String, String>) -> Result<(), String> {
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
    Ok(())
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

impl ArchiveMetadata {
    /// Apply the same checks to the Worker result and to Supervisor replies.
    pub fn validated(mut self) -> Result<Self, String> {
        self.sha256 = normalize_sha256(&self.sha256)?;
        if self.bytes < MIN_ARCHIVE_BYTES {
            return Err(format!(
                "the archive job reported an impossibly small object of {} bytes",
                self.bytes
            ));
        }
        if self
            .parts
            .is_some_and(|n| n == 0 || n as usize > MAX_ARCHIVE_PARTS)
        {
            return Err("the archive job reported an invalid part count".into());
        }
        Ok(self)
    }
}

impl ArchiveStatusResponse {
    /// Read the mandatory fields of a successful transfer, including older
    /// Workers whose single PUT had no part count.
    pub fn into_metadata(self) -> Result<ArchiveMetadata, String> {
        ArchiveMetadata {
            sha256: self.sha256.ok_or("the archive job reported no checksum")?,
            bytes: self.bytes.ok_or("the archive job reported no size")?,
            parts: self.parts,
        }
        .validated()
    }
}

/// Refuse malformed termination messages rather than inventing missing metadata.
#[must_use]
pub fn parse_archive_metadata(message: Option<&str>) -> Option<ArchiveMetadata> {
    serde_json::from_str::<ArchiveMetadata>(message?)
        .ok()?
        .validated()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_metadata_accepts_legacy_and_multipart_at_the_compressed_size_floor() {
        let mut value = serde_json::json!({"sha256":"A".repeat(64),"bytes":16});
        let parse = |v: &serde_json::Value| parse_archive_metadata(Some(&v.to_string()));
        let legacy = parse(&value).unwrap();
        assert_eq!(legacy.sha256, "a".repeat(64));
        assert_eq!(legacy.parts, None);
        value["parts"] = 1.into();
        assert_eq!(parse(&value).unwrap().parts, Some(1));
        value["parts"] = 1025.into();
        assert_eq!(parse(&value), None);
        value["parts"] = 1.into();
        value["bytes"] = 15.into();
        assert_eq!(parse(&value), None);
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
    fn multipart_manifests_reject_malformed_parts_and_keep_legacy_single_put() {
        let malformed: Result<ArchiveRequest, _> =
            serde_json::from_value(serde_json::json!({"multipart_parts": [{"uri": false}]}));
        assert!(
            malformed.is_err(),
            "a malformed part is refused instead of becoming a single PUT"
        );
        let missing_parts: Result<ArchiveRequest, _> =
            serde_json::from_value(serde_json::json!({"part_size_bytes": ARCHIVE_PART_SIZE}));
        assert!(
            missing_parts.is_err(),
            "a part size without multipart_parts is refused"
        );

        let legacy: ArchiveRequest = serde_json::from_value(serde_json::json!({
            "url": "https://s3.example/archive",
        }))
        .unwrap();
        assert!(legacy.multipart.is_none());

        let single: ArchiveRequest = serde_json::from_value(serde_json::json!({
            "multipart_parts": [{"uri": "https://s3.example/part-1"}],
        }))
        .unwrap();
        let parts = single.multipart.expect("a single part is multipart");
        assert_eq!(parts.part_size_bytes, ARCHIVE_PART_SIZE);
        assert_eq!(parts.multipart_parts.len(), 1);
        assert_eq!(parts.multipart_parts[0].uri, "https://s3.example/part-1");

        let multiple: ArchiveRequest = serde_json::from_value(serde_json::json!({
            "multipart_parts": [
                {"uri": "https://s3.example/part-1", "headers": {"x-sig": "one"}},
                {"uri": "https://s3.example/part-2"},
            ],
            "part_size_bytes": ARCHIVE_PART_SIZE,
        }))
        .unwrap();
        let parts = multiple.multipart.expect("two parts are multipart");
        assert_eq!(parts.part_size_bytes, ARCHIVE_PART_SIZE);
        assert_eq!(parts.multipart_parts.len(), 2);
        assert_eq!(parts.multipart_parts[0].headers["x-sig"], "one");
        assert_eq!(parts.multipart_parts[1].uri, "https://s3.example/part-2");
    }

    #[test]
    fn archive_parts_refuse_oversized_manifests_and_invalid_shapes() {
        use crate::blob::ArchivePart;

        let part = |index: usize| ArchivePart {
            uri: format!("https://s3.example/part-{index}"),
            headers: BTreeMap::new(),
        };
        let valid = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE,
            multipart_parts: vec![part(1), part(2)],
        };
        let encoded = encode_archive_parts(&valid).expect("a valid manifest encodes");
        assert!(encoded.len() <= MAX_ARCHIVE_MANIFEST_BYTES);
        assert_eq!(
            serde_json::from_slice::<ArchiveParts>(&encoded)
                .unwrap()
                .multipart_parts
                .len(),
            2
        );

        let bad_size = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE - 1,
            multipart_parts: vec![part(1)],
        };
        assert!(encode_archive_parts(&bad_size).is_err());
        let empty = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE,
            multipart_parts: Vec::new(),
        };
        assert!(encode_archive_parts(&empty).is_err());
        let too_many = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE,
            multipart_parts: (0..=MAX_ARCHIVE_PARTS).map(part).collect(),
        };
        assert!(encode_archive_parts(&too_many).is_err());

        let long_uri = format!(
            "https://s3.example/{}",
            "a".repeat(MAX_TRANSFER_URL_BYTES - "https://s3.example/".len())
        );
        assert_eq!(long_uri.len(), MAX_TRANSFER_URL_BYTES);
        let oversized = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE,
            multipart_parts: (0..70)
                .map(|_| ArchivePart {
                    uri: long_uri.clone(),
                    headers: BTreeMap::new(),
                })
                .collect(),
        };
        assert!(
            encode_archive_parts(&oversized)
                .unwrap_err()
                .contains("too large")
        );

        let invalid_uri = ArchiveParts {
            part_size_bytes: ARCHIVE_PART_SIZE,
            multipart_parts: vec![ArchivePart {
                uri: "ftp://s3.example/part-1".to_owned(),
                headers: BTreeMap::new(),
            }],
        };
        assert!(encode_archive_parts(&invalid_uri).is_err());
    }
}
