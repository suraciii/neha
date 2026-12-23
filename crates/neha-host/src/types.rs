//! Shared Control Plane and Deployment runtime configuration, mailer, outcome,
//! and error types.

use std::path::{Path, PathBuf};
use tokio::time::Duration;

use neha::config::Storage;
use neha::identity::MAX_DISPLAY_NAME_CHARS;
use neha::space_backend::SpaceBackendError;

use crate::control_plane::mail;
use crate::store::{HostAccount, HostError};

pub use crate::store::DELETED_SPACE_RETENTION as SPACE_RETENTION;
pub use neha_host_api::{AdmissionSettings, SpaceInvitationInfo};

/// Refuses the pre-unification flat Space layout without changing its files.
///
/// The Deployment layout owns `host/` and `spaces/`; a root that still holds
/// the old Space database or auxiliary directories belongs to an alpha build.
/// Migration is deliberately unsupported, so the Operator archives it first.
pub fn reject_legacy_home(root: &Path) -> Result<(), HostingError> {
    const LEGACY_ENTRIES: [&str; 9] = [
        "db/neha.sqlite3",
        "db/neha-1.sqlite3",
        "db.sqlite",
        "home.json",
        "attachments",
        "pages",
        "space.json",
        "identity.db",
        "db",
    ];
    let mut markers = LEGACY_ENTRIES
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    if !root.join("host").exists() && !root.join("spaces").exists() {
        if root.join("secrets/master.key").exists() {
            markers.push("secrets/master.key".to_owned());
        }
        let directories = [
            "secrets",
            "state",
            "blobs",
            "workspaces",
            "computers",
            "plugin-data",
            "plugins",
        ];
        let present = directories
            .into_iter()
            .filter(|name| root.join(name).exists())
            .collect::<Vec<_>>();
        if present.len() >= 2 {
            markers.push(present[0].to_owned());
        }
    }
    for name in markers {
        let path = root.join(&name);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                return Err(HostingError::Message(format!(
                    "the old flat Space layout at {} contains {name}; archive that directory and start with an empty NEHA_HOME (the unified layout uses host/ and spaces/<space_id>/)",
                    root.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(HostingError::Message(format!(
                    "cannot inspect the old Space layout at {}: {error}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// How long one handoff code lives.
pub const HANDOFF_TTL: Duration = Duration::from_secs(120);
/// How long the first Operator's initialization token lives.
pub const OPERATOR_TOKEN_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long one Account invitation lives.
pub(crate) const INVITATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long one Space invitation lives.
pub(crate) const SPACE_INVITATION_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How often a long-running deployment checks for expired deleted Spaces.
pub const SPACE_PURGE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// The client-side budget for one background PostgreSQL step.
///
/// A server-side `statement_timeout` cannot fire when the database is
/// unreachable behind a silent TCP blackhole; singleton loops bound each step
/// here so the next round retries instead of wedging forever.
pub const BACKGROUND_STEP_TIMEOUT: Duration = Duration::from_secs(15);
/// Minimum interval between Cluster directory drift sweeps on the wakeup loop.
#[cfg(feature = "postgres")]
pub const DIRECTORY_DRIFT_CLUSTER_INTERVAL: Duration = Duration::from_secs(60);
/// Maximum active Spaces scanned per directory drift recovery round.
pub const DIRECTORY_DRIFT_SCAN_LIMIT: usize = 128;
/// Maximum drifted Spaces reconciled per directory drift recovery round.
pub const DIRECTORY_DRIFT_SYNC_LIMIT: usize = 16;
/// How long one email verification or password-reset code lives.
pub(crate) const EMAIL_CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// The shared `email_codes` purpose for passwordless sign-in and open sign-up codes.
pub(crate) const EMAIL_OTP_PURPOSE: &str = "email_otp";
/// The self-test mode's answer to a password-reset request.
pub(crate) const EMAIL_UNCONFIGURED: &str = "email delivery is not configured";
/// The fixed refusal for email-only invitation registration on a Local deployment.
pub(crate) const EMAIL_INVITATIONS_UNAVAILABLE: &str =
    "email invitation registration is unavailable for this deployment";
/// The file the first Operator's token waits in for multi-Space deployments.
pub const OPERATOR_TOKEN_FILE: &str = "operator-token";
/// The file the active one-time Setup token waits in for SingleOrigin deployments.
pub const SETUP_TOKEN_FILE: &str = "setup-token";

/// The request planes one Hosting listener serves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// Serves the root domain, Space subdomains, and internal routes.
    #[default]
    All,
    /// Serves only the stateless root-domain control plane.
    Host,
    /// Serves only Space subdomains and internal Owner routes.
    Space,
}

/// The compute-pool configuration one Host or Space process resolves at start.
///
/// Each value has a single authoritative environment variable: `compute_pool`
/// is this process's own pool (`NEHA_COMPUTE_POOL`), `compute_pools` are the
/// pools new Spaces may be assigned to (`NEHA_COMPUTE_POOLS`), and
/// `local_compute_pools` are the pools this cluster's Pod IPs can reach
/// directly (`NEHA_LOCAL_COMPUTE_POOLS`). A value that is set but empty,
/// malformed, or not UTF-8 is a configuration error rather than a default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputePoolConfig {
    /// The one compute pool this process belongs to.
    pub compute_pool: String,
    /// The compute pools new Spaces may be assigned to.
    pub compute_pools: Vec<String>,
    /// The compute pools this cluster's Pod IPs can reach directly.
    pub local_compute_pools: Vec<String>,
}

impl Default for ComputePoolConfig {
    fn default() -> Self {
        let default = neha_host_api::store::default_compute_pool();
        Self {
            compute_pool: default.clone(),
            compute_pools: vec![default.clone()],
            local_compute_pools: vec![default],
        }
    }
}

impl ComputePoolConfig {
    /// Reads the three compute-pool variables once at process start.
    pub fn from_env() -> Result<Self, HostingError> {
        Self::from_lookup(|name| std::env::var_os(name)).map_err(HostingError::Message)
    }

    /// Parses the compute-pool variables through a caller-supplied lookup.
    pub(crate) fn from_lookup(
        mut lookup: impl FnMut(&str) -> Option<std::ffi::OsString>,
    ) -> Result<Self, String> {
        let compute_pool = match lookup("NEHA_COMPUTE_POOL") {
            None => neha_host_api::store::default_compute_pool(),
            Some(value) => {
                let value = value
                    .into_string()
                    .map_err(|_| "NEHA_COMPUTE_POOL must be valid UTF-8".to_owned())?;
                let value = value.trim();
                if !neha_host_api::store::valid_compute_pool(value) {
                    return Err("NEHA_COMPUTE_POOL must match [a-z0-9][a-z0-9-]{0,31}".to_owned());
                }
                value.to_owned()
            }
        };
        let compute_pools = compute_pool_list(&mut lookup, "NEHA_COMPUTE_POOLS")?
            .unwrap_or_else(|| vec![neha_host_api::store::default_compute_pool()]);
        let local_compute_pools = compute_pool_list(&mut lookup, "NEHA_LOCAL_COMPUTE_POOLS")?
            .unwrap_or_else(|| vec![neha_host_api::store::default_compute_pool()]);
        Ok(Self {
            compute_pool,
            compute_pools,
            local_compute_pools,
        })
    }

    /// Refuses a configuration the deployment shape cannot serve.
    ///
    /// A `Role::All` process (which is every in-process deployment) opens every
    /// Space it creates, so its new-Space pool list must be exactly its own
    /// pool. Split Host and Space roles may list other pools for new Spaces.
    ///
    /// A SingleOrigin deployment's one default Space always belongs to the
    /// default pool, so a process configured for another pool could never
    /// open it: such a configuration is refused at startup.
    pub fn validate_for_role(&self, role: Role, single_origin: bool) -> Result<(), String> {
        if role == Role::All
            && (self.compute_pools.len() != 1 || self.compute_pools[0] != self.compute_pool)
        {
            return Err(
                "NEHA_COMPUTE_POOLS must contain only NEHA_COMPUTE_POOL for a single-pool \
                 deployment"
                    .to_owned(),
            );
        }
        if single_origin && self.compute_pool != neha_host_api::store::default_compute_pool() {
            return Err(
                "a SingleOrigin deployment's default Space belongs to compute pool \"default\"; \
                 use a MultiSpace Host deployment for other compute pools"
                    .to_owned(),
            );
        }
        Ok(())
    }
}

/// Validates one internal Gateway base URL and returns its origin.
///
/// Internal control routes start at `/internal`, so the base URL may name a
/// gateway origin but not a path prefix. A trailing `/` is the origin's usual
/// spelling and is accepted; any other path, query, fragment, or credential is
/// a configuration error rather than something silently stripped.
pub fn gateway_origin(value: &str) -> Result<String, String> {
    let url =
        reqwest::Url::parse(value.trim()).map_err(|error| format!("the Gateway URL: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("the Gateway URL must be an http or https origin".to_owned());
    }
    if url.host_str().is_none() {
        return Err("the Gateway URL has no host".to_owned());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("the Gateway URL must not carry credentials".to_owned());
    }
    if !url.path().is_empty() && url.path() != "/" {
        return Err(
            "use the gateway origin; internal control routes start at /internal".to_owned(),
        );
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("the Gateway URL must be one http or https origin".to_owned());
    }
    Ok(url.origin().ascii_serialization())
}

/// Parses one comma-separated compute-pool list, refusing empty or malformed entries.
///
/// Surrounding whitespace is ignored and repeated names keep their first
/// position. An unset variable returns `None`; a variable set to an empty or
/// malformed value is an error.
fn compute_pool_list(
    lookup: &mut impl FnMut(&str) -> Option<std::ffi::OsString>,
    name: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(value) = lookup(name) else {
        return Ok(None);
    };
    let value = value
        .into_string()
        .map_err(|_| format!("{name} must be valid UTF-8"))?;
    let mut pools: Vec<String> = Vec::new();
    for entry in value.split(',') {
        let entry = entry.trim();
        if !neha_host_api::store::valid_compute_pool(entry) {
            return Err(format!(
                "{name} must be a comma-separated list of compute pools matching \
                 [a-z0-9][a-z0-9-]{{0,31}}"
            ));
        }
        if !pools.iter().any(|pool| pool == entry) {
            pools.push(entry.to_owned());
        }
    }
    Ok(Some(pools))
}

/// The deployment's hosting configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// The deployment's data root: `host/` and `spaces/` live here.
    pub root: PathBuf,
    /// The deployment-level base File store resolved by the caller.
    pub storage: Storage,
    /// The base domain, such as `neha.surac.cloud`.
    pub domain: String,
    /// The root domain's origin, such as `https://neha.surac.cloud`.
    pub origin: String,
    /// The external HTTPS origin a Local Space also serves, when its operator
    /// put a trusted TLS proxy in front of it. Always `None` for Hosted
    /// deployments, whose `origin` already is their public origin.
    pub external_origin: Option<String>,
    /// The built browser client directory.
    pub ui: Option<PathBuf>,
    /// Whether this process serves a multi-Space deployment.
    pub multi_space: bool,
    /// The worker Supervisor settings, when Hosted Computers run in workers.
    pub worker_config: Option<neha_supervisor_client::WorkerConfig>,
    /// The optional transport that delivers Account email.
    pub mailer: Option<Mailer>,
}

/// How one deployment delivers Account email.
#[derive(Clone, Debug)]
pub enum MailTransport {
    /// One HTTPS endpoint that accepts the JSON message body.
    Http {
        /// The gateway URL that accepts a JSON POST.
        url: String,
        /// The optional Bearer token for the gateway.
        token: Option<String>,
    },
    /// One standard SMTP relay.
    Smtp(SmtpUrl),
}

/// The HTTP gateway or SMTP relay that delivers Account email.
#[derive(Clone, Debug)]
pub struct Mailer {
    /// Where the rendered message goes.
    pub transport: MailTransport,
    /// The From address every message carries.
    pub from: String,
}

impl Mailer {
    /// Builds one mailer from its transport and From address.
    pub fn new(transport: MailTransport, from: impl Into<String>) -> Self {
        Self {
            transport,
            from: from.into(),
        }
    }

    /// Builds one HTTP-gateway mailer.
    pub fn http(url: impl Into<String>, token: Option<String>, from: impl Into<String>) -> Self {
        Self::new(
            MailTransport::Http {
                url: url.into(),
                token,
            },
            from,
        )
    }

    /// Checks the From address this transport will actually send with.
    ///
    /// Startup calls this before the listener binds, so a misconfigured From
    /// is reported as a configuration error rather than a bind failure.
    pub fn validate(&self) -> Result<(), String> {
        let invalid = || "the email From address is not valid".to_owned();
        match &self.transport {
            MailTransport::Http { .. } => {
                if self.from.is_empty()
                    || self
                        .from
                        .chars()
                        .any(|character| matches!(character, '\r' | '\n'))
                {
                    return Err(invalid());
                }
                Ok(())
            }
            MailTransport::Smtp(_) => mail::smtp_from(&self.from)
                .map(|_| ())
                .map_err(|_| invalid()),
        }
    }

    /// The secret no log line or Operator answer may carry: the HTTP gateway
    /// Bearer token, or the SMTP relay password.
    pub fn secret(&self) -> Option<&str> {
        match &self.transport {
            MailTransport::Http { token, .. } => token.as_deref(),
            MailTransport::Smtp(relay) => relay.password.as_deref(),
        }
    }
}

/// One parsed `smtp://` or `smtps://` relay.
#[derive(Clone)]
pub struct SmtpUrl {
    /// How the connection is secured.
    pub scheme: SmtpScheme,
    /// The relay host, lowercased.
    pub host: String,
    /// The relay port.
    pub port: u16,
    /// The username from the URL userinfo, percent-decoded.
    pub username: Option<String>,
    /// The password from the URL userinfo, percent-decoded.
    pub password: Option<String>,
}

/// How an SMTP relay connection is secured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmtpScheme {
    /// TLS from the first byte, as `smtps://` and port 465 speak.
    ImplicitTls,
    /// Plaintext first, then a required STARTTLS upgrade, as `smtp://` and
    /// port 587 speak.
    StartTls,
    /// No TLS at all, accepted only for a loopback relay.
    Plaintext,
}

/// The default port of an implicit-TLS relay.
const SMTP_IMPLICIT_TLS_PORT: u16 = 465;
/// The default port of a STARTTLS relay.
const SMTP_STARTTLS_PORT: u16 = 587;

impl SmtpUrl {
    /// Parses one `smtp://` or `smtps://` relay URL.
    ///
    /// `smtps://` is implicit TLS; `smtp://` requires STARTTLS, except on a
    /// loopback host where plaintext is allowed for local testing.
    /// Credentials are percent-decoded from the URL userinfo. The returned
    /// error names no part of the URL: its userinfo may carry a password.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        let url = reqwest::Url::parse(raw)
            .map_err(|error| format!("the SMTP URL is not a URL: {error}"))?;
        let scheme = match url.scheme() {
            "smtps" => SmtpScheme::ImplicitTls,
            "smtp" => SmtpScheme::StartTls,
            _ => return Err("the SMTP URL must be an smtp or smtps URL".to_owned()),
        };
        let host = url
            .host_str()
            .ok_or_else(|| "the SMTP URL has no host".to_owned())?
            .to_ascii_lowercase();
        // A bracketed IPv6 literal is stored bare so the relay client can use
        // it as a connect target.
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .map(str::to_owned)
            .unwrap_or(host);
        let port = url.port().unwrap_or(match scheme {
            SmtpScheme::ImplicitTls => SMTP_IMPLICIT_TLS_PORT,
            _ => SMTP_STARTTLS_PORT,
        });
        // A loopback relay may keep a plaintext SMTP connection for local
        // testing; every other host must upgrade before it sees anything.
        let scheme = match scheme {
            SmtpScheme::StartTls if loopback_relay_host(&host) => SmtpScheme::Plaintext,
            scheme => scheme,
        };
        Ok(Self {
            scheme,
            host,
            port,
            username: decoded_userinfo(Some(url.username())),
            password: decoded_userinfo(url.password()),
        })
    }
}

impl std::fmt::Debug for SmtpUrl {
    /// Hides the URL and the password: a relay URL may be a credential.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SmtpUrl")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username.as_ref().map(|_| "[set]"))
            .field("password", &self.password.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// Whether a relay host is this machine, the only place a plaintext SMTP
/// connection is accepted.
fn loopback_relay_host(host: &str) -> bool {
    if host == "localhost" {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

/// Decodes the percent-encoded userinfo the URL parser keeps encoded.
fn decoded_userinfo(value: Option<&str>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(percent_decode)
}

/// Decodes `%XX` escapes, leaving every byte it cannot decode as it is.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(index + 1).copied().and_then(hex_value),
                bytes.get(index + 2).copied().and_then(hex_value),
            )
        {
            decoded.push(high * 16 + low);
            index += 3;
            continue;
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// One hex digit's value, if the byte is one.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The result of registering and joining through a Space invitation.
#[derive(Clone, Debug)]
pub enum SpaceInvitationRegistration {
    /// The Account joined the Space and received a handoff URL.
    Complete {
        /// The newly created Account.
        account: HostAccount,
        /// The one-time Space handoff URL.
        url: String,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
    /// The Account and root Session committed, but the requested Space display
    /// name was taken. The caller can sign in and retry acceptance with another
    /// name.
    NameTaken {
        /// The newly created, already signed-in Account.
        account: HostAccount,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
    /// The Account and Membership committed, but the Owner must open before
    /// the requested Space name can be applied. Retry acceptance with the same
    /// name after the Owner is reachable.
    Pending {
        /// The newly created, already signed-in Account.
        account: HostAccount,
        /// The root Session token to set in the browser cookie.
        session_token: String,
    },
}

/// The outcome of completing a one-time Email code sign-in or open sign-up.
#[derive(Clone, Debug)]
pub enum EmailOtpOutcome {
    /// The Account signed in (or was created in `open` mode) with a fresh Host Session.
    Session {
        /// The signed-in Account.
        account: HostAccount,
        /// The raw Host Session token to store in the browser cookie.
        token: String,
        /// Whether this call created a brand-new Account.
        created: bool,
        /// Optional immediate Space URL (or handoff URL) to open.
        space_url: Option<String>,
    },
    /// The existing Account has a confirmed Authenticator; a TOTP code finishes sign-in.
    Authenticator {
        /// The one-time challenge identifier.
        challenge: String,
    },
}

/// The outcome of open self-registration with a password.
#[derive(Clone, Debug)]
pub struct OpenRegistration {
    /// The newly created Account.
    pub account: HostAccount,
    /// The raw Host Session token.
    pub token: String,
    /// Optional immediate Space URL (or handoff URL) to open.
    pub space_url: Option<String>,
}

/// The outcome of requesting an Account email change.
#[derive(Clone, Debug)]
pub enum EmailChangeOutcome {
    /// The Deployment sent a six-digit code to the new address and changed
    /// nothing yet.
    CodeSent,
    /// The Deployment cannot deliver email, so it changed the address at once.
    Changed(HostAccount),
}

/// What can go wrong starting or running the deployment.
#[derive(Debug, thiserror::Error)]
pub enum HostingError {
    /// The deployment database or files failed.
    #[error("{0}")]
    Host(#[from] HostError),
    /// A Space could not open.
    #[error("{0}")]
    Server(String),
    /// Identity helpers failed.
    #[error("{0}")]
    Identity(#[from] neha::identity::IdentityError),
    /// Password hashing failed.
    #[error("{0}")]
    PasswordHash(#[from] crate::auth::password::PasswordHashError),
    /// A file operation failed.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The Space home could not be opened.
    #[error("{0}")]
    Home(String),
    /// The Space record could not be read.
    #[error("{0}")]
    Store(String),
    /// A background task could not start.
    #[error("{0}")]
    Task(String),
    /// A Space could not be opened.
    #[error("{0}")]
    Unavailable(String),
    /// A non-default compute pool cannot take new Spaces until the rolling
    /// upgrade finishes; the caller may retry after the contract.
    #[error("{0}")]
    ComputePoolUnavailable(String),
    /// The captured Owner no longer owns the Space.
    #[error("the Space Owner moved")]
    OwnerMoved,
    /// The Gateway refused a wake with a deterministic error that retrying the
    /// same provision cannot change.
    #[error("{0}")]
    WakeRejected(String),
    /// A channel request reached the Owner but its commit outcome is unknown.
    #[error("the channel delivery outcome is unknown")]
    ChannelUnknown,
    /// The Owner refused a channel message permanently; retrying cannot help.
    #[error("the channel delivery was refused: {0}")]
    ChannelRejected(String),
    /// A cold Space directory could not be verified before a privileged act.
    #[error("the Space directory is unavailable")]
    DirectoryUnavailable,
    /// The Account's Space directory could not be read before a Session change.
    #[error("the Account Space directory is unavailable: {0}")]
    AccountDirectoryUnavailable(String),
    /// The Account is disabled, but one or more open Spaces could not cancel
    /// its Runs; the disable request can be retried.
    #[error("{0}")]
    FreezeIncomplete(String),
    /// The Host restored the row, but no Space Pod could finish activation.
    #[error("{0}")]
    UnfreezeIncomplete(String),
    /// The Membership is already left; only idempotent Space cleanup remains.
    #[error("你已离开，清理将在后台完成")]
    CleanupPending,
    /// The Owner removed the Membership; only idempotent Space cleanup remains.
    #[error("成员已移除，清理将在后台完成")]
    MemberRemovalCleanupPending,
    /// Another Space Member already uses the requested display name.
    #[error("display name is taken")]
    SpaceNameTaken,
    /// Open self-registration is disabled on this Deployment.
    #[error("open registration is closed; join with an invitation")]
    RegistrationClosed,
    /// The Space Owner must open before the requested Member name can be applied.
    #[error("the Space Owner is not ready; retry joining with the same Space name")]
    MemberProvisionPending,
    /// A new password is shorter than the Control Plane accepts.
    #[error("a password is at least 8 characters")]
    PasswordTooShort,
    /// The current password offered for a credential change does not match.
    #[error("the current password is not correct")]
    InvalidCurrentPassword,
    /// The Authenticator code offered for an Account change is missing, wrong, or already used.
    #[error("the authenticator code is not correct")]
    InvalidAuthenticatorCode,
    /// The requested email address belongs to another Account.
    #[error("that email is already registered")]
    EmailTaken,
    /// The requested email address is already the Account's address.
    #[error("that is already your email")]
    EmailUnchanged,
    /// The configuration or request is unusable.
    #[error("{0}")]
    Message(String),
    /// The signed-in Account may not perform this operation.
    #[error("{0}")]
    Forbidden(&'static str),
    /// The requested Account, Space, or invitation does not exist.
    #[error("{0}")]
    NotFound(&'static str),
    /// The confirmation did not name the Space exactly.
    #[error("the Space name does not match")]
    ConfirmationMismatch,
    /// Old credentials could not be cleared; the deleted Space can be retried.
    #[error("the Space could not be restored; it is still deleted and can be retried")]
    RestoreIncomplete,
    /// Too many sign-in attempts.
    #[error("too many sign-in attempts")]
    RateLimited,
    /// Authenticator enrollment must wait for the physical Host schema contract.
    #[error("Authenticator enrollment requires the completed Host schema upgrade")]
    SchemaUpgradeRequired,
    /// The committed Session change is waiting for Space notification retry.
    #[error("the Space notification is pending")]
    NotificationPending,
    /// An authentication answer did not verify.
    #[error("{0}")]
    Unauthorized(&'static str),
    /// The deployment admits no password sign-in.
    #[error("this deployment signs Users in through an external provider")]
    PasswordLoginDisabled,
    /// The deployment offers no external sign-in at all.
    #[error("this deployment offers no external sign-in")]
    ExternalSignInUnavailable,
    /// The identity provider did not confirm an address this deployment admits.
    #[error("{0}")]
    ExternalRefused(&'static str),
    /// The requested external identity belongs to another Account.
    #[error("that external account is already linked to another Account")]
    IdentityTaken,
    /// The Account must verify its email address before opening Space invitations.
    #[error("verify your email address before opening Space invitations")]
    EmailUnverified,
    /// The direct invitation's recipient already belongs to the Space.
    #[error("that Account is already a Member of this Space")]
    RecipientAlreadyMember,
    /// This Deployment does not offer direct (named-recipient) invitations.
    #[error("direct invitations are not available on this deployment")]
    DirectInvitationsUnavailable,
    /// This Space already holds the most pending direct invitations it may.
    #[error("this Space already has the maximum number of pending direct invitations")]
    InvitationLimitReached,
}

/// A hash an unknown email is checked against, so the answer takes the same
/// work as a wrong password.
pub(crate) fn dummy_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| {
        crate::auth::password::hash_password("neha deployment dummy password")
            .expect("a dummy password hash")
    })
}

impl From<SpaceBackendError> for HostingError {
    fn from(error: SpaceBackendError) -> Self {
        match error {
            SpaceBackendError::DirectoryUnavailable => Self::DirectoryUnavailable,
            SpaceBackendError::Home(error) => Self::Home(error),
            SpaceBackendError::Store(error) => Self::Store(error),
            SpaceBackendError::Identity(error) => Self::Identity(error),
            SpaceBackendError::Database(error) => Self::Store(format!("database error: {error}")),
            SpaceBackendError::Io(error) => Self::Io(error),
        }
    }
}

pub fn cookie_token<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    let cookies = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    cookies.split(';').find_map(|cookie| {
        let (cookie_name, value) = cookie.trim().split_once('=')?;
        (cookie_name == name).then_some(value)
    })
}

/// Picks a clean display name from an explicit value or falls back to the email local part.
pub(crate) fn derive_display_name(explicit: Option<&str>, email: &str) -> String {
    if let Some(name) = explicit.map(str::trim).filter(|name| !name.is_empty()) {
        return name.chars().take(MAX_DISPLAY_NAME_CHARS).collect();
    }
    let local = email
        .split('@')
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_DISPLAY_NAME_CHARS)
        .collect::<String>();
    if local.is_empty() {
        "User".to_owned()
    } else {
        local
    }
}

/// Appends a short numeric suffix while keeping the display name within `MAX_DISPLAY_NAME_CHARS`.
pub fn disambiguate_name(base: &str, suffix: usize) -> String {
    let tag = format!(" {suffix}");
    let max_base = MAX_DISPLAY_NAME_CHARS.saturating_sub(tag.chars().count());
    let prefix: String = base.trim().chars().take(max_base).collect();
    format!("{prefix}{tag}")
}

/// Derives a default personal Space name for a newly self-registered Account.
pub fn personal_space_name(display_name: &str) -> String {
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        return "Personal".to_owned();
    }
    let suffix = "'s Space";
    let max_base = 64usize.saturating_sub(suffix.chars().count());
    let prefix: String = trimmed.chars().take(max_base).collect();
    format!("{prefix}{suffix}")
}

#[cfg(test)]
mod compute_pool_tests {
    use super::{ComputePoolConfig, Role};

    fn parse(vars: &[(&str, &str)]) -> Result<ComputePoolConfig, String> {
        let values = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), std::ffi::OsString::from(value)))
            .collect::<std::collections::HashMap<_, _>>();
        ComputePoolConfig::from_lookup(|name| values.get(name).cloned())
    }

    #[test]
    fn unset_compute_pool_variables_default_to_the_default_pool() {
        let config = parse(&[]).unwrap();
        assert_eq!(config.compute_pool, "default");
        assert_eq!(config.compute_pools, ["default"]);
        assert_eq!(config.local_compute_pools, ["default"]);
        assert!(config.validate_for_role(Role::All, false).is_ok());
        assert!(config.validate_for_role(Role::All, true).is_ok());
    }

    #[test]
    fn compute_pool_lists_drop_trimmed_duplicates_and_keep_first_position() {
        let config = parse(&[
            ("NEHA_COMPUTE_POOL", " pool-a "),
            ("NEHA_COMPUTE_POOLS", "pool-b, pool-a ,pool-b"),
            ("NEHA_LOCAL_COMPUTE_POOLS", "pool-a,pool-b,pool-a"),
        ])
        .unwrap();
        assert_eq!(config.compute_pool, "pool-a");
        assert_eq!(config.compute_pools, ["pool-b", "pool-a"]);
        assert_eq!(config.local_compute_pools, ["pool-a", "pool-b"]);
        assert!(config.validate_for_role(Role::Host, false).is_ok());
        assert!(config.validate_for_role(Role::Space, false).is_ok());
    }

    #[test]
    fn empty_or_malformed_compute_pool_values_are_refused() {
        for (name, value) in [
            ("NEHA_COMPUTE_POOL", ""),
            ("NEHA_COMPUTE_POOL", "Pool-A"),
            ("NEHA_COMPUTE_POOL", "-pool"),
            ("NEHA_COMPUTE_POOL", "pool_a"),
            ("NEHA_COMPUTE_POOL", "a12345678901234567890123456789012"),
            ("NEHA_COMPUTE_POOLS", ""),
            ("NEHA_COMPUTE_POOLS", "pool-a,"),
            ("NEHA_COMPUTE_POOLS", ",pool-a"),
            ("NEHA_COMPUTE_POOLS", "pool-a,,pool-b"),
            ("NEHA_COMPUTE_POOLS", "pool a"),
            ("NEHA_LOCAL_COMPUTE_POOLS", "Pool-A"),
            ("NEHA_LOCAL_COMPUTE_POOLS", " "),
        ] {
            assert!(
                parse(&[(name, value)]).is_err(),
                "{name}={value:?} must be refused"
            );
        }
        assert_eq!(
            parse(&[("NEHA_COMPUTE_POOL", "a1234567890123456789012345678901")])
                .unwrap()
                .compute_pool,
            "a1234567890123456789012345678901",
            "a 32-byte name is valid"
        );
    }

    #[test]
    fn a_single_pool_deployment_requires_its_pool_list_to_match_its_pool() {
        let config = parse(&[
            ("NEHA_COMPUTE_POOL", "pool-a"),
            ("NEHA_COMPUTE_POOLS", "pool-a,pool-b"),
        ])
        .unwrap();
        assert!(config.validate_for_role(Role::All, false).is_err());
        assert!(config.validate_for_role(Role::Host, false).is_ok());
        assert!(config.validate_for_role(Role::Space, false).is_ok());

        let single = parse(&[
            ("NEHA_COMPUTE_POOL", "pool-a"),
            ("NEHA_COMPUTE_POOLS", "pool-a,pool-a"),
        ])
        .unwrap();
        assert!(
            single.validate_for_role(Role::All, false).is_ok(),
            "deduplication leaves exactly the process pool"
        );

        let other = parse(&[
            ("NEHA_COMPUTE_POOL", "pool-a"),
            ("NEHA_COMPUTE_POOLS", "pool-b"),
        ])
        .unwrap();
        assert!(other.validate_for_role(Role::All, false).is_err());
    }

    #[test]
    fn a_single_origin_deployment_refuses_a_non_default_compute_pool() {
        let config = parse(&[
            ("NEHA_COMPUTE_POOL", "pool-a"),
            ("NEHA_COMPUTE_POOLS", "pool-a"),
        ])
        .unwrap();
        for role in [Role::All, Role::Host, Role::Space] {
            assert!(
                config.validate_for_role(role, true).is_err(),
                "{role:?} must refuse a non-default SingleOrigin pool"
            );
        }
        assert!(config.validate_for_role(Role::All, false).is_ok());
        assert!(config.validate_for_role(Role::Host, false).is_ok());
        assert!(config.validate_for_role(Role::Space, false).is_ok());

        let default = parse(&[("NEHA_COMPUTE_POOL", "default")]).unwrap();
        for role in [Role::All, Role::Host, Role::Space] {
            assert!(default.validate_for_role(role, true).is_ok());
        }
    }
}

#[cfg(test)]
mod gateway_url_tests {
    use super::gateway_origin;

    #[test]
    fn the_gateway_url_must_be_one_origin_without_a_path_prefix() {
        assert_eq!(
            gateway_origin("https://edge.example.com").unwrap(),
            "https://edge.example.com"
        );
        assert_eq!(
            gateway_origin("http://127.0.0.1:7337/").unwrap(),
            "http://127.0.0.1:7337"
        );
        for value in [
            "https://edge.example.com/edge",
            "https://edge.example.com/edge/",
            "https://edge.example.com?pool=1",
            "https://edge.example.com#fragment",
            "https://user:pass@edge.example.com",
            "ftp://edge.example.com",
            "not a url",
        ] {
            assert!(
                gateway_origin(value).is_err(),
                "{value:?} is not an internal Gateway origin"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::HostingError;
    use neha::space_backend::SpaceBackendError;

    #[test]
    fn space_backend_database_errors_keep_their_display_prefix() {
        let error = HostingError::from(SpaceBackendError::Database("boom".to_owned()));
        assert_eq!(error.to_string(), "database error: boom");
    }
}
