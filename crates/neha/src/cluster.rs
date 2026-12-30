//! Cross-process contracts for a Cluster deployment.
//!
//! The Gateway signs one internal request the same way every Space verifies it,
//! each lease predicate measures the same TTL, and both Supervisors accept the
//! same `/v1/workers` JSON. Keeping those bytes, values, and rules in the
//! zero-I/O kernel crate makes them one source instead of one copy per process.
//!
//! A signature is `t=<unix seconds>,v=<lowercase hex HMAC-SHA256>` over
//! `"<method> <target>\n<timestamp>\n<host>"`. Verification refuses a value
//! outside the clock window and compares in constant time.

use std::net::IpAddr;
use std::sync::Arc;

use hmac::{Hmac, KeyInit as _, Mac as _};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use uuid::Uuid;

pub mod admission;
pub mod transfer;
pub use transfer::{
    ArchiveRequest, ArchiveStatusResponse, RestoreRequest, RestoreStatusResponse,
    TransferAcceptedResponse, TransferState,
};

/// The HTTP header that carries one Gateway signature.
pub const GATEWAY_SIGNATURE_HEADER: &str = "x-neha-gateway-signature";

/// The accepted Gateway clock window in seconds.
pub const GATEWAY_SIGNATURE_WINDOW_SECONDS: i64 = 30;

/// How long a Cluster Space lease or node heartbeat stays live.
///
/// Every SQL predicate that decides liveness measures this one duration, so a
/// change cannot make the Gateway route to an owner a Space considers dead.
pub const CLUSTER_LEASE_TTL_SECS: i64 = 15;

/// The HTTP header that carries a Supervisor's monotonic epoch.
pub const EPOCH_HEADER: &str = "x-neha-epoch";

/// The HTTP header a misdirected Pod uses to name the Space's current Owner address.
pub const OWNER_ADDR_HEADER: &str = "x-neha-owner-addr";

/// The HTTP header a Supervisor uses to report its Hosted Worker capacity pressure.
pub const CAPACITY_PRESSURE_HEADER: &str = "x-neha-capacity-pressure";

/// The stable `code` a Supervisor body carries when the Hosted Worker queue is full.
pub const CAPACITY_EXHAUSTED_CODE: &str = "capacity_exhausted";

/// The shortest valid Space address, in ASCII bytes.
pub const SPACE_ADDRESS_MIN: usize = 3;

/// The longest valid Space address, in ASCII bytes.
pub const SPACE_ADDRESS_MAX: usize = 48;

/// Words a Space may not take, because the deployment uses them or a person
/// would read them as the product rather than one Space.
pub const RESERVED_SPACE_ADDRESSES: [&str; 36] = [
    "www",
    "app",
    "api",
    "auth",
    "hub",
    "admin",
    "login",
    "logout",
    "signup",
    "oauth",
    "oidc",
    "ws",
    "cdn",
    "static",
    "assets",
    "spaces",
    "space",
    "neha",
    "help",
    "support",
    "status",
    "security",
    "privacy",
    "terms",
    "billing",
    "docs",
    "blog",
    "mail",
    "dev",
    "test",
    "staging",
    "prod",
    "internal",
    "localhost",
    "root",
    "account",
];

/// Maps an IPv4-mapped IPv6 address to the IPv4 address it names.
#[must_use]
pub fn canonical_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        IpAddr::V4(address) => IpAddr::V4(address),
    }
}

/// Returns whether an IP address is unspecified (`0.0.0.0`, `::`, or `::ffff:0.0.0.0`).
#[must_use]
pub fn is_unspecified_ip(address: IpAddr) -> bool {
    canonical_ip(address).is_unspecified()
}

/// One deployment's Gateway HMAC credential.
pub struct GatewaySignature {
    secret: Vec<u8>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl std::fmt::Debug for GatewaySignature {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewaySignature")
            .field("configured", &true)
            .finish_non_exhaustive()
    }
}

impl GatewaySignature {
    /// Builds a signer from the deployment's secret bytes and clock.
    ///
    /// `now` returns the current Unix time in seconds. The deployment passes
    /// the operating system clock; tests pin their own clock.
    #[must_use]
    pub fn with_clock_fn(
        secret: impl Into<Vec<u8>>,
        now: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            secret: secret.into(),
            now,
        }
    }

    /// Builds a signer whose clock a test can pin.
    #[doc(hidden)]
    #[must_use]
    pub fn with_clock(secret: impl Into<Vec<u8>>, now: i64) -> Self {
        Self::with_clock_fn(secret, Arc::new(move || now))
    }

    /// Signs the method, raw path and query, Host, and current Unix timestamp.
    #[must_use]
    pub fn sign(&self, method: &str, target: &str, host: &str) -> String {
        let timestamp = (self.now)();
        let signature = self.mac(method, target, host, timestamp);
        format!("t={timestamp},v={}", hex(&signature))
    }

    /// Verifies one header value with the same byte format as the signer.
    #[must_use]
    pub fn verify(&self, method: &str, target: &str, host: &str, value: &str) -> bool {
        let Some((timestamp, signature)) = value.split_once(',') else {
            return false;
        };
        let Some(timestamp) = timestamp.strip_prefix("t=") else {
            return false;
        };
        let Some(signature) = signature.strip_prefix("v=") else {
            return false;
        };
        if signature.len() != 64 || !signature.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return false;
        }
        let Ok(timestamp) = timestamp.parse::<i64>() else {
            return false;
        };
        let now = (self.now)();
        if timestamp < now.saturating_sub(GATEWAY_SIGNATURE_WINDOW_SECONDS)
            || timestamp > now.saturating_add(GATEWAY_SIGNATURE_WINDOW_SECONDS)
        {
            return false;
        }
        let supplied = decode_hex(signature);
        let expected = self.mac(method, target, host, timestamp);
        bool::from(expected.as_slice().ct_eq(&supplied))
    }

    fn mac(&self, method: &str, target: &str, host: &str, timestamp: i64) -> [u8; 32] {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.secret).expect("HMAC accepts any key size");
        mac.update(format!("{method} {target}\n{timestamp}\n{host}").as_bytes());
        mac.finalize().into_bytes().into()
    }
}

fn decode_hex(value: &str) -> [u8; 32] {
    let mut output = [0_u8; 32];
    let (pairs, remainder) = value.as_bytes().as_chunks::<2>();
    debug_assert!(remainder.is_empty());
    for (byte, pair) in output.iter_mut().zip(pairs) {
        *byte = (hex_digit(pair[0]) << 4) | hex_digit(pair[1]);
    }
    output
}

fn hex_digit(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => unreachable!("the caller validated hexadecimal input"),
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

/// Why a Supervisor refused a `public_host` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PublicHostError {
    /// No Host was named at all.
    #[error("public host is required")]
    Required,
    /// The value is not an ASCII `host[:port]`.
    #[error("public host is not a host")]
    NotAHost,
    /// The port is empty, not ASCII digits, or outside `1..=65535`.
    #[error("public host port is not valid")]
    InvalidPort,
    /// A hosted Host must stay under the deployment's public base.
    #[error("public host leaves the deployment domain")]
    LeavesDomain,
    /// The Space label does not satisfy the address rule.
    #[error("public host is not a Space address")]
    NotASpaceAddress,
}

/// Validates a `public_host` value for Hosted Worker and Space routing.
///
/// Rejects empty hosts, ASCII control or whitespace characters (including CRLF
/// and trailing newlines), non-ASCII characters (including Unicode digits such
/// as `"٣"`), path and authority punctuation, invalid or out-of-range ports
/// (`1..=65535`), and — when `space_id` is present — enforces SingleOrigin
/// bare-domain match or `<space-address>.<public-base>` confinement with ASCII
/// `[a-z0-9-]` labels.
pub fn validate_public_host(
    value: &str,
    space_id: Option<&str>,
    public_base: Option<&str>,
) -> Result<(), PublicHostError> {
    if value.is_empty() {
        return Err(PublicHostError::Required);
    }
    if !value.is_ascii()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || value.contains('/')
        || value.contains('\\')
        || value.contains('?')
        || value.contains('#')
        || value.contains('@')
    {
        return Err(PublicHostError::NotAHost);
    }
    let (hostname, port) = match value.split_once(':') {
        Some((hostname, port)) => (hostname, Some(port)),
        None => (value, None),
    };
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|byte| byte.is_ascii_digit())
            || port.parse::<u16>().map_or(true, |number| number == 0))
    {
        return Err(PublicHostError::InvalidPort);
    }
    let hostname = hostname.to_ascii_lowercase();
    if hostname.is_empty() {
        return Err(PublicHostError::Required);
    }
    if space_id.is_some() {
        let base = public_base
            .map(|domain| {
                domain
                    .split_once(':')
                    .map_or(domain, |(host, _)| host)
                    .to_ascii_lowercase()
            })
            .filter(|domain| !domain.is_empty());
        // A SingleOrigin deployment serves the Space on the bare public base,
        // which no single-label Space address rule can accept. A Subdomain
        // deployment serves `<address>.<public_base>`.
        let address = match base {
            Some(domain) if hostname == domain => None,
            Some(domain) => {
                let suffix = format!(".{domain}");
                let Some(address) = hostname.strip_suffix(&suffix) else {
                    return Err(PublicHostError::LeavesDomain);
                };
                Some(address)
            }
            None => Some(hostname.as_str()),
        };
        if let Some(address) = address
            && !valid_space_address(address)
        {
            return Err(PublicHostError::NotASpaceAddress);
        }
    }
    Ok(())
}

/// Returns whether a value matches the syntax of a single-label Space address.
///
/// 3 to 48 ASCII bytes: lowercase letters, digits, and single interior hyphens.
#[must_use]
pub fn valid_space_address(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() < SPACE_ADDRESS_MIN || bytes.len() > SPACE_ADDRESS_MAX {
        return false;
    }
    let is_edge = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    is_edge(bytes[0])
        && is_edge(bytes[bytes.len() - 1])
        && bytes.iter().all(|&byte| is_edge(byte) || byte == b'-')
        && !value.contains("--")
}

/// Validates and normalizes a Space address for creation, rejecting reserved names.
pub fn validate_space_address(address: &str) -> Result<String, String> {
    let address = address.trim().to_ascii_lowercase();
    if address.len() < SPACE_ADDRESS_MIN || address.len() > SPACE_ADDRESS_MAX {
        return Err(format!(
            "a Space address is {SPACE_ADDRESS_MIN} to {SPACE_ADDRESS_MAX} characters"
        ));
    }
    let bytes = address.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err("a Space address starts with a letter or a digit".to_owned());
    }
    if !bytes[bytes.len() - 1].is_ascii_lowercase() && !bytes[bytes.len() - 1].is_ascii_digit() {
        return Err("a Space address ends with a letter or a digit".to_owned());
    }
    if bytes
        .iter()
        .any(|byte| !byte.is_ascii_lowercase() && !byte.is_ascii_digit() && *byte != b'-')
    {
        return Err("a Space address uses lowercase letters, digits, and hyphens".to_owned());
    }
    if address.contains("--") {
        return Err("a Space address has no two hyphens in a row".to_owned());
    }
    if RESERVED_SPACE_ADDRESSES.contains(&address.as_str()) {
        return Err("that address is reserved".to_owned());
    }

    Ok(address)
}

/// Returns whether a value is a canonical lowercase UUID the Supervisors accept.
#[must_use]
pub fn valid_identifier(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|parsed| parsed.to_string() == value)
}

/// Returns the deployment-relative Workspace name one Computer uses.
#[must_use]
pub fn expected_workspace(computer: &str, space_id: Option<&str>) -> String {
    match space_id {
        Some(space_id) => format!("spaces/{space_id}/workspaces/{computer}"),
        None => format!("workspaces/{computer}"),
    }
}

/// Why a Supervisor refused a requested Worker image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WorkerImageError {
    /// An image was named but is blank.
    #[error("worker image is required when provided")]
    Empty,
    /// The image contains whitespace or a control character.
    #[error("worker image is not an image reference")]
    NotAReference,
    /// A configured prefix is empty or malformed.
    #[error("NEHA_WORKER_IMAGE_ALLOWLIST requires comma-separated image prefixes")]
    InvalidPrefix,
    /// The operator has not authorized this override.
    #[error("worker image is not allowed by this Supervisor")]
    NotAllowed,
}

/// Operator-approved prefixes for Worker image overrides. The configured
/// default is always trusted; an empty policy authorizes no other image.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkerImageAllowlist(Vec<String>);

impl std::str::FromStr for WorkerImageAllowlist {
    type Err = WorkerImageError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.trim().is_empty() {
            return Ok(Self::default());
        }
        let mut prefixes = Vec::new();
        for prefix in value.split(',').map(str::trim) {
            let candidate = prefix.strip_suffix('/').unwrap_or(prefix);
            if validate_worker_image(Some(candidate)).is_err() {
                return Err(WorkerImageError::InvalidPrefix);
            }
            prefixes.push(prefix.to_owned());
        }
        Ok(Self(prefixes))
    }
}

impl WorkerImageAllowlist {
    /// Reject an unauthorized override before the Supervisor touches resources.
    pub fn check(
        &self,
        default_image: &str,
        requested: Option<&str>,
    ) -> Result<(), WorkerImageError> {
        validate_worker_image(requested)?;
        let Some(image) = requested.map(str::trim) else {
            return Ok(());
        };
        if image == default_image
            || self
                .0
                .iter()
                .any(|prefix| prefix_matches_image(prefix, image))
        {
            Ok(())
        } else {
            Err(WorkerImageError::NotAllowed)
        }
    }
}

/// A bare string prefix can never extend across an image reference boundary.
fn prefix_matches_image(prefix: &str, image: &str) -> bool {
    let Some(suffix) = image.strip_prefix(prefix) else {
        return false;
    };
    if prefix.ends_with('/') {
        return !suffix.is_empty();
    }
    if prefix.ends_with(':') {
        return !suffix.is_empty() && !suffix.contains(['/', ':', '@']);
    }
    if prefix.ends_with('@') {
        return !suffix.is_empty() && !suffix.contains(['/', '@']);
    }
    if suffix.is_empty() {
        return true;
    }
    let name = prefix.split_once('@').map_or(prefix, |(name, _)| name);
    let prefix_pinned = prefix.contains('@')
        || name
            .rsplit_once(':')
            .is_some_and(|(_, tail)| !tail.contains('/'));
    if prefix_pinned {
        return false;
    }
    if let Some(tag) = suffix.strip_prefix(':') {
        !tag.is_empty() && !tag.contains('/')
    } else if let Some(digest) = suffix.strip_prefix('@') {
        !digest.is_empty() && !digest.contains(['/', '@'])
    } else {
        prefix.contains('/') && suffix.starts_with('/')
    }
}

/// Validates the optional Worker image override both Supervisors accept.
///
/// `None` means the Supervisor's configured default. A value must not be blank
/// and must have a readable repository path before an optional tag or digest.
pub fn validate_worker_image(image: Option<&str>) -> Result<(), WorkerImageError> {
    let Some(image) = image else {
        return Ok(());
    };
    let image = image.trim();
    if image.is_empty() {
        return Err(WorkerImageError::Empty);
    }
    if image.chars().any(|character| {
        character.is_whitespace() || character.is_control() || matches!(character, '?' | '#' | '*')
    }) || image.starts_with('/')
        || image.ends_with('/')
        || image.contains("//")
    {
        return Err(WorkerImageError::NotAReference);
    }
    let name = image.split_once('@').map_or(image, |(name, _)| name);
    let repository = name
        .rsplit_once(':')
        .filter(|(_, tail)| !tail.contains('/'))
        .map_or(name, |(repository, _)| repository);
    if repository
        .split('/')
        .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err(WorkerImageError::NotAReference);
    }
    Ok(())
}

/// The body of `POST /v1/workers`.
///
/// Unknown fields remain accepted so a newer Space can add optional fields
/// without breaking an older Supervisor. Missing fields default to empty and
/// are refused by the Supervisor's own validation, which names the field.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CreateWorkerRequest {
    /// The Computer identifier.
    #[serde(default)]
    pub computer: String,
    /// The Computer's Workspace path in the Space's data model.
    #[serde(default)]
    pub workspace: String,
    /// The hosted Space identifier, when this Worker belongs to one.
    #[serde(default)]
    pub space_id: Option<String>,
    /// The public Host the Worker reports to the Space.
    #[serde(default)]
    pub public_host: Option<String>,
    /// The Computer token the Worker uses to connect out.
    #[serde(default)]
    pub token: String,
    /// The target Worker image tag.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

/// The body returned by `POST /v1/workers`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CreateWorkerResponse {
    /// The Worker resource name.
    pub container: String,
}

/// How much a Hosted Worker start deserves a free capacity slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPriority {
    /// P0: a User's interactive Run, a manual Wake, or a watched screen.
    #[default]
    Interactive,
    /// P1: a silent Watcher check, `always_on` startup, or other unattended work.
    Unattended,
}

impl StartPriority {
    /// Returns the stable spelling this priority carries on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Unattended => "unattended",
        }
    }
}

/// How close a Supervisor is to its active Worker capacity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityPressure {
    /// Capacity is available and no Worker is waiting.
    #[default]
    Normal,
    /// No Worker is waiting, but active Workers reached the high watermark.
    High,
    /// A Worker is waiting, the limit is reached, or the cluster cannot schedule.
    Full,
}

impl CapacityPressure {
    /// Returns the stable spelling this pressure carries on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::High => "high",
            Self::Full => "full",
        }
    }

    /// Parses a pressure header value, refusing anything outside the protocol.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "normal" => Some(Self::Normal),
            "high" => Some(Self::High),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// The optional body of `POST /v1/workers/{computer}/start`.
///
/// A Space sends one to tell the Supervisor it understands queued answers and
/// which priority and fairness group its demand belongs to. An older Space
/// sends no body; the Supervisor keeps its legacy answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartWorkerRequest {
    /// The demand priority; absent reads as interactive.
    #[serde(default)]
    pub priority: StartPriority,
    /// The fairness group used to rotate queued Workers, usually the Computer's
    /// owner. Absent treats the Worker as its own group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fair_key: Option<String>,
    /// When the Space first saw this demand queue, in Unix milliseconds.
    ///
    /// The Supervisor clamps it to the last fifteen minutes and only uses it
    /// to approximate queue order when a new Leader rebuilds the queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_since_ms: Option<u64>,
}

/// The longest accepted `fair_key`, in bytes.
pub const MAX_FAIR_KEY_BYTES: usize = 128;

impl StartWorkerRequest {
    /// Validates the optional client-supplied fields.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(fair_key) = &self.fair_key
            && (fair_key.is_empty()
                || fair_key.len() > MAX_FAIR_KEY_BYTES
                || fair_key.chars().any(char::is_control))
        {
            return Err(format!(
                "fair_key must be a non-empty string of at most {MAX_FAIR_KEY_BYTES} bytes without control characters"
            ));
        }
        Ok(())
    }
}

/// The status a queued `POST /v1/workers/{computer}/start` reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartWorkerStatus {
    /// No capacity slot is free; retry after `retry_after_ms`.
    Queued,
}

/// The body of a `202 Accepted` start answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartWorkerResponse {
    /// The answer status.
    pub status: StartWorkerStatus,
    /// How long the Space should wait before asking again.
    pub retry_after_ms: u64,
    /// The Supervisor's capacity pressure at the time of the answer.
    pub pressure: CapacityPressure,
    /// Why the Worker waits: `capacity_limit` or `cluster_capacity`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One Supervisor's live Hosted Worker capacity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapacitySnapshot {
    /// Workers observed active (running, starting, or pending).
    pub active: usize,
    /// The configured active Worker limit, when the deployment sets one.
    pub limit: Option<usize>,
    /// Workers waiting for a slot.
    pub queued: usize,
    /// The pressure derived from the active count, queue, and cluster state.
    pub pressure: CapacityPressure,
}

/// The observed state of a Computer's reset Job.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetState {
    /// No reset Job has mounted the Workspace.
    None,
    /// A reset Job is active or pending.
    Running,
    /// The latest reset Job completed successfully.
    Complete,
    /// The latest reset Job failed.
    Failed,
}

impl ResetState {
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

/// The body returned by `GET /v1/workers/{computer}/reset`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResetStatusResponse {
    /// The reset state.
    pub state: ResetState,
    /// The PVC reset generation; zero means no reset has been recorded.
    pub generation: u64,
}

/// The body returned by an accepted `POST /v1/workers/{computer}/reset`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ResetAcceptedResponse {
    /// The generation this reset runs in.
    pub generation: u64,
}

/// The ownership query accepted by single-Worker operations.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct WorkerQuery {
    /// The Space that must own the Worker.
    pub space_id: Option<String>,
}

/// The retention choice accepted by Space-wide deletion.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SpaceWorkersQuery {
    /// Whether Workspace data survives the deletion; omitted means `true`.
    pub keep_data: Option<bool>,
}

/// One JSON contract fixture both Supervisors and the Cluster verify.
///
/// `create_worker` cases name a request body and whether the shared contract
/// accepts it. `public_host` cases name a value, the Space and public base it
/// is validated against, and whether it is accepted.
pub const SUPERVISOR_CONTRACT_FIXTURE: &str = include_str!("cluster/supervisor_contract.json");

#[cfg(test)]
mod tests {
    use super::{
        GATEWAY_SIGNATURE_WINDOW_SECONDS, GatewaySignature, PublicHostError,
        SUPERVISOR_CONTRACT_FIXTURE, valid_identifier, valid_space_address, validate_public_host,
    };

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";

    #[test]
    fn signatures_match_the_documented_byte_format() {
        let signer = GatewaySignature::with_clock(b"gateway secret".to_vec(), 1_000);
        let target = "/internal/spaces/01890a5d-ac96-774b-bcce-b302099a8057/wake?x=1";
        let host = "neha-gateway.neha-system.svc.cluster.local:7337";
        let signed = signer.sign("POST", target, host);
        let (timestamp, signature) = signed.split_once(',').unwrap();
        assert_eq!(timestamp, "t=1000");
        let signature = signature.strip_prefix("v=").unwrap();
        assert_eq!(signature.len(), 64);

        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"gateway secret").unwrap();
        use hmac::{KeyInit as _, Mac as _};
        mac.update(format!("POST {target}\n1000\n{host}").as_bytes());
        assert_eq!(signature, hex(&mac.finalize().into_bytes()));
        assert!(signer.verify("POST", target, host, &signed));
        assert!(!signer.verify("GET", target, host, &signed));
    }

    #[test]
    fn stale_and_malformed_signatures_are_refused() {
        let signer = GatewaySignature::with_clock(b"secret".to_vec(), 1_000);
        for timestamp in [
            1_000 - GATEWAY_SIGNATURE_WINDOW_SECONDS - 1,
            1_000 + GATEWAY_SIGNATURE_WINDOW_SECONDS + 1,
        ] {
            let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"secret").unwrap();
            use hmac::{KeyInit as _, Mac as _};
            mac.update(format!("GET /\n{timestamp}\nneha.example").as_bytes());
            let value = format!("t={timestamp},v={}", hex(&mac.finalize().into_bytes()));
            assert!(!signer.verify("GET", "/", "neha.example", &value));
        }
        for value in ["", "t=1", "x=1,v=00", "t=1,v=xyz", "1000,v=00"] {
            assert!(
                !signer.verify("GET", "/", "neha.example", value),
                "{value:?}"
            );
        }
    }

    #[test]
    fn a_signer_reads_its_injected_clock_on_each_check() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicI64, Ordering};

        let now = Arc::new(AtomicI64::new(1_000));
        let signer = GatewaySignature::with_clock_fn(
            b"secret".to_vec(),
            Arc::new({
                let now = Arc::clone(&now);
                move || now.load(Ordering::SeqCst)
            }),
        );
        let signed = signer.sign("GET", "/", "neha.example");
        assert!(signer.verify("GET", "/", "neha.example", &signed));

        now.store(1_000 + GATEWAY_SIGNATURE_WINDOW_SECONDS, Ordering::SeqCst);
        assert!(signer.verify("GET", "/", "neha.example", &signed));
        now.store(
            1_000 + GATEWAY_SIGNATURE_WINDOW_SECONDS + 1,
            Ordering::SeqCst,
        );
        assert!(!signer.verify("GET", "/", "neha.example", &signed));
    }

    #[test]
    fn public_hosts_follow_the_shared_contract() {
        // The JSON fixture is the single table both Supervisors' tests read;
        // this test proves the validator agrees with every case it states.
        for (value, space, base, expected) in fixture_public_host_cases() {
            assert_eq!(
                validate_public_host(&value, space.as_deref(), base.as_deref()),
                expected,
                "{value:?} space={space:?} base={base:?}"
            );
        }
    }

    #[test]
    fn worker_image_overrides_require_an_explicit_matching_prefix() {
        use super::{WorkerImageAllowlist, WorkerImageError};

        let default = "worker:stable";
        let empty = WorkerImageAllowlist::default();
        assert!(empty.check(default, None).is_ok());
        assert!(empty.check(default, Some(default)).is_ok());
        assert_eq!(
            empty.check(default, Some("worker:other")),
            Err(WorkerImageError::NotAllowed)
        );
        let policy: WorkerImageAllowlist = "registry.example/team/, local-".parse().unwrap();
        for image in [default, "registry.example/team/python:v1"] {
            policy.check(default, Some(image)).unwrap();
        }
        for image in [
            "local-rust:1",
            "registry.example/team-evil/a",
            "local-evil.example/image",
            "registry.example/team/a b",
        ] {
            assert!(policy.check(default, Some(image)).is_err());
        }
        for invalid in [",", "repo/,,other/", "*", "https://registry.example/"] {
            assert!(invalid.parse::<WorkerImageAllowlist>().is_err());
        }
    }

    #[test]
    fn worker_image_prefixes_respect_repository_tags_and_digests() {
        use super::{WorkerImageAllowlist, WorkerImageError, validate_worker_image};

        let default = "worker:stable";
        let digest = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let policy: WorkerImageAllowlist =
            "ghcr.io/foo,ghcr.io/team/,localhost:5000/team,neha-worker"
                .parse()
                .unwrap();
        for image in [
            "ghcr.io/foo/img:1",
            "ghcr.io/foo:v1",
            &format!("ghcr.io/foo@{digest}"),
            "ghcr.io/team/python:v1",
            "localhost:5000/team/py:1",
            "neha-worker:v1",
            "ghcr.io/team/python@sha256:0123",
        ] {
            validate_worker_image(Some(image)).unwrap();
            policy
                .check(default, Some(image))
                .unwrap_or_else(|error| panic!("{image}: {error}"));
        }
        for image in [
            "ghcr.io/foobar/img:1",
            "ghcr.io/foo-evil:1",
            "ghcr.io/team-evil/py:1",
            "localhost:5000/team-evil/py:1",
            "neha-worker-evil:v1",
            "neha-worker/evil:v1",
            "ghcr.io/team/../other/evil:1",
            "ghcr.io/team//img:1",
            "ghcr.io/team/img?x=1",
            "ghcr.io/team/img#frag",
        ] {
            let result = policy.check(default, Some(image));
            if let Err(error) = &result {
                assert!(matches!(
                    error,
                    WorkerImageError::NotAllowed | WorkerImageError::NotAReference
                ));
            }
            assert!(result.is_err(), "{image}");
        }
        for image in [
            "/ghcr.io/team/img:1",
            "ghcr.io/team/img/",
            "ghcr.io/team//img:1",
            "ghcr.io/team/./img:1",
            "ghcr.io/team/../other/img:1",
            "ghcr.io/team/:v1",
            "ghcr.io/team/@sha256:0123",
            "ghcr.io/team/img?x=1",
            "ghcr.io/team/img#frag",
            "ghcr.io/team/img*",
        ] {
            assert_eq!(
                validate_worker_image(Some(image)),
                Err(WorkerImageError::NotAReference),
                "{image}"
            );
        }
        let prefixes: WorkerImageAllowlist = "worker:,ghcr.io/foo@,ghcr.io/team/".parse().unwrap();
        prefixes.check(default, Some("worker:v1")).unwrap();
        prefixes
            .check(default, Some(&format!("ghcr.io/foo@{digest}")))
            .unwrap();
        prefixes.check(default, Some("ghcr.io/team/py:1")).unwrap();
        assert_eq!(
            prefixes.check(default, Some("worker:")),
            Err(WorkerImageError::NotAllowed)
        );
        assert_eq!(
            prefixes.check(default, Some("ghcr.io/foo@")),
            Err(WorkerImageError::NotAllowed)
        );
        for invalid in ["/repo", "repo//img", "repo/../img", "repo?x", "repo#x", "*"] {
            assert!(
                invalid.parse::<WorkerImageAllowlist>().is_err(),
                "{invalid}"
            );
        }
        let namespace: WorkerImageAllowlist = "repo/".parse().unwrap();
        namespace.check(default, Some("repo/img:1")).unwrap();
        assert_eq!(
            namespace.check(default, Some("repo:1")),
            Err(WorkerImageError::NotAllowed)
        );
        let repository: WorkerImageAllowlist = "ghcr.io/team/python".parse().unwrap();
        repository
            .check(default, Some("ghcr.io/team/python:v1"))
            .unwrap();
        assert_eq!(
            repository.check(default, Some("ghcr.io/team/python-evil:latest")),
            Err(WorkerImageError::NotAllowed)
        );
        // A bare name or trailing-colon prefix must not cross a registry port into another host.
        for allow in ["worker", "worker:"] {
            let allowlist: WorkerImageAllowlist = allow.parse().unwrap();
            allowlist.check(default, Some("worker:v1")).unwrap();
            assert_eq!(
                allowlist.check(default, Some("worker:5000/evil:latest")),
                Err(WorkerImageError::NotAllowed),
                "{allow}"
            );
        }
        // Tag-pinned and digest-pinned allowlist entries match only the pinned reference.
        let tagged: WorkerImageAllowlist = "ghcr.io/foo:v1".parse().unwrap();
        tagged.check(default, Some("ghcr.io/foo:v1")).unwrap();
        for image in [
            format!("ghcr.io/foo:v1@{digest}"),
            "ghcr.io/foo:v1/evil".to_owned(),
            "ghcr.io/foo:v1:extra".to_owned(),
        ] {
            assert_eq!(
                tagged.check(default, Some(&image)),
                Err(WorkerImageError::NotAllowed),
                "{image}"
            );
        }
        let pinned_ref = format!("ghcr.io/foo@{digest}");
        let digested: WorkerImageAllowlist = pinned_ref.parse().unwrap();
        digested.check(default, Some(&pinned_ref)).unwrap();
        for image in [
            format!("{pinned_ref}/evil"),
            format!("{pinned_ref}:tag"),
            format!("ghcr.io/foo@sha256:{}", "f".repeat(64)),
        ] {
            assert_eq!(
                digested.check(default, Some(&image)),
                Err(WorkerImageError::NotAllowed),
                "{image}"
            );
        }
        // A registry host with an explicit port still allows nested repositories under the prefix.
        let registry_port: WorkerImageAllowlist = "localhost:5000/team".parse().unwrap();
        registry_port
            .check(default, Some("localhost:5000/team/py:1"))
            .unwrap();
    }

    #[test]
    fn create_worker_fixture_states_the_shared_acceptance() {
        let fixture: serde_json::Value = serde_json::from_str(SUPERVISOR_CONTRACT_FIXTURE).unwrap();
        for case in fixture["create_worker"].as_array().unwrap() {
            let request: super::CreateWorkerRequest =
                serde_json::from_value(case["request"].clone()).unwrap();
            assert!(!case["name"].as_str().unwrap().is_empty());
            let accepted = valid_identifier(&request.computer)
                && request.space_id.as_deref().is_none_or(valid_identifier)
                && request.workspace
                    == super::expected_workspace(&request.computer, request.space_id.as_deref())
                && !request.token.is_empty()
                && super::validate_worker_image(request.image.as_deref()).is_ok()
                && request.public_host.as_deref().is_none_or(|host| {
                    super::validate_public_host(
                        host,
                        request.space_id.as_deref(),
                        case["public_base"].as_str(),
                    )
                    .is_ok()
                });
            assert_eq!(
                accepted,
                case["valid"].as_bool().unwrap(),
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn identifiers_and_space_addresses_match_the_supervisor_contract() {
        assert!(valid_identifier(COMPUTER));
        assert!(!valid_identifier("nope"));
        assert!(!valid_identifier(&COMPUTER.to_ascii_uppercase()));
        assert!(!valid_space_address("a"));
        assert!(valid_space_address("abc"));
        assert!(!valid_space_address("ab"));
        assert!(valid_space_address("a-b"));
        assert!(!valid_space_address("a--b"));
        assert!(!valid_space_address("-ab"));
        assert!(!valid_space_address("ABC"));
        assert!(super::validate_space_address("default").is_ok());
        assert!(super::validate_space_address("admin").is_err());
        assert!(super::is_unspecified_ip("0.0.0.0".parse().unwrap()));
        assert!(super::is_unspecified_ip("::ffff:0.0.0.0".parse().unwrap()));
        assert!(!super::is_unspecified_ip("10.0.0.1".parse().unwrap()));
    }

    type PublicHostCase = (
        String,
        Option<String>,
        Option<String>,
        Result<(), PublicHostError>,
    );

    fn fixture_public_host_cases() -> Vec<PublicHostCase> {
        let fixture: serde_json::Value = serde_json::from_str(SUPERVISOR_CONTRACT_FIXTURE).unwrap();
        fixture["public_host"]
            .as_array()
            .unwrap()
            .iter()
            .map(|case| {
                let expected = case["error"].as_str().map_or(Ok(()), |error| {
                    Err(match error {
                        "required" => PublicHostError::Required,
                        "not_a_host" => PublicHostError::NotAHost,
                        "invalid_port" => PublicHostError::InvalidPort,
                        "leaves_domain" => PublicHostError::LeavesDomain,
                        "not_a_space_address" => PublicHostError::NotASpaceAddress,
                        other => panic!("unknown fixture error {other}"),
                    })
                });
                (
                    case["value"].as_str().unwrap().to_owned(),
                    case["space_id"].as_str().map(str::to_owned),
                    case["public_base"].as_str().map(str::to_owned),
                    expected,
                )
            })
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
